#!/bin/sh
# 把桌面日常路径会用到的外部小工具装进 live rootfs。
# 这些不是验收工具，而是 Aqua 应用真正会调用的命令：
#   poppler-utils  Preview 打开 PDF 时用 pdftoppm / pdftotext
#   grim + slurp   系统截屏（区域选择 + 抓图）
#   wf-recorder    录屏兜底后端（Debian 官方仓库有；不支持暂停和双路音频）
#   wl-clipboard   Finder 读写系统剪贴板（wl-copy / wl-paste）
#   cliphist       剪贴板历史（wl-paste --watch 的后端）
#   xdg-utils      Finder「用其他应用打开」的 xdg-open 兜底
#   gvfs + gio     Finder ⌘K「连接服务器」走 gio mount，SMB/SFTP 需要 gvfs-backends
#   foot           终端 App 真正 spawn 的终端（`app.rs` 里就是 `vec!["foot"]`）；
#                  以前只手工装在演示机上，重建 rootfs 就变成"点终端没反应"
set -eu

R=${1:-/build/live-niri/root}

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }

missing() {
  for bin in "$@"; do
    if [ ! -x "$R/usr/bin/$bin" ] && [ ! -x "$R/bin/$bin" ]; then
      return 0
    fi
  done
  return 1
}

if missing pdftoppm pdftotext grim slurp wf-recorder wl-copy wl-paste cliphist xdg-open gio foot; then
  echo "安装桌面工具（poppler-utils / grim / slurp / wl-clipboard / cliphist / xdg-utils / gvfs / foot）"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
      poppler-utils grim slurp wf-recorder wl-clipboard cliphist xdg-utils \
      libglib2.0-bin gsettings-desktop-schemas gvfs gvfs-backends gvfs-fuse foot
  '
else
  echo "桌面工具已在 rootfs，跳过 apt"
fi

for bin in pdftoppm pdftotext grim slurp wf-recorder wl-copy wl-paste cliphist xdg-open gio foot; do
  if [ ! -x "$R/usr/bin/$bin" ] && [ ! -x "$R/bin/$bin" ]; then
    echo "错误：rootfs 里没有 $bin" >&2
    exit 1
  fi
done

# 设置页的「系统代理」写 GSettings。只装 libglib2.0-bin 不够：
# org.gnome.system.proxy 的 schema 在 gsettings-desktop-schemas 里，缺了会
# 报 “No such schema”，界面看起来有开关但写不进去。
if [ ! -f "$R/usr/share/glib-2.0/schemas/org.gnome.system.proxy.gschema.xml" ]; then
  echo "安装 GSettings 代理 schema"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get install -y -qq --no-install-recommends gsettings-desktop-schemas
  '
fi

if [ ! -x "$R/usr/bin/gsettings" ] \
  || [ ! -f "$R/usr/share/glib-2.0/schemas/org.gnome.system.proxy.gschema.xml" ]; then
  echo "错误：rootfs 里没有 gsettings 或 org.gnome.system.proxy schema" >&2
  exit 1
fi

echo "desktop tools ok：poppler / grim / slurp / wf-recorder / wl-clipboard / cliphist / xdg-open / gio(gvfs) / foot / gsettings proxy 已在 rootfs"
