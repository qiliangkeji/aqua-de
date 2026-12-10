#!/bin/sh
# 把 Plymouth 与 aqua 主题装进 live rootfs。
#
# 只装两个包：plymouth + libplymouth5（Debian trixie 24.004.60-5）。
# **不跑 apt 的 postinst**：postinst 会调 update-initramfs，在 chroot 里会去建
# 一份谁也用不上的 initrd（还会因为 /etc/fstab 缺失报错）。这里用 dpkg-deb -x
# 手工解包 + ldconfig，rootfs 里只多出这两个包的文件，不注册到 dpkg 数据库。
#
# 用法：sh tools/rootfs-boot.sh [/build/live-niri/root]
# 依赖：宿主机的 dpkg-deb / sha256sum / ldconfig（构建机都有）。
#
# 幂等：包已在 rootfs 就跳过解包；主题与配置每次覆盖（源码为准）。
set -eu

R=${1:-/build/live-niri/root}
SRC=$(cd "$(dirname "$0")/.." && pwd)
V=24.004.60-5
CACHE=${AQUA_PLYMOUTH_CACHE:-/build/plymouth-debs}
SHA_PLYMOUTH=8b452ef36409edf221dcdcc6397f830c5ab73532b3d0f4385321f80674153fd7
SHA_LIBPLYMOUTH5=c81e863c17f05837ff85f975dd310d6fc88da663fa8e6a26d2d70b00ed47b1fa

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }
[ -f "$SRC/assets/boot/aqua.plymouth" ] || { echo "错误：缺 assets/boot（先跑 tools/gen-boot-logo）" >&2; exit 1; }

# ── 1) 两个 deb：先看构建机缓存，缺了就从 rootfs 自己的 trixie 源下载 ──────
# `--download-only` 只落 /var/cache/apt/archives，不跑 dpkg，也就不会触发 postinst。
if [ ! -f "$CACHE/plymouth_${V}_amd64.deb" ] || [ ! -f "$CACHE/libplymouth5_${V}_amd64.deb" ]; then
  echo "Plymouth 包不在 $CACHE，从 rootfs 的 apt 源下载 $V"
  sudo mkdir -p "$CACHE"
  sudo chroot "$R" /bin/sh -c \
    "export DEBIAN_FRONTEND=noninteractive; apt-get install --download-only -y -qq --no-install-recommends plymouth=$V libplymouth5=$V"
  for p in plymouth libplymouth5; do
    sudo mv "$R/var/cache/apt/archives/${p}_${V}_amd64.deb" "$CACHE/"
  done
fi
sudo chown "$(id -u):$(id -g)" "$CACHE"/*.deb 2>/dev/null || true

# 版本钉死 + 内容校验：源上换了包（或缓存被污染）就在这里停，不要带进镜像。
echo "$SHA_PLYMOUTH  $CACHE/plymouth_${V}_amd64.deb" | sha256sum -c - >/dev/null
echo "$SHA_LIBPLYMOUTH5  $CACHE/libplymouth5_${V}_amd64.deb" | sha256sum -c - >/dev/null

# ── 2) 解包（不跑 postinst） ────────────────────────────────────────────
if [ ! -x "$R/usr/sbin/plymouthd" ]; then
  echo "解包 plymouth + libplymouth5 → $R"
  sudo dpkg-deb -x "$CACHE/libplymouth5_${V}_amd64.deb" "$R"
  sudo dpkg-deb -x "$CACHE/plymouth_${V}_amd64.deb" "$R"
  sudo ldconfig -r "$R"
else
  echo "plymouthd 已在 rootfs，跳过解包"
fi
sudo mkdir -p "$R/var/lib/plymouth" "$R/run/plymouth"

# ── 3) 主题与资产（以仓库为准，每次覆盖） ──────────────────────────────
THEME="$R/usr/share/plymouth/themes/aqua"
sudo mkdir -p "$THEME"
for f in aqua.plymouth aqua.script logo.png bar-bg.png bar-fill.png; do
  sudo install -m 0644 "$SRC/assets/boot/$f" "$THEME/$f"
done

# ── 4) plymouthd 配置：默认走 aqua 主题，不做 ShowDelay ────────────────
# 发行版默认（/usr/share/plymouth/plymouthd.defaults）写的是 Theme=ceratopsian，
# 那个主题根本没装，不覆盖就会退回 text。DeviceTimeout=8：8 秒内拿不到 DRM
# 设备就退回 frame-buffer，不让启动卡在动画上。
sudo mkdir -p "$R/etc/plymouth"
sudo tee "$R/etc/plymouth/plymouthd.conf" >/dev/null <<'CONF'
[Daemon]
Theme=aqua
ShowDelay=0
DeviceTimeout=8
CONF

# ── 4.5) 系统基础配置默认值（语言 / 键盘 / 主机名 / hosts）──────
# 语言 / 键盘 / 主机名在这里一并写进 rootfs；这里不跑向导（OOBE 由桌面会话启动，
# 且需要持久化），只把 Live 演示需要的默认值烤进 rootfs。
# rootfs 里原本只有 C.utf8，连 zh_CN.UTF-8 都没有——因为 locales 源码包没装。
# 从构建机拷 zh_CN 的源码 + UTF-8 字符映射表，再 chroot 里 localedef 生成，
# 比 apt 装 locales 包轻（只多约 200 KB）。
sudo mkdir -p "$R/usr/share/i18n/locales" "$R/usr/share/i18n/charmaps"
# zh_CN 的 locale 定义里 `copy "i18n"`，所以不能只拷 zh_CN 一个文件，
# 整套 definitions 一起进（约 3 MB），否则 localedef 报 "cannot open `i18n'"。
sudo cp -a /usr/share/i18n/locales/. "$R/usr/share/i18n/locales/"
sudo cp /usr/share/i18n/charmaps/UTF-8.gz "$R/usr/share/i18n/charmaps/UTF-8.gz"
sudo chroot "$R" /usr/bin/localedef -i zh_CN -f UTF-8 zh_CN.UTF-8 >/dev/null 2>&1 || true
# en_US.UTF-8 也要有：OOBE 里选 English 时 LANG 会切到 en_US.UTF-8，
# 没生成的话所有程序都会静默退回 C（日期变英文但那是因为干脆没 locale 数据）。
sudo chroot "$R" /usr/bin/localedef -i en_US -f UTF-8 en_US.UTF-8 >/dev/null 2>&1 || true
sudo tee "$R/etc/default/locale" >/dev/null <<'LOCALE'
LANG=zh_CN.UTF-8
LANGUAGE=zh_CN:zh
LC_CTYPE=zh_CN.UTF-8
LC_NUMERIC=zh_CN.UTF-8
LC_TIME=zh_CN.UTF-8
LC_COLLATE=zh_CN.UTF-8
LC_MONETARY=zh_CN.UTF-8
LC_MESSAGES=zh_CN.UTF-8
LC_PAPER=zh_CN.UTF-8
LC_NAME=zh_CN.UTF-8
LC_ADDRESS=zh_CN.UTF-8
LC_TELEPHONE=zh_CN.UTF-8
LC_MEASUREMENT=zh_CN.UTF-8
LC_IDENTIFICATION=zh_CN.UTF-8
LOCALE
# 键盘：美式。没有输入法（rootfs 里没有 fcitx/ibus），拼音输入等装了 IME 再谈，
# 这里先把「底层布局」定死，免得以后装 IME 时基线飘。
sudo tee "$R/etc/default/keyboard" >/dev/null <<'KBD'
XKBMODEL="pc105"
XKBLAYOUT="us"
XKBVARIANT=""
XKBOPTIONS=""
BACKSPACE="guess"
KBD
echo "aqua-de" | sudo tee "$R/etc/hostname" >/dev/null
sudo tee "$R/etc/hosts" >/dev/null <<'HOSTS'
127.0.0.1	localhost
127.0.1.1	aqua-de
::1	localhost ip6-localhost ip6-loopback
HOSTS
sudo mkdir -p "$R/etc/xdg/foot"
sudo tee "$R/etc/xdg/foot/foot.ini" >/dev/null <<'FOOTINI'
[main]
term=xterm-256color
FOOTINI

# ── 5) 自检：可执行、渲染器、主题、库缓存 ──────────────────────────────
fail=0
check() { [ -e "$1" ] || { echo "错误：缺 $1" >&2; fail=1; }; }
check "$R/usr/sbin/plymouthd"
check "$R/usr/bin/plymouth"
check "$R/usr/lib/x86_64-linux-gnu/plymouth/renderers/drm.so"
check "$R/usr/lib/x86_64-linux-gnu/plymouth/renderers/frame-buffer.so"
check "$R/usr/lib/x86_64-linux-gnu/plymouth/script.so"
for f in aqua.plymouth aqua.script logo.png bar-bg.png bar-fill.png; do
  check "$THEME/$f"
  cmp -s "$SRC/assets/boot/$f" "$THEME/$f" \
    || { echo "错误：主题文件与源码不一致：$f" >&2; fail=1; }
done
[ "$(sudo sed -n 's/^Theme=//p' "$R/etc/plymouth/plymouthd.conf")" = aqua ] \
  || { echo "错误：plymouthd.conf 的 Theme 不是 aqua" >&2; fail=1; }
# 基础配置自检：locale 生成成功、三个默认文件都在
sudo chroot "$R" /usr/bin/locale -a 2>/dev/null | grep -qi '^zh_CN\.utf8$' \
  || { echo "错误：rootfs 里没有生成 zh_CN.UTF-8" >&2; fail=1; }
sudo chroot "$R" /usr/bin/locale -a 2>/dev/null | grep -qi '^en_US\.utf8$' \
  || { echo "错误：rootfs 里没有生成 en_US.UTF-8（OOBE 选 English 会退回 C）" >&2; fail=1; }
for f in etc/default/locale etc/default/keyboard etc/hostname etc/hosts etc/xdg/foot/foot.ini; do
  check "$R/$f"
done
check "$R/usr/share/terminfo/x/xterm-256color"
# 动态链接一定要通：libply-boot-client.so.5 等由 libplymouth5 提供，
# 只解包不跑 ldconfig 的话 /usr/bin/plymouth 会找不到库（开机动画会静默消失）。
sudo chroot "$R" /bin/sh -c 'LD_LIBRARY_PATH= /usr/sbin/plymouthd --help' >/dev/null 2>&1 \
  || { echo "错误：rootfs 里的 plymouthd 跑不起来（库没装好）" >&2; fail=1; }
[ "$fail" = 0 ] || exit 1

echo "boot splash ok：plymouth $V + aqua 主题（drm / frame-buffer / script 三个渲染面齐全）"
