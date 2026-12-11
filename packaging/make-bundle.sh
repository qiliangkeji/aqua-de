#!/bin/sh
# 打一个「解压后 sudo ./install.sh」的 Aqua DE 安装包。
#
#   packaging/make-bundle.sh --version 0.1.0 \
#       [--bindir target/release] [--niri /build/niri/src/target/release/niri] \
#       [--out dist]
#
# 产物：dist/aqua-de-<版本>.tar.gz，里面是 bin/（二进制与脚本）、integration/
# （systemd / portal / polkit / 会话模板）和 install.sh。安装时才把前缀写进
# 配置，所以同一个包可以装到 /usr 或 /usr/local。
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/.." && pwd)
VERSION=${AQUA_VERSION:-}
BINDIR=${AQUA_BINDIR:-$REPO/target/release}
NIRI_BIN=${AQUA_NIRI_BIN:-}
OUTDIR=${AQUA_OUT:-$REPO/dist}
# 发行版普遍还没有 libdisplay-info 0.3；把这份库随包带走，niri 用
# $ORIGIN/../lib/aqua 的 rpath 找它。AQUA_LIBDIR 可指向别的安装前缀。
LIBDIR=${AQUA_LIBDIR:-/usr/local/lib/x86_64-linux-gnu}

die() { printf '错误：%s\n' "$*" >&2; exit 1; }
say() { printf '%s\n' "$*"; }

while [ $# -gt 0 ]; do
    case "$1" in
    --version) VERSION=${2:?--version 需要值}; shift 2 ;;
    --version=*) VERSION=${1#*=}; shift ;;
    --bindir) BINDIR=${2:?--bindir 需要值}; shift 2 ;;
    --bindir=*) BINDIR=${1#*=}; shift ;;
    --niri) NIRI_BIN=${2:?--niri 需要值}; shift 2 ;;
    --niri=*) NIRI_BIN=${1#*=}; shift ;;
    --out) OUTDIR=${2:?--out 需要值}; shift 2 ;;
    --out=*) OUTDIR=${1#*=}; shift ;;
    -h | --help)
        sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
        exit 0
        ;;
    *) die "未知参数：$1" ;;
    esac
done

[ -n "$VERSION" ] || die "必须给 --version（例如 --version 0.1.0）"
[ -d "$BINDIR" ] || die "产物目录不存在：$BINDIR（先 cargo build --release）"

if [ -z "$NIRI_BIN" ]; then
    for candidate in "$BINDIR/niri" /build/niri/src/target/release/niri; do
        if [ -x "$candidate" ]; then
            NIRI_BIN=$candidate
            break
        fi
    done
fi
[ -n "$NIRI_BIN" ] && [ -x "$NIRI_BIN" ] ||
    die "找不到打过补丁的 niri：用 --niri /path/to/niri 指定"

STAGE_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/aqua-bundle.XXXXXX")
trap 'rm -rf "$STAGE_ROOT"' EXIT
STAGE=$STAGE_ROOT/aqua-de-$VERSION
mkdir -p "$STAGE/bin" "$STAGE/integration"

say "收集二进制 → $STAGE/bin"
for name in aqua-shell aqua-indexd aqua-portal aqua-mountd; do
    [ -x "$BINDIR/$name" ] || die "缺 $BINDIR/$name（cargo build --release -p $name）"
    cp "$BINDIR/$name" "$STAGE/bin/$name"
done
cp "$NIRI_BIN" "$STAGE/bin/aqua-niri"

# libdisplay-info 0.3 不是所有发行版都有；只带这一份，避免把 glibc、Mesa、
# libinput 等系统 ABI 也打进包里。niri 链接时用 rpath 指向 ../lib/aqua。
if [ -e "$LIBDIR/libdisplay-info.so.3" ]; then
    say "收集 libdisplay-info → $STAGE/lib"
    mkdir -p "$STAGE/lib"
    cp -L "$LIBDIR/libdisplay-info.so.3" "$STAGE/lib/libdisplay-info.so.3"
else
    say "提示：$LIBDIR 下没有 libdisplay-info.so.3，包里不携带该库（目标机需自备）"
fi

for name in aqua-session aqua-shell-guard aqua-useradd; do
    [ -f "$REPO/tools/$name" ] || die "缺 tools/$name"
    cp "$REPO/tools/$name" "$STAGE/bin/$name"
done
cp "$HERE/aqua-niri-session" "$STAGE/bin/aqua-niri-session"

say "收集集成模板 → $STAGE/integration"
cp "$HERE"/integration/*.in "$STAGE/integration/"
cp "$HERE/integration/aqua-shutdown.target" "$STAGE/integration/"

# niri 配置里的 /usr/local 先统一成占位符，安装时再落成目标前缀。
sed 's|/usr/local|@PREFIX@|g' "$REPO/niri-config/config.kdl" \
    >"$STAGE/integration/config.kdl"
cp "$REPO/tools/portal/aqua.portal" "$STAGE/integration/aqua.portal"
cp "$REPO/tools/portal/niri-portals.conf" "$STAGE/integration/niri-portals.conf"
cp "$REPO/tools/pam.d/aqua" "$STAGE/integration/aqua.pam"

cp "$HERE/install.sh" "$STAGE/install.sh"
cp "$HERE/install-deps.sh" "$STAGE/install-deps.sh"
[ -f "$REPO/LICENSE" ] && cp "$REPO/LICENSE" "$STAGE/LICENSE"
mkdir -p "$STAGE/docs"
for doc in install-other-distros.md; do
    [ -f "$REPO/docs/$doc" ] && cp "$REPO/docs/$doc" "$STAGE/docs/$doc"
done
chmod 0755 "$STAGE/install.sh" "$STAGE/install-deps.sh" "$STAGE/bin/aqua-session" \
    "$STAGE/bin/aqua-shell-guard" "$STAGE/bin/aqua-useradd" \
    "$STAGE/bin/aqua-niri-session"
if command -v strip >/dev/null 2>&1; then
    for name in aqua-shell aqua-indexd aqua-portal aqua-mountd aqua-niri; do
        strip --strip-unneeded "$STAGE/bin/$name" 2>/dev/null || true
    done
fi
printf '%s\n' "$VERSION" >"$STAGE/VERSION"

mkdir -p "$OUTDIR"
TARBALL=$OUTDIR/aqua-de-$VERSION.tar.gz
rm -f "$TARBALL"
tar -czf "$TARBALL" -C "$STAGE_ROOT" "aqua-de-$VERSION"
ls -l "$TARBALL"
say "安装：tar -xzf $(basename "$TARBALL") && cd aqua-de-$VERSION && sudo ./install.sh"
