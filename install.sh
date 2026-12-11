#!/bin/sh
# Aqua DE 在线安装器：从 GitHub Release 的国内镜像下载便携包，
# 校验 SHA256，安装运行依赖，然后调用包内的 install.sh。
#
#   sudo bash install.sh
#   sudo bash install.sh --prefix /usr/local
#   sudo bash install.sh --no-deps
#   sudo bash install.sh --dry-run
#
# 仓库内执行时也可以直接：
#   sudo bash install.sh
#
# 通过镜像拉取本脚本执行（仓库已推送后）：
#   curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" | sudo bash
set -eu

VERSION=${AQUA_VERSION:-0.1.0}
MIRROR=${AQUA_MIRROR:-https://ghfast.top/}
PREFIX=${AQUA_PREFIX:-/usr/local}
EXPECTED_SHA256=${AQUA_SHA256:-d81028465bc8beba1a6fe7f50dde1a2b213372961a92717bb7469534ca928216}
SKIP_DEPS=${AQUA_SKIP_DEPS:-0}
DRY_RUN=${AQUA_DRY_RUN:-0}
DESTDIR=${AQUA_DESTDIR:-}
SUDO=${SUDO:-sudo}

say() { printf '%s\n' "$*"; }
warn() { printf '警告：%s\n' "$*" >&2; }
die() { printf '错误：%s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'EOF'
用法：bash install.sh [选项]

  --version VER     要安装的版本，默认 0.1.0
  --mirror URL      国内镜像前缀，默认 https://ghfast.top/
                    传空字符串则直连 GitHub
  --prefix DIR      安装前缀，默认 /usr/local
  --sha256 HASH     覆盖内置的安装包 SHA256
  --no-deps         跳过运行依赖安装（自行保证依赖齐全）
  --dry-run         只下载、校验、解压，不安装
  --destdir DIR     暂存根（测试/打包用，不碰宿主系统）
  -h, --help        显示本帮助

环境变量：AQUA_VERSION、AQUA_MIRROR、AQUA_PREFIX、AQUA_SHA256、
          AQUA_SKIP_DEPS、AQUA_DRY_RUN、AQUA_DESTDIR、SUDO
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
    --version) VERSION=${2:?--version 需要值}; shift 2 ;;
    --version=*) VERSION=${1#*=}; shift ;;
    --mirror) MIRROR=${2:?--mirror 需要值}; shift 2 ;;
    --mirror=*) MIRROR=${1#*=}; shift ;;
    --prefix) PREFIX=${2:?--prefix 需要目录}; shift 2 ;;
    --prefix=*) PREFIX=${1#*=}; shift ;;
    --sha256) EXPECTED_SHA256=${2:?--sha256 需要值}; shift 2 ;;
    --sha256=*) EXPECTED_SHA256=${1#*=}; shift ;;
    --no-deps) SKIP_DEPS=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --destdir) DESTDIR=${2:?--destdir 需要目录}; shift 2 ;;
    --destdir=*) DESTDIR=${1#*=}; shift ;;
    -h | --help) usage; exit 0 ;;
    *) die "未知参数：$1（--help 看用法）" ;;
    esac
done

case "$(uname -s)" in
Linux) ;;
*) die "这个包只支持 Linux；当前是 $(uname -s)" ;;
esac

if [ -r /etc/os-release ]; then
    OS_ID=$(awk -F= '$1 == "ID" { gsub(/"/, "", $2); print $2; exit }' /etc/os-release)
    case "$OS_ID" in
    nixos | alpine)
        die "当前是 $OS_ID；这个二进制包需要 glibc/FHS/systemd，请按 docs/install-other-distros.md 源码构建"
        ;;
    esac
fi

case "$(uname -m)" in
x86_64 | amd64) ;;
*) die "这个包只有 x86_64；当前架构是 $(uname -m)" ;;
esac

command -v bash >/dev/null 2>&1 || die "需要 bash"

if [ "$DRY_RUN" != 1 ] && [ -z "$DESTDIR" ]; then
    command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] ||
        die "需要 systemd + systemd-logind；当前不是 systemd 会话"
fi

version_ge() {
    awk -v a="$1" -v b="$2" 'BEGIN {
        na = split(a, x, ".");
        nb = split(b, y, ".");
        for (i = 1; i <= 3; i++) {
            xi = (i <= na) ? x[i] + 0 : 0;
            yi = (i <= nb) ? y[i] + 0 : 0;
            if (xi > yi) exit 0;
            if (xi < yi) exit 1;
        }
        exit 0;
    }'
}

GLIBC_VERSION=$(ldd --version 2>&1 | awk 'NR == 1 { print $NF }' | grep -oE '^[0-9]+(\.[0-9]+)+' | head -n 1 || true)
[ -n "$GLIBC_VERSION" ] || die "无法识别 glibc 版本"
version_ge "$GLIBC_VERSION" "2.35" ||
    die "glibc $GLIBC_VERSION 低于 2.35；请换 Debian 12+/Ubuntu 22.04+，或在目标系统源码构建"

detect_libinput_version() {
    if command -v libinput >/dev/null 2>&1; then
        libinput --version 2>/dev/null | head -n 1
    elif command -v pkg-config >/dev/null 2>&1 && pkg-config --exists libinput 2>/dev/null; then
        pkg-config --modversion libinput 2>/dev/null | head -n 1
    elif command -v dpkg-query >/dev/null 2>&1; then
        dpkg-query -W -f='${Version}\n' libinput10 2>/dev/null | head -n 1
    elif command -v rpm >/dev/null 2>&1; then
        rpm -q --qf '%{VERSION}\n' libinput 2>/dev/null |
            head -n 1
        rpm -q --qf '%{VERSION}\n' libinput10 2>/dev/null |
            head -n 1
    elif command -v pacman >/dev/null 2>&1; then
        pacman -Q libinput 2>/dev/null | awk '{ print $2 }' | head -n 1
    fi
}

libinput_has_121() {
    command -v ldconfig >/dev/null 2>&1 || return 1
    command -v objdump >/dev/null 2>&1 || return 1
    for lib in $(ldconfig -p 2>/dev/null | awk '/libinput\.so\.10/ { print $NF }'); do
        if objdump -T "$lib" 2>/dev/null | grep -q 'LIBINPUT_1\.21'; then
            return 0
        fi
    done
    return 1
}

LIBINPUT_VERSION=$(detect_libinput_version | grep -oE '[0-9]+\.[0-9]+(\.[0-9]+)?' | head -n 1 || true)
if libinput_has_121; then
    :
elif [ -n "$LIBINPUT_VERSION" ]; then
    version_ge "$LIBINPUT_VERSION" "1.21" ||
        die "libinput $LIBINPUT_VERSION 低于 1.21；先按 docs/install-guide.md 附录 A.2 升级"
else
    warn "没识别到 libinput 版本；继续安装，若启动报 LIBINPUT_1.21 请升级 libinput"
fi

if [ "$DRY_RUN" != 1 ] && [ "$(id -u)" -ne 0 ]; then
    command -v "${SUDO%% *}" >/dev/null 2>&1 ||
        die "需要 root 或 sudo（也可以设 SUDO=doas）"
fi
if [ "$(id -u)" -eq 0 ]; then
    SUDO=
fi

run_root() {
    if [ -n "$SUDO" ]; then
        # shellcheck disable=SC2086
        $SUDO "$@"
    else
        "$@"
    fi
}

TARBALL="aqua-de-$VERSION-linux-x86_64.tar.gz"
GITHUB_URL="https://github.com/qiliangkeji/aqua-de/releases/download/v$VERSION/$TARBALL"
if [ -n "$MIRROR" ]; then
    case "$GITHUB_URL" in
    "$MIRROR"*) DOWNLOAD_URL=$GITHUB_URL ;;
    *) DOWNLOAD_URL="${MIRROR%/}/$GITHUB_URL" ;;
    esac
else
    DOWNLOAD_URL=$GITHUB_URL
fi

TMP=$(mktemp -d "${TMPDIR:-/tmp}/aqua-install.XXXXXX")
trap 'rm -rf "$TMP"' EXIT HUP INT TERM

download() {
    url=$1
    out=$2
    if command -v curl >/dev/null 2>&1; then
        curl -fL --retry 3 --connect-timeout 15 -o "$out" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -O "$out" "$url"
    else
        die "没有 curl 或 wget，无法下载安装包"
    fi
}

say "Aqua DE $VERSION"
say "下载：$DOWNLOAD_URL"
if ! download "$DOWNLOAD_URL" "$TMP/$TARBALL"; then
    if [ -n "$MIRROR" ]; then
        warn "镜像下载失败，改走 GitHub 原始地址"
        download "$GITHUB_URL" "$TMP/$TARBALL" || die "安装包下载失败"
    else
        die "安装包下载失败"
    fi
fi

command -v sha256sum >/dev/null 2>&1 || die "需要 sha256sum（coreutils）"
verify_tarball() {
    printf '%s  %s\n' "$EXPECTED_SHA256" "$TMP/$TARBALL" | sha256sum -c - >/dev/null
}
if ! verify_tarball; then
    if [ -n "$MIRROR" ] && [ "$DOWNLOAD_URL" != "$GITHUB_URL" ]; then
        warn "镜像包的 SHA256 不匹配，改走 GitHub 原始地址重试"
        download "$GITHUB_URL" "$TMP/$TARBALL" || die "安装包下载失败"
        verify_tarball || die "SHA256 校验失败，安装包可能不完整或被替换"
    else
        die "SHA256 校验失败，安装包可能不完整或被替换"
    fi
fi

tar -xzf "$TMP/$TARBALL" -C "$TMP" || die "解压失败"
[ -d "$TMP/aqua-de-$VERSION" ] || die "压缩包结构不对：缺少 aqua-de-$VERSION"

if [ "$DRY_RUN" = 1 ]; then
    say "下载、SHA256、解压均通过；--dry-run 不执行安装"
    exit 0
fi

if [ "$SKIP_DEPS" != 1 ]; then
    say "安装运行依赖（可重复执行）"
    run_root bash "$TMP/aqua-de-$VERSION/install-deps.sh" --runtime --yes ||
        die "运行依赖安装失败；可先手动执行包内 install-deps.sh --runtime --yes"
fi

say "安装 Aqua DE 到 $PREFIX"
if [ -n "$DESTDIR" ]; then
    run_root bash "$TMP/aqua-de-$VERSION/install.sh" \
        --prefix="$PREFIX" --version="$VERSION" --destdir="$DESTDIR" ||
        die "Aqua DE 安装失败"
else
    run_root bash "$TMP/aqua-de-$VERSION/install.sh" \
        --prefix="$PREFIX" --version="$VERSION" ||
        die "Aqua DE 安装失败"
fi

say "完成。注销当前会话，在显示管理器里选择 “Aqua” 登录。"
say "没有显示管理器时，在 TTY 执行：aqua-niri-session"
