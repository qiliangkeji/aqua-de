#!/bin/sh
# Aqua DE 通用安装器（源码树与 release tarball 共用）。
#
#   sudo bash ./packaging/install.sh                        装到 /usr
#   sudo bash ./packaging/install.sh --prefix=/usr/local    装到 /usr/local
#   sudo bash ./packaging/install.sh --niri /path/to/niri   指定打过 Aqua 补丁的 niri
#   DESTDIR=/tmp/stage bash ./packaging/install.sh          打包暂存（不碰宿主系统）
#   sudo bash ./packaging/install.sh uninstall              按安装清单卸载
#
# 从 tarball 解包后直接执行 ./install.sh：二进制在 bin/，模板在 integration/。
#
# 边界：这里只装「会话」——外壳、服务、补丁版合成器、配置、systemd/portal/
# polkit 集成。内核、固件、plymouth、/init、OOBE 属于 Live 镜像，不在本安装器
# 范围内，仍由 tools/mk-iso.sh 负责。
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
PREFIX=${PREFIX:-/usr}
DESTDIR=${DESTDIR:-}
SYSCONFDIR=${SYSCONFDIR:-/etc}
BINDIR=${AQUA_BINDIR:-}
NIRI_BIN=${AQUA_NIRI_BIN:-}
VERSION=${AQUA_VERSION:-}
LIVE=0
FORCE_CONFIG=0
ACTION=install

say() { printf '%s\n' "$*"; }
die() { printf '错误：%s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'EOF'
用法：bash install.sh [install|uninstall] [选项]

  --prefix=DIR       安装前缀，默认 /usr
  --sysconfdir=DIR   系统配置目录，默认 /etc
  --destdir=DIR      暂存根（打包用）：文件写到 DIR + PREFIX
  --bindir=DIR       编译产物目录（默认 target/release、tarball 的 bin/）
  --niri=FILE        打过 compositor/aqua-decor.patch 的 niri 二进制
  --version=VER      写入 /etc/aqua-build 的版本号
  --live             额外安装 Live 镜像专用组件（aqua-logind / aqua-uinject）
  --force-config     覆盖 /etc 下已有的同名配置（默认写 .new）
  -h, --help         显示本帮助

卸载：bash install.sh uninstall（按 $PREFIX/share/aqua/installed.manifest 删除）
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
    install | uninstall) ACTION=$1; shift ;;
    --live) LIVE=1; shift ;;
    --force-config) FORCE_CONFIG=1; shift ;;
    --prefix) PREFIX=${2:?--prefix 需要一个目录}; shift 2 ;;
    --prefix=*) PREFIX=${1#*=}; shift ;;
    --sysconfdir) SYSCONFDIR=${2:?--sysconfdir 需要一个目录}; shift 2 ;;
    --sysconfdir=*) SYSCONFDIR=${1#*=}; shift ;;
    --destdir) DESTDIR=${2:?--destdir 需要一个目录}; shift 2 ;;
    --destdir=*) DESTDIR=${1#*=}; shift ;;
    --bindir) BINDIR=${2:?--bindir 需要一个目录}; shift 2 ;;
    --bindir=*) BINDIR=${1#*=}; shift ;;
    --niri) NIRI_BIN=${2:?--niri 需要一个文件}; shift 2 ;;
    --niri=*) NIRI_BIN=${1#*=}; shift ;;
    --version) VERSION=${2:?--version 需要一个值}; shift 2 ;;
    --version=*) VERSION=${1#*=}; shift ;;
    -h | --help) usage; exit 0 ;;
    *) die "未知参数：$1（--help 看用法）" ;;
    esac
done

case "$PREFIX" in
/*) ;;
*) die "PREFIX 必须是绝对路径：$PREFIX" ;;
esac
if [ -n "$BINDIR" ]; then
    case "$BINDIR" in
    /*) ;;
    *) BINDIR=$(cd "$BINDIR" && pwd) ;;
    esac
fi

# 源码树模式：install.sh 在 packaging/ 下，仓库根是上一级。
REPO=
if [ -f "$HERE/../Cargo.toml" ] && [ -d "$HERE/../tools" ]; then
    REPO=$(cd "$HERE/.." && pwd)
fi

MANIFEST_REL=$PREFIX/share/aqua/installed.manifest
MANIFEST=$DESTDIR$MANIFEST_REL

# ── 卸载 ────────────────────────────────────────────────────────────────────
if [ "$ACTION" = uninstall ]; then
    [ -f "$MANIFEST" ] || die "找不到安装清单：$MANIFEST"
    if [ -z "$DESTDIR" ] && command -v systemctl >/dev/null 2>&1; then
        systemctl disable --now aqua-mountd.service >/dev/null 2>&1 || true
    fi
    while IFS= read -r path; do
        [ -n "$path" ] || continue
        case "$path" in
        "$PREFIX"/* | "$SYSCONFDIR"/*) ;;
        *)
            say "跳过清单里的异常路径：$path"
            continue
            ;;
        esac
        rm -f "$DESTDIR$path"
        # 只收掉文件所在的空目录，不向上递归（避免把 /opt 这类空父目录删掉）。
        rmdir "$(dirname "$DESTDIR$path")" >/dev/null 2>&1 || true
    done <"$MANIFEST"
    rm -f "$MANIFEST"
    rmdir "$DESTDIR$PREFIX/share/aqua" >/dev/null 2>&1 || true
    if [ -z "$DESTDIR" ] && command -v systemctl >/dev/null 2>&1; then
        systemctl daemon-reload >/dev/null 2>&1 || true
    fi
    say "Aqua DE 已从 $DESTDIR$PREFIX 卸载"
    exit 0
fi

# ── 取文件 ──────────────────────────────────────────────────────────────────
# 编译产物：--bindir → tarball 的 bin/ → 源码树的 target/release|debug。
bin_src() {
    if [ -n "$BINDIR" ] && [ -x "$BINDIR/$1" ]; then
        printf '%s\n' "$BINDIR/$1"
        return 0
    fi
    if [ -x "$HERE/bin/$1" ]; then
        printf '%s\n' "$HERE/bin/$1"
        return 0
    fi
    if [ -n "$REPO" ] && [ -x "$REPO/target/release/$1" ]; then
        printf '%s\n' "$REPO/target/release/$1"
        return 0
    fi
    if [ -n "$REPO" ] && [ -x "$REPO/target/debug/$1" ]; then
        printf '%s\n' "$REPO/target/debug/$1"
        return 0
    fi
    return 1
}

# 脚本：tarball 的 bin/ → packaging/ 自身 → 源码树的 tools/。
script_src() {
    if [ -f "$HERE/bin/$1" ]; then
        printf '%s\n' "$HERE/bin/$1"
        return 0
    fi
    if [ -f "$HERE/$1" ]; then
        printf '%s\n' "$HERE/$1"
        return 0
    fi
    if [ -n "$REPO" ] && [ -f "$REPO/tools/$1" ]; then
        printf '%s\n' "$REPO/tools/$1"
        return 0
    fi
    return 1
}

# 静态文件：tarball 的 integration/ → 源码树里的原始位置。
static_src() {
    if [ -f "$HERE/integration/$1" ]; then
        printf '%s\n' "$HERE/integration/$1"
        return 0
    fi
    if [ -n "$REPO" ] && [ -f "$REPO/$2" ]; then
        printf '%s\n' "$REPO/$2"
        return 0
    fi
    return 1
}

record() { printf '%s\n' "$1" >>"$MANIFEST"; }

install_file() { # src dst mode
    install -Dm"$3" "$1" "$DESTDIR$2"
    record "$2"
}

render_file() { # src dst mode（替换 @PREFIX@，直接覆盖）
    tmp=$(mktemp "${TMPDIR:-/tmp}/aqua-install.XXXXXX")
    sed "s|@PREFIX@|$PREFIX|g" "$1" >"$tmp"
    install -Dm"$3" "$tmp" "$DESTDIR$2"
    record "$2"
    rm -f "$tmp"
}

# /etc 下的配置：已有且不同则保留原文件，新版本写 <path>.new。
install_config() { # src dst mode
    if [ -e "$DESTDIR$2" ] && ! cmp -s "$1" "$DESTDIR$2" && [ "$FORCE_CONFIG" != 1 ]; then
        install -Dm"$3" "$1" "$DESTDIR$2.new"
        record "$2.new"
        say "  保留现有 $2（新版本：$2.new）"
    else
        install -Dm"$3" "$1" "$DESTDIR$2"
        record "$2"
    fi
}

render_config() { # src dst mode
    tmp=$(mktemp "${TMPDIR:-/tmp}/aqua-install.XXXXXX")
    sed "s|@PREFIX@|$PREFIX|g" "$1" >"$tmp"
    install_config "$tmp" "$2" "$3"
    rm -f "$tmp"
}

# niri 配置里的 /usr/local 要整体换成安装前缀（键位、spawn、xwayland-satellite）。
render_niri_config() { # src dst
    tmp=$(mktemp "${TMPDIR:-/tmp}/aqua-install.XXXXXX")
    sed -e "s|@PREFIX@|$PREFIX|g" -e "s|/usr/local|$PREFIX|g" "$1" >"$tmp"
    install -Dm0644 "$tmp" "$DESTDIR$2"
    record "$2"
    rm -f "$tmp"
}

mkdir -p "$(dirname "$MANIFEST")"
: >"$MANIFEST"

say "Aqua DE → $DESTDIR$PREFIX（配置 $DESTDIR$SYSCONFDIR）"

# ── 1) 编译产物 ─────────────────────────────────────────────────────────────
for name in aqua-shell aqua-indexd aqua-portal aqua-mountd; do
    src=$(bin_src "$name") || die "找不到 $name：先 cargo build --release，或用 --bindir 指定产物目录"
    install_file "$src" "$PREFIX/bin/$name" 0755
done

# 便携包可能带一份 libdisplay-info 0.3（目标发行版没有这个版本）。
# niri 的 rpath 是 $ORIGIN/../lib/aqua，装到固定位置即可。
if [ -d "$HERE/lib" ]; then
    for lib in "$HERE"/lib/*; do
        [ -f "$lib" ] || continue
        install_file "$lib" "$PREFIX/lib/aqua/${lib##*/}" 0644
    done
fi

# 合成器必须带 Aqua 装饰补丁（服务端标题栏 + Aqua IPC 事件），且与外壳同版本。
if [ -z "$NIRI_BIN" ]; then
    for candidate in "$HERE/bin/aqua-niri" \
        "${BINDIR:+$BINDIR/niri}" \
        "${REPO:+$REPO/target/release/niri}" \
        /build/niri/src/target/release/niri; do
        if [ -n "$candidate" ] && [ -x "$candidate" ]; then
            NIRI_BIN=$candidate
            break
        fi
    done
fi
[ -n "$NIRI_BIN" ] && [ -x "$NIRI_BIN" ] ||
    die "找不到打过补丁的 niri：用 --niri /path/to/niri 指定（见 compositor/）"
install_file "$NIRI_BIN" "$PREFIX/bin/aqua-niri" 0755

# ── 2) 会话脚本 ─────────────────────────────────────────────────────────────
for name in aqua-session aqua-shell-guard aqua-useradd aqua-niri-session; do
    src=$(script_src "$name") || die "找不到脚本 $name"
    install_file "$src" "$PREFIX/bin/$name" 0755
done

if [ "$LIVE" = 1 ]; then
    for name in aqua-logind aqua-uinject; do
        if src=$(bin_src "$name"); then
            install_file "$src" "$PREFIX/bin/$name" 0755
        else
            say "  跳过 $name（--live 需要但没编出来）"
        fi
    done
fi

# ── 3) 合成器配置 ───────────────────────────────────────────────────────────
src=$(static_src config.kdl niri-config/config.kdl) ||
    die "找不到 niri 配置（niri-config/config.kdl）"
render_niri_config "$src" "$PREFIX/share/aqua/niri/config.kdl"

# ── 4) 会话入口 ─────────────────────────────────────────────────────────────
render_file "$HERE/integration/aqua.desktop.in" \
    "$PREFIX/share/wayland-sessions/aqua.desktop" 0644

# ── 5) systemd 集成 ─────────────────────────────────────────────────────────
render_file "$HERE/integration/aqua-niri.service.in" \
    "$PREFIX/lib/systemd/user/aqua-niri.service" 0644
render_file "$HERE/integration/aqua-indexd.service.in" \
    "$PREFIX/lib/systemd/user/aqua-indexd.service" 0644
install_file "$HERE/integration/aqua-shutdown.target" \
    "$PREFIX/lib/systemd/user/aqua-shutdown.target" 0644
render_file "$HERE/integration/aqua-mountd.service.in" \
    "$PREFIX/lib/systemd/system/aqua-mountd.service" 0644

# ── 6) portal / PAM / polkit ────────────────────────────────────────────────
src=$(static_src aqua.portal tools/portal/aqua.portal) ||
    die "找不到 portal 元数据（tools/portal/aqua.portal）"
install_file "$src" "$PREFIX/share/xdg-desktop-portal/portals/aqua.portal" 0644

render_file "$HERE/integration/aqua-portal.service.in" \
    "$PREFIX/share/dbus-1/services/org.freedesktop.impl.portal.desktop.aqua.service" 0644

src=$(static_src niri-portals.conf tools/portal/niri-portals.conf) ||
    die "找不到 niri-portals.conf"
render_config "$src" "$SYSCONFDIR/xdg/xdg-desktop-portal/niri-portals.conf" 0644

src=$(static_src aqua.pam tools/pam.d/aqua) || die "找不到 pam.d/aqua"
install_config "$src" "$SYSCONFDIR/pam.d/aqua" 0644

render_config "$HERE/integration/50-aqua.rules.in" \
    "$PREFIX/share/polkit-1/rules.d/50-aqua.rules" 0644

# ── 7) 版本戳 ───────────────────────────────────────────────────────────────
if [ -z "$VERSION" ] && [ -f "$HERE/VERSION" ]; then
    VERSION=$(sed -n '1p' "$HERE/VERSION")
fi
if [ -z "$VERSION" ] && [ -n "$REPO" ] && command -v git >/dev/null 2>&1; then
    VERSION=$(git -C "$REPO" rev-parse --short HEAD 2>/dev/null || true)
fi
if [ -n "$VERSION" ]; then
    tmp=$(mktemp "${TMPDIR:-/tmp}/aqua-install.XXXXXX")
    {
        printf 'AQUA_VERSION=%s\n' "$VERSION"
        printf 'AQUA_BUILD_TIME=%s\n' "$(date -u '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null || echo unknown)"
        printf 'AQUA_INSTALL=package\n'
    } >"$tmp"
    install_file "$tmp" "$SYSCONFDIR/aqua-build" 0644
    rm -f "$tmp"
fi

# ── 8) 刷新与运行环境检查（暂存模式只写文件）────────────────────────────────
if [ -z "$DESTDIR" ] && command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload >/dev/null 2>&1 || true
    # 可移动介质挂载是系统级守护：直接启用并起起来，插盘就能在访达侧栏看到。
    systemctl enable aqua-mountd.service >/dev/null 2>&1 || true
    systemctl start aqua-mountd.service >/dev/null 2>&1 || true
fi

MISSING=0
check_cmd() { # 命令 说明
    if ! command -v "$1" >/dev/null 2>&1; then
        say "  · 缺 $1 —— $2"
        MISSING=$((MISSING + 1))
    fi
}
check_lib() { # soname 说明（glibc 发行版用 ldconfig 查）
    if command -v ldconfig >/dev/null 2>&1 &&
        ! ldconfig -p 2>/dev/null | grep -q "$1"; then
        say "  · 缺库 $1 —— $2"
        MISSING=$((MISSING + 1))
    fi
}
if [ -z "$DESTDIR" ]; then
    say "运行环境检查（缺失只影响对应功能，安装本身已完成）："
    check_cmd systemctl "systemd 会话；没有它 aqua-niri-session 会直接 exec 合成器"
    check_cmd dbus-update-activation-environment "把 WAYLAND_DISPLAY 导入会话总线（dbus）"
    check_cmd xdg-desktop-portal "文件选择器 / 截图 / 录屏"
    check_cmd pipewire "音频"
    check_cmd wireplumber "音频策略"
    check_cmd NetworkManager "网络面板"
    check_cmd foot "默认终端（Mod+Return）"
    check_cmd grim "截图（portal Screenshot）"
    check_cmd slurp "区域截图"
    check_cmd wl-copy "剪贴板历史（wl-clipboard）"
    check_cmd cliphist "剪贴板历史守护"
    check_cmd brightnessctl "亮度键（可选）"
    check_cmd playerctl "媒体键（可选）"
    check_cmd fcitx5 "中文输入法（可选）"
    check_cmd xwayland-satellite "X11 应用兼容（可选）"
    check_lib libwayland-client.so.0 "Wayland 客户端库（wayland）"
    check_lib libxkbcommon.so.0 "键盘映射（libxkbcommon）"
    check_lib libfontconfig.so.1 "字体发现（fontconfig）"
    [ "$MISSING" = 0 ] || say "  → 用发行版的包管理器补上；包名映射见 tools/packages.txt 的分组注释。"
    case "$PREFIX" in
    /usr | /usr/local) ;;
    *)
        say "提示：$PREFIX 不是标准前缀。systemd 单元、D-Bus 服务与"
        say "wayland-sessions 只在 /usr、/usr/local 下会被自动发现；"
        say "请把 $PREFIX/lib 与 $PREFIX/share 加进对应的搜索路径。"
        ;;
    esac
fi

say "完成。注销后在显示管理器里选择 “Aqua” 即可登录。"
say "首次登录会把 $PREFIX/share/aqua/niri/config.kdl 复制到 ~/.config/aqua/niri.kdl，之后归用户。"
say "没有显示管理器时，在 TTY 里执行：aqua-niri-session"
say "合成器与外壳必须同一版本：升级时一起替换 $PREFIX/bin/aqua-niri 与 aqua-shell。"
