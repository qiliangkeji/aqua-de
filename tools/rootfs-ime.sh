#!/bin/sh
# 把 fcitx5 与中文引擎装进 live rootfs。
#
# 为什么是这一步：aqua-layer 已经接了 text-input-v3，外壳也能收 preedit/commit，
# 但镜像里一直没有输入法引擎，中文用户在备忘录、编辑器、终端里都打不了中文。
# 这里只负责「引擎 + 前端模块」进镜像，会话环境变量由 tools/aqua-session 设置。
#
# 用法：sh tools/rootfs-ime.sh [/build/live-niri/root]
set -eu

R=${1:-/build/live-niri/root}

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }

if [ ! -x "$R/usr/bin/fcitx5" ]; then
  echo "安装 fcitx5 + 中文引擎 + GTK/Qt 前端"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
      fcitx5 fcitx5-chinese-addons \
      fcitx5-frontend-gtk3 fcitx5-frontend-gtk4 fcitx5-frontend-qt5 \
      fcitx5-module-wayland
  '
else
  echo "fcitx5 已在 rootfs，跳过 apt"
fi

for bin in fcitx5 fcitx5-remote; do
  if [ ! -x "$R/usr/bin/$bin" ]; then
    echo "错误：rootfs 里没有 $bin" >&2
    exit 1
  fi
done

# 拼音引擎不是可执行文件，查它的 addon 描述；没有就说明只装了空壳。
if [ ! -f "$R/usr/share/fcitx5/addon/pinyin.conf" ]; then
  echo "错误：fcitx5 没有装拼音引擎（缺 fcitx5-chinese-addons）" >&2
  exit 1
fi

# GTK 前端模块按架构放在 /usr/lib/<triplet>/gtk-3.0/…；缺了只警告，
# 因为 Wayland 原生应用仍可走 text-input-v3，不至于整个输入法不可用。
if ! ls "$R"/usr/lib/*/gtk-3.0/3.0.0/immodules/im-fcitx5.so >/dev/null 2>&1; then
  echo "警告：没找到 GTK3 的 fcitx5 前端模块；GTK3 应用可能只能用 Wayland 输入" >&2
fi

echo "ime ok：fcitx5 / 拼音 / GTK·Qt 前端已在 rootfs（会话变量见 tools/aqua-session）"
