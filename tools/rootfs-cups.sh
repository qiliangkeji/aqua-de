#!/bin/sh
# 把 CUPS 服务端与客户端装进 live rootfs。
#
# 打印面板（编辑器/预览的 ⌘P）已经会调 lp/lpstat，但镜像里没有 CUPS，
# 全新 ISO 只能报「找不到打印命令」。这里装：
#   cups + cups-filters  本地打印服务与过滤器（cupsd）
#   cups-client          lp / lpstat / cancel
#   cups-ipp-utils       driverless / ipptool，网络 IPP 打印机用
#
# 服务本身由 /init 在系统总线之后拉起（见 tools/_init_niri_live 的 starting cupsd）。
# 用法：sh tools/rootfs-cups.sh [/build/live-niri/root]
set -eu

R=${1:-/build/live-niri/root}

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }

if [ ! -x "$R/usr/sbin/cupsd" ] || [ ! -x "$R/usr/bin/lp" ]; then
  echo "安装 CUPS 服务端与客户端"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
      cups cups-client cups-filters cups-ipp-utils
  '
else
  echo "CUPS 已在 rootfs，跳过 apt"
fi

for bin in /usr/sbin/cupsd /usr/bin/lp /usr/bin/lpstat /usr/sbin/lpadmin; do
  if [ ! -x "$R$bin" ]; then
    echo "错误：rootfs 里没有 $bin" >&2
    exit 1
  fi
done

# 设置页的「添加 / 删除 / 设默认」直接调 lpadmin；CUPS 的 SystemGroup 是
# lpadmin（Debian 默认），把 aqua 加进去才不用每次 pkexec 弹密码。
if sudo chroot "$R" getent group lpadmin >/dev/null 2>&1; then
  sudo chroot "$R" usermod -aG lpadmin aqua 2>/dev/null || true
fi

# 打印队列/临时文件目录；cupsd 自己也会建，但先建好可以避免首次启动报权限。
sudo mkdir -p "$R/var/spool/cups" "$R/var/cache/cups" "$R/run/cups"
sudo chown root:lp "$R/var/spool/cups" "$R/var/cache/cups" 2>/dev/null || true

echo "cups ok：cupsd / lp / lpstat 已在 rootfs（启动见 tools/_init_niri_live）"
