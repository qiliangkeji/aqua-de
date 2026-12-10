# 用法：write-build-manifest.sh <iso> <version> <rootfs> <source>
# 产物：<iso>.manifest.txt，纯文本，方便随 ISO 一起归档/比对。
# 这里不假装 CI 已经跑过：只记录本次实际用的快照、包清单哈希、二进制哈希和
# ISO 哈希。两次构建是否一致，直接 diff 两份 manifest + 比 ISO sha256。
set -u

ISO=${1:-}
VERSION=${2:-unknown}
ROOT=${3:-}
SRC=${4:-}

if [ -z "$ISO" ] || [ ! -f "$ISO" ]; then
    echo "write-build-manifest: 找不到 ISO：${ISO:-<empty>}" >&2
    exit 1
fi

OUT="$ISO.manifest.txt"
STAMP=$(date -u '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null || echo unknown)

sha() {
    if [ -f "$1" ]; then
        sha256sum "$1" 2>/dev/null | awk '{print $1}'
    else
        echo "missing"
    fi
}

PKG_HASH=missing
if [ -n "$SRC" ] && [ -f "$SRC/tools/packages.txt" ]; then
    PKG_HASH=$(sha256sum "$SRC/tools/packages.txt" | awk '{print $1}')
fi

DEBIAN_VERSION=unknown
if [ -n "$ROOT" ] && [ -r "$ROOT/etc/debian_version" ]; then
    DEBIAN_VERSION=$(cat "$ROOT/etc/debian_version")
fi

KERNEL=unknown
if [ -n "$ROOT" ]; then
    KERNEL_PATH=$(ls "$ROOT"/boot/vmlinuz-* 2>/dev/null | head -n 1)
    [ -n "$KERNEL_PATH" ] && KERNEL=$(basename "$KERNEL_PATH")
fi

{
    echo "# Aqua DE build manifest"
    echo "timestamp=$STAMP"
    echo "version=$VERSION"
    echo "iso=$(basename "$ISO")"
    echo "iso_bytes=$(wc -c <"$ISO" 2>/dev/null || echo 0)"
    echo "iso_sha256=$(sha "$ISO")"
    echo "debian_version=$DEBIAN_VERSION"
    echo "debian_snapshot=${AQUA_DEBIAN_SNAPSHOT:-none}"
    echo "packages_sha256=$PKG_HASH"
    echo "init_sha256=$(sha "$ROOT/init")"
    echo "shell_sha256=$(sha "$ROOT/usr/local/bin/aqua-shell")"
    echo "portal_sha256=$(sha "$ROOT/usr/local/bin/aqua-portal")"
    echo "supervisor_sha256=$(sha "$ROOT/usr/local/bin/aqua-supervisor")"
    echo "niri_sha256=$(sha "$ROOT/usr/local/bin/niri")"
    echo "kernel=$KERNEL"
} >"$OUT"

echo "  manifest: $OUT"

if [ -n "$ROOT" ] && [ -d "$ROOT/etc" ]; then
    if [ -r "$ROOT/etc/aqua-build" ] && grep -qx "AQUA_VERSION=$VERSION" "$ROOT/etc/aqua-build"; then
        # mk-iso 已经在打包前写好并自检过，这里只确认，不改写（时间戳要保留打包时间）。
        echo "  baked:    $ROOT/etc/aqua-build 已就位（AQUA_VERSION=$VERSION）"
    else
        _tmp=$(mktemp)
        {
            echo "AQUA_VERSION=$VERSION"
            echo "AQUA_BUILD_TIME=$STAMP"
            echo "AQUA_DEBIAN_SNAPSHOT=${AQUA_DEBIAN_SNAPSHOT:-none}"
            echo "AQUA_PACKAGES_SHA256=$PKG_HASH"
        } >"$_tmp"
        if ! cp "$_tmp" "$ROOT/etc/aqua-build" 2>/dev/null; then
            sudo install -m 0644 "$_tmp" "$ROOT/etc/aqua-build" || {
                echo "错误：写不进 $ROOT/etc/aqua-build（版本号会退回 BUILD_TAG）" >&2
                rm -f "$_tmp"
                exit 1
            }
        fi
        rm -f "$_tmp"
        grep -qx "AQUA_VERSION=$VERSION" "$ROOT/etc/aqua-build" || {
            echo "错误：$ROOT/etc/aqua-build 内容不对" >&2
            exit 1
        }
        echo "  baked:    $ROOT/etc/aqua-build (AQUA_VERSION=$VERSION)"
    fi
fi
