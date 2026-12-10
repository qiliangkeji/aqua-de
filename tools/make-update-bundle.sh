# 用法：
#   make-update-bundle.sh <rootfs> <version> <输出目录>
#                        [--base <旧 rootfs>] [--iso <iso>] [--channel stable|beta]
#                        [--notes "一句话更新说明"]
# 产物（都落在 <输出目录>）：
#   rootfs-<version>.tar.gz   更新包：aqua-update/manifest + root/<绝对路径>
#   update-<version>.txt      清单：给 `aqua-shell --update check` 和设置页读的那份
# ## 打包哪些文件
# 只打「Aqua 自己的东西」：/usr/local/bin/aqua-*、/etc/aqua、/etc/niri、
# /usr/share/aqua、desktop 条目、systemd 单元。Debian 的 /usr/bin 一律不动——
# 那些由 apt 管，塞进我们的包里会和 dpkg 的账本打架。
# ## --base：真正的增量
# 给了旧 rootfs 就逐文件比 sha256，只把变了的放进包。1.2 GB 的 rootfs
# 增量通常只有几十 MB，下载和校验都快得多；不给就把上面那些路径全打进去。
# ## 为什么是 tar.gz 而不是 squashfs
# 已安装系统的根是 ext4，不是 squashfs；要在 ext4 上做原子替换，最直接的
# 形态就是「一份文件树 + 逐文件备份」。squashfs 是给整盘重装和做启动盘用的，
# 那一条走 ISO（--iso 会把 ISO 的哈希也写进清单）。
set -eu

die() {
    echo "make-update-bundle: $*" >&2
    exit 1
}

[ $# -ge 3 ] || die "用法：make-update-bundle.sh <rootfs> <version> <outdir> [--base DIR] [--iso FILE] [--channel C] [--notes TEXT]"

ROOT=$1
VERSION=$2
OUTDIR=$3
shift 3

BASE=
ISO=
CHANNEL=stable
NOTES=

while [ $# -gt 0 ]; do
    case "$1" in
        --base) BASE=${2:-}; shift 2 ;;
        --iso) ISO=${2:-}; shift 2 ;;
        --channel) CHANNEL=${2:-stable}; shift 2 ;;
        --notes) NOTES=${2:-}; shift 2 ;;
        *) die "不认识的参数：$1" ;;
    esac
done

[ -d "$ROOT" ] || die "rootfs 不存在：$ROOT"
# 后面用 `${file#"$ROOT"/}` 剥前缀，尾巴上留斜杠会剥不干净。
ROOT=${ROOT%/}
command -v tar >/dev/null || die "没有 tar"
command -v sha256sum >/dev/null || die "没有 sha256sum"
mkdir -p "$OUTDIR"

# 取 sha256（不带文件名）。两个坑：
# 1. GNU coreutils 遇到文件名里有反斜杠（Windows 路径）会在摘要前加一个 `\`，
#    直接塞进清单会被 update.rs 的严格校验当成「不是 64 位十六进制」拒掉；
# 2. 老版本会给二进制模式加 `*` 前缀。
# 所以先 cd 进目录用 `./名字` 算，再把可能多出来的 `\`、`*` 去掉。
sha_of() {
    ( cd "$(dirname "$1")" && sha256sum "./$(basename "$1")" ) |
        awk '{print $1}' | tr -d '\\*'
}

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$VERSION/aqua-update" "$STAGE/$VERSION/root"

# 要打进包里的路径（相对 rootfs）。改这张表等于改更新能覆盖的范围。
PATHS="
usr/local/bin
etc/aqua
etc/niri
usr/share/aqua
usr/share/applications
etc/systemd/system
usr/lib/systemd/system
etc/xdg
"

is_aqua_unit() {
    case "$1" in
        aqua*|aqua-*) return 0 ;;
        *) return 1 ;;
    esac
}

copied=0
skipped=0

copy_one() {
    rel=$1
    src="$ROOT/$rel"
    dst="$STAGE/$VERSION/root/$rel"
    mkdir -p "$(dirname "$dst")"
    cp -p "$src" "$dst"
    copied=$((copied + 1))
}

for path in $PATHS; do
    src="$ROOT/$path"
    [ -e "$src" ] || continue

    if [ -d "$src" ]; then
        # systemd / xdg / applications 目录里混着别人的东西，只挑 aqua 的。
        case "$path" in
            etc/systemd/system|usr/lib/systemd/system|usr/share/applications|etc/xdg)
                while IFS= read -r file; do
                    rel=${file#"$ROOT"/}
                    base=$(basename "$file")
                    is_aqua_unit "$base" || continue
                    if [ -n "$BASE" ] && [ -e "$BASE/$rel" ] &&
                       cmp -s "$file" "$BASE/$rel"; then
                        skipped=$((skipped + 1))
                        continue
                    fi
                    copy_one "$rel"
                done < <(find "$src" -maxdepth 2 -type f 2>/dev/null)
                ;;
            *)
                while IFS= read -r file; do
                    rel=${file#"$ROOT"/}
                    if [ -n "$BASE" ] && [ -e "$BASE/$rel" ] &&
                       cmp -s "$file" "$BASE/$rel"; then
                        skipped=$((skipped + 1))
                        continue
                    fi
                    copy_one "$rel"
                done < <(find "$src" -type f 2>/dev/null)
                ;;
        esac
    else
        if [ -n "$BASE" ] && [ -e "$BASE/$path" ] && cmp -s "$src" "$BASE/$path"; then
            skipped=$((skipped + 1))
            continue
        fi
        copy_one "$path"
    fi
done

[ "$copied" -gt 0 ] || die "没有可打包的文件（rootfs 里既没有 /usr/local/bin，也没有 /etc/aqua）"

# 包内清单：`install` 靠它认版本；版本号必须是数字够得着的。
{
    echo "# Aqua DE update bundle"
    echo "format=1"
    echo "version=$VERSION"
    echo "channel=$CHANNEL"
    echo "built_at=$(date -u '+%Y-%m-%dT%H:%M:%SZ')"
    echo "notes=$NOTES"
} >"$STAGE/$VERSION/aqua-update/manifest"

BUNDLE_NAME="rootfs-$VERSION.tar.gz"
BUNDLE="$OUTDIR/$BUNDLE_NAME"
echo "  打包 $copied 个文件（跳过 $skipped 个未变化），→ $BUNDLE"
# 先 cd 到输出目录再用相对文件名：`tar -f C:/...` 在 Git Bash/msys 里会被
# 当成「远程主机 C」，CI 上跑 Windows 时直接失败。相对路径没这个问题。
( cd "$OUTDIR" && tar -czf "$BUNDLE_NAME" -C "$STAGE/$VERSION" . )
BUNDLE_SHA=$(sha_of "$BUNDLE")
BUNDLE_SIZE=$(wc -c <"$BUNDLE" | tr -d ' ')

# 清单：字段和 `shell/aqua-shell/src/update.rs` 的 `Manifest::parse` 一一对应，
# 少一个必填字段那边会直接报错（宁可检查失败，也不按猜的字段覆盖系统）。
MANIFEST="$OUTDIR/update-$VERSION.txt"
{
    echo "# Aqua DE 更新清单"
    echo "# 放上服务器后，把 manifest_url 指到这份文件的地址即可。"
    echo "format=1"
    echo "version=$VERSION"
    echo "channel=$CHANNEL"
    echo "released=$(date -u '+%Y-%m-%d')"
    echo "notes=$NOTES"
    echo "rootfs_url=$BUNDLE_NAME"
    echo "rootfs_sha256=$BUNDLE_SHA"
    echo "rootfs_size=$BUNDLE_SIZE"
    if [ -n "$ISO" ] && [ -f "$ISO" ]; then
        ISO_SHA=$(sha_of "$ISO")
        ISO_SIZE=$(wc -c <"$ISO" | tr -d ' ')
        echo "iso_url=$(basename "$ISO")"
        echo "iso_sha256=$ISO_SHA"
        echo "iso_size=$ISO_SIZE"
    fi
} >"$MANIFEST"

echo "  bundle:   $BUNDLE ($(numfmt --to=iec "$BUNDLE_SIZE" 2>/dev/null || echo "$BUNDLE_SIZE B"))"
echo "  manifest: $MANIFEST"
echo "  校验值:   $BUNDLE_SHA"
