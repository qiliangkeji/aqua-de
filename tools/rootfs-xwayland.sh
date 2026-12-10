#!/bin/sh
# 把 XWayland 装进 live rootfs，让旧 Qt/Java/X11 应用能出窗口。
#
# niri-config/config.kdl 已经写了：
#   xwayland-satellite { path "/usr/local/bin/xwayland-satellite" }
# 缺的是这个二进制和它要拉起的 Xwayland。这里优先用发行版的包；
# 发行版没有时下载固定版本的 release，装到配置指定的路径。
#
# 用法：sh tools/rootfs-xwayland.sh [/build/live-niri/root]
# 可用 XWAYLAND_SATELLITE_VERSION=v0.7 指定 release 标签。
set -eu

R=${1:-/build/live-niri/root}
VERSION=${XWAYLAND_SATELLITE_VERSION:-v0.7}
TARGET=/usr/local/bin/xwayland-satellite

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }

# Xwayland 本体与运行库先装；satellite 只是管理器。
if [ ! -x "$R/usr/bin/xwayland" ] && [ ! -x "$R/usr/bin/Xwayland" ]; then
  echo "安装 Xwayland 运行库"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends xwayland libxcb-cursor0
  '
else
  echo "Xwayland 已在 rootfs"
fi

if [ -x "$R$TARGET" ]; then
  echo "xwayland-satellite 已安装，跳过"
else
  # Debian/Ubuntu 有包就直接用，省掉下载与架构判断。
  if sudo chroot "$R" /bin/sh -c 'apt-get install -y -qq --no-install-recommends xwayland-satellite' >/dev/null 2>&1 \
     && [ -x "$R/usr/bin/xwayland-satellite" ]; then
    echo "已从发行版安装 xwayland-satellite"
    sudo mkdir -p "$R/usr/local/bin"
    sudo cp "$R/usr/bin/xwayland-satellite" "$R$TARGET"
  else
    case "$(uname -m)" in
      x86_64|amd64) ARCH=x86_64-unknown-linux-gnu ;;
      aarch64|arm64) ARCH=aarch64-unknown-linux-gnu ;;
      *) echo "错误：没有为 $(uname -m) 准备 xwayland-satellite 包" >&2; exit 1 ;;
    esac
    URL="https://github.com/Supreeeme/xwayland-satellite/releases/download/$VERSION/xwayland-satellite-$ARCH.tar.gz"
    TMP=$(mktemp -d)
    trap 'rm -rf "$TMP"' EXIT
    echo "下载 $URL"
    if command -v curl >/dev/null 2>&1; then
      curl -fL --retry 3 -o "$TMP/satellite.tar.gz" "$URL"
    elif command -v wget >/dev/null 2>&1; then
      wget -O "$TMP/satellite.tar.gz" "$URL"
    else
      echo "错误：构建机没有 curl/wget，无法下载 xwayland-satellite" >&2
      exit 1
    fi
    tar -xzf "$TMP/satellite.tar.gz" -C "$TMP"
    BIN=$(find "$TMP" -type f -name 'xwayland-satellite*' ! -name '*.tar.gz' | head -n 1)
    [ -n "$BIN" ] || { echo "错误：压缩包里没有 xwayland-satellite" >&2; exit 1; }
    sudo mkdir -p "$R/usr/local/bin"
    sudo install -m 0755 "$BIN" "$R$TARGET"
  fi
fi

[ -x "$R$TARGET" ] || { echo "错误：$TARGET 没有装进 rootfs" >&2; exit 1; }
[ -x "$R/usr/bin/xwayland" ] || [ -x "$R/usr/bin/Xwayland" ] \
  || { echo "错误：rootfs 里没有 Xwayland 本体" >&2; exit 1; }

echo "xwayland ok：$TARGET 与 /usr/bin/xwayland 已在 rootfs"
