#!/bin/sh
# 把 xdg-desktop-portal 的包与配置装进 live rootfs。
# 用法：sh tools/rootfs-portal.sh [/build/live-niri/root]
set -eu

R=${1:-/build/live-niri/root}
SRC=$(cd "$(dirname "$0")/.." && pwd)

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }

missing=0
[ -x "$R/usr/libexec/xdg-desktop-portal" ] || missing=1
[ -x "$R/usr/libexec/xdg-desktop-portal-gtk" ] || missing=1
[ -x "$R/usr/bin/gdbus" ] || missing=1

if [ "$missing" = 1 ]; then
  echo "rootfs 缺 portal，安装 xdg-desktop-portal / -gtk / -wlr + libglib2.0-bin"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
      xdg-desktop-portal xdg-desktop-portal-gtk xdg-desktop-portal-wlr \
      libglib2.0-bin
  '
else
  echo "portal 包已在 rootfs，跳过 apt"
fi

# ScreenCast 由 aqua-portal 自己实现（直接调 niri 的
# org.gnome.Mutter.ScreenCast）。此前曾试过 xdg-desktop-portal-gnome，但它
# 在 niri 会话里一启动就 SIGSEGV（signal 11），而且会把 GTK4 / Nautilus
# 拖进 ISO；这里把它清掉，避免 rootfs 里留一个会被 core 误拉起的后端。
for stale in \
  "$R/usr/libexec/xdg-desktop-portal-gnome" \
  "$R/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.gnome.service" \
  "$R/usr/share/xdg-desktop-portal/portals/gnome.portal"
do
  [ -e "$stale" ] && sudo rm -f "$stale"
done

# 配置以仓库为准，每次构建覆盖，避免又出现「rootfs 有、源码没有」。
sudo install -D -m 0644 "$SRC/tools/session-aqua.conf" \
  "$R/etc/dbus-1/session-aqua.conf"
sudo install -D -m 0644 "$SRC/tools/portal/niri-portals.conf" \
  "$R/etc/xdg/xdg-desktop-portal/niri-portals.conf"
sudo install -D -m 0644 "$SRC/tools/portal/wlr-config" \
  "$R/etc/xdg/xdg-desktop-portal-wlr/config"
sudo install -D -m 0644 "$SRC/tools/portal/gtk.css" \
  "$R/etc/gtk-3.0/gtk.css"
# Aqua 自己的 screenshot 后端元数据。二进制由 mk-iso.sh 安装；
# .portal 让 core 知道 aqua 后端，.service 让 D-Bus 按需拉起。
sudo install -D -m 0644 "$SRC/tools/portal/aqua.portal" \
  "$R/usr/share/xdg-desktop-portal/portals/aqua.portal"
sudo install -D -m 0644 "$SRC/tools/portal/aqua-portal.service" \
  "$R/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.aqua.service"

for pair in \
  "$SRC/tools/session-aqua.conf:$R/etc/dbus-1/session-aqua.conf" \
  "$SRC/tools/portal/niri-portals.conf:$R/etc/xdg/xdg-desktop-portal/niri-portals.conf" \
  "$SRC/tools/portal/wlr-config:$R/etc/xdg/xdg-desktop-portal-wlr/config" \
  "$SRC/tools/portal/gtk.css:$R/etc/gtk-3.0/gtk.css" \
  "$SRC/tools/portal/aqua.portal:$R/usr/share/xdg-desktop-portal/portals/aqua.portal" \
  "$SRC/tools/portal/aqua-portal.service:$R/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.aqua.service"
do
  src=${pair%%:*}
  dst=${pair#*:}
  cmp -s "$src" "$dst" || { echo "错误：portal 配置没同步：$dst" >&2; exit 1; }
done

test -x "$R/usr/libexec/xdg-desktop-portal" \
  || { echo "错误：rootfs 里没有 xdg-desktop-portal" >&2; exit 1; }
test -x "$R/usr/libexec/xdg-desktop-portal-gtk" \
  || { echo "错误：rootfs 里没有 xdg-desktop-portal-gtk" >&2; exit 1; }
test ! -e "$R/usr/libexec/xdg-desktop-portal-gnome" \
  || { echo "错误：rootfs 里仍有会在 niri 下崩溃的 xdg-desktop-portal-gnome" >&2; exit 1; }

echo "portal ok：core + gtk + aqua（含原生 ScreenCast）+ 6 个配置与源码一致"
