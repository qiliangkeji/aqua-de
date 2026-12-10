#!/bin/sh
# / 把「能脚本化地按一下键 / 点一下鼠标」的工具装进 live rootfs。
#
# 为什么需要：VMware VNC 注入 XF86 媒体键根本没有事件进 niri（第五十五轮实测），
# 指针还会漂移，所以媒体键与菜单点击一直只能等真机。niri 同时导出了
# `zwp_virtual_keyboard_v1` 与 `zwlr_virtual_pointer_v1`（smithay 的
# `client_is_unrestricted` 只挡受限客户端，同用户正常客户端可用），
# 用 wtype / wlrctl 就能在 guest 内**精确**发一次按键 / 点击，不再受 VNC 影响。
#
# 工具只用于验收与排障，不参与桌面日常路径；两个包合计不到 200 KB。
#
# 用法：sh tools/rootfs-input.sh [/build/live-niri/root]
set -eu

R=${1:-/build/live-niri/root}

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }

if [ -x "$R/usr/bin/wtype" ] && [ -x "$R/usr/bin/wlrctl" ]; then
  echo "输入注入工具已在 rootfs，跳过 apt"
else
  echo "安装 wtype / wlrctl（虚拟键盘、虚拟指针）"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends wtype wlrctl
  '
fi

test -x "$R/usr/bin/wtype" || { echo "错误：rootfs 里没有 wtype" >&2; exit 1; }
test -x "$R/usr/bin/wlrctl" || { echo "错误：rootfs 里没有 wlrctl" >&2; exit 1; }

echo "input ok：wtype + wlrctl 已在 rootfs"
