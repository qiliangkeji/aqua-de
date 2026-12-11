#   tools/rootfs-base.sh <rootfs 目录>
# 以前 mk-iso.sh 假设 /build/live-niri/root 已经是一套完整 Debian，干净机器
# 根本跑不起来；这个脚本补上「第一块砖」：
#   - 优先用 mmdebstrap（不需要 root 也能跑），退到 debootstrap；
#   - 包清单固定在 tools/packages.txt，同一个 suite 装出来的东西一致；
#   - 可用 AQUA_DEBIAN_SNAPSHOT 指定 snapshot.debian.org 的时间戳，锁定版本。
# 只做 base；plymouth/cups/输入法等二进制与配置仍由 rootfs-*.sh 增量安装，
# 那些脚本假定 rootfs 已经是可 chroot 的 Debian。
set -eu

ROOT=${1:-}
if [ -z "$ROOT" ]; then
  echo "用法：$0 <rootfs 目录>" >&2
  exit 2
fi
if [ -e "$ROOT/etc/debian_version" ]; then
  echo "rootfs 已存在且是 Debian：$ROOT（要重建先删掉）" >&2
  exit 3
fi

HERE=$(cd "$(dirname "$0")" && pwd)
SUITE=${AQUA_DEBIAN_SUITE:-bookworm}
SNAPSHOT=${AQUA_DEBIAN_SNAPSHOT:-}
MIRROR=${AQUA_DEBIAN_MIRROR:-http://deb.debian.org/debian}
ARCH=${AQUA_DEBIAN_ARCH:-amd64}

if [ -n "$SNAPSHOT" ]; then
  # snapshot 的时间戳要精确到秒；只写日期时补 00:00:00。
  case "$SNAPSHOT" in
    *T*|*:*) : ;;
    *) SNAPSHOT="${SNAPSHOT}T00:00:00Z" ;;
  esac
  MIRROR="http://snapshot.debian.org/archive/debian/$SNAPSHOT"
fi

# 从 packages.txt 读包名，去掉注释与空行；一行一个。
PACKAGES=$(sed -e 's/#.*//' -e 's/[[:space:]]//g' "$HERE/packages.txt" | grep -v '^$' | tr '\n' ',' | sed 's/,$//')
if [ -z "$PACKAGES" ]; then
  echo "包清单为空：$HERE/packages.txt" >&2
  exit 4
fi

echo "base rootfs: suite=$SUITE arch=$ARCH mirror=$MIRROR"
echo "包数量：$(printf '%s' "$PACKAGES" | tr ',' '\n' | wc -l)"

if command -v mmdebstrap >/dev/null 2>&1; then
  mmdebstrap --arch="$ARCH" --variant=minbase \
    --include="$PACKAGES" "$SUITE" "$ROOT" "$MIRROR"
elif command -v debootstrap >/dev/null 2>&1; then
  debootstrap --arch="$ARCH" --variant=minbase \
    --include="$PACKAGES" "$SUITE" "$ROOT" "$MIRROR"
else
  echo "缺 mmdebstrap/debootstrap：apt install mmdebstrap（推荐）或 debootstrap" >&2
  exit 5
fi

# 干净 rootfs 里没有这两个目录；后面的脚本和 /init 都假定存在。
mkdir -p "$ROOT/usr/local/bin" "$ROOT/usr/local/share" "$ROOT/etc/pam.d"

# 记录来源，排障时能对上是哪天的包。
mkdir -p "$ROOT/etc/aqua"
cat > "$ROOT/etc/aqua/build-info" <<EOF
AQUA_SUITE=$SUITE
AQUA_SNAPSHOT=$SNAPSHOT
AQUA_ARCH=$ARCH
AQUA_MIRROR=$MIRROR
AQUA_BUILT_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)
EOF

# 默认更新源：本仓库的 GitHub Release（tools/publish-update.sh 发布，
# 清单固定叫 update.txt，所以地址不随版本变）。还没发布过时这个地址是 404，
# 「检查更新」会报取清单失败，但不影响系统使用。
# 国内加速在 mirror= 里填前缀；用户级配置 ~/.config/aqua-de/update.conf 覆盖这里。
cat > "$ROOT/etc/aqua/update.conf" <<'EOF'
# Aqua DE 更新配置（设置 → 软件更新里改，也可以手改这里）
#
# manifest_url 指向一份文本清单，格式见 tools/make-update-bundle.sh 的输出。
# 留空 = 不检查；用户级配置文件 ~/.config/aqua-de/update.conf 会覆盖这里。
manifest_url=https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt
# 国内镜像前缀（如 https://ghfast.top/）；空 = 直连。
mirror=https://ghfast.top/
channel=stable
auto_check=1
EOF
echo "base rootfs 就绪：$ROOT"
