#!/bin/bash
# Aqua DE 唯一的打包入口。
# 用法：bash /build/mk-iso.sh 149
set -e
V=${1:?用法: mk-iso.sh <版本号>，例如 mk-iso.sh 149}
SRC=${SRC:-/build/mine-src/aqua-de}
TGT=${TGT:-/build/tgt-mine}
CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
if [ ! -x "$CARGO_HOME/bin/cargo" ] && [ -x /build/cargo/bin/cargo ]; then
  CARGO_HOME=/build/cargo
fi
if [ ! -d "$RUSTUP_HOME/toolchains" ] && [ -d /build/rustup/toolchains ]; then
  RUSTUP_HOME=/build/rustup
fi
export CARGO_HOME RUSTUP_HOME
R=${ROOTFS:-/build/live-niri/root}
OUT=${OUT:-/build/aqua-de-v$V.iso}
W=${WORK:-/build/iso-work}
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$HOME/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"

if [ ! -e "$R/etc/debian_version" ]; then
  echo "[0/4] 生成基础 rootfs：$R"
  sudo bash "$SRC/tools/rootfs-base.sh" "$R"
fi

echo "[1/4] 编译 $SRC"
cd "$SRC"
# 编译失败必须让脚本停下。若在这里接 `| tail -3`，管道的退出
# 码是 tail 的，cargo 报 E0004 也不影响 `set -e`，于是脚本拿**上一版**的
# `$TGT/release/aqua-shell` 打进 ISO——镜像能启动、版本号是新的、二进制还是旧的，
# 白跑一轮实测才发现 `--cmd state` 少了新字段。
if [ "${AQUA_SKIP_BUILD:-0}" = 1 ]; then
  echo "  跳过 cargo 编译（AQUA_SKIP_BUILD=1，只用 [1.5/4] 检查过的现有产物）"
else
  # iced 依赖指向 qiliangkeji/iced-master 的 aqua-de 分支（含 aqua-layer 需要的
  # Snapshot/damage/draw_damaged 补丁），由 cargo 自行 fetch；构建机需要能访问 GitHub。

  set -o pipefail
  CARGO_HOME="$CARGO_HOME" RUSTUP_HOME="$RUSTUP_HOME" CARGO_TARGET_DIR="$TGT" CARGO_BUILD_JOBS=2 \
    cargo build --release -p aqua-shell -p aqua-mountd -p aqua-portal -p aqua-uinject -p aqua-logind -p aqua-indexd 2>&1 | tail -3
  set +o pipefail
  # 探针是 examples 目标，默认的 `cargo build -p` 不会编；单独编一次，
  # 免得镜像里留下上一版（Access 端到端验收就靠它）。
  set -o pipefail
  CARGO_HOME="$CARGO_HOME" RUSTUP_HOME="$RUSTUP_HOME" CARGO_TARGET_DIR="$TGT" CARGO_BUILD_JOBS=2 \
    cargo build --release -p aqua-portal --examples 2>&1 | tail -3
  set +o pipefail
fi

# ── ustan（Aqua 内置的软件包安装器）────────────────────────────────────────
# 构建机是 Ubuntu 22.04（GTK 4.6），ustan 的 GUI 要 GTK 4.10 + libadwaita 1.6，
# 直接编会卡在 pkg-config。镜像 rootfs 是 Debian trixie（GTK 4.18），所以把源码
# 送进 trixie chroot 编，产物和镜像里的库是同一套。脚本自带一次性依赖安装。
USTAN_TGT=${USTAN_TGT:-/build/tgt-ustan}
if [ "${AQUA_SKIP_BUILD:-0}" = 1 ]; then
  echo "  跳过 ustan 编译（AQUA_SKIP_BUILD=1）"
else
  echo "[1.2/4] 编译 ustan（内置安装器）"
  USTAN_LOG=${USTAN_LOG:-/build/ustan-build.log}
  if ! sh "$SRC/tools/ustan-build.sh" "$SRC/components/ustan" "$USTAN_TGT" \
    >"$USTAN_LOG" 2>&1; then
    echo "错误：ustan 编译失败，最后 40 行：" >&2
    tail -40 "$USTAN_LOG" >&2
    exit 1
  fi
  tail -2 "$USTAN_LOG"
fi

# 真正消费 ScreenCast 的 PipeWire 视频流。Rust 探针只负责 Start 后
# 保持会话；这个 C 小工具连到 niri 导出的 node，协商格式并收帧。宿主机
# 没有 libpipewire 头文件时退回 niri 的 trixie chroot 编译。
echo "[1.6/4] 编译 ScreenCast 消费探针"
CAST_SRC="$SRC/tools/aqua-cast-probe.c"
CAST_BIN="$TGT/aqua-cast-probe"
if pkg-config --exists libpipewire-0.3 2>/dev/null; then
  cc -O2 -Wall -Wextra -o "$CAST_BIN" "$CAST_SRC" \
    $(pkg-config --cflags --libs libpipewire-0.3)
else
  NIRI_CHROOT=${NIRI_CHROOT:-/build/niri/trixie}
  test -d "$NIRI_CHROOT" || {
    echo "错误：没有 libpipewire-0.3 头文件，也找不到 $NIRI_CHROOT" >&2
    exit 1
  }
  sudo cp -f "$CAST_SRC" "$NIRI_CHROOT/tmp/aqua-cast-probe.c"
  sudo chroot "$NIRI_CHROOT" /bin/sh -c \
    'cc -O2 -Wall -Wextra -o /tmp/aqua-cast-probe /tmp/aqua-cast-probe.c $(pkg-config --cflags --libs libpipewire-0.3)'
  sudo cp -f "$NIRI_CHROOT/tmp/aqua-cast-probe" "$CAST_BIN"
  sudo chmod 0755 "$CAST_BIN"
fi
test -x "$CAST_BIN" || { echo "错误：aqua-cast-probe 没有编出来" >&2; exit 1; }

for _b in aqua-shell aqua-mountd aqua-portal aqua-uinject aqua-logind aqua-indexd \
  examples/portal_probe; do
  [ -e "$TGT/release/$_b" ] && touch "$TGT/release/$_b"
done
# ustan 用独立的 target 目录，同一个坑：不 touch 就会被当成「比源码旧」。
# 产物可能归 root（编译走 chroot），所以 touch 也要 sudo。
if [ -e "$USTAN_TGT/release/ustan-gui" ]; then
  sudo touch "$USTAN_TGT/release/ustan" "$USTAN_TGT/release/ustan-gui"
fi

md5sum "$TGT/release/aqua-shell" "$TGT/release/aqua-mountd" "$TGT/release/aqua-portal" "$TGT/release/aqua-uinject" \
  "$TGT/release/aqua-logind" "$TGT/release/aqua-indexd" "$TGT/release/examples/portal_probe" "$CAST_BIN"

# 陈旧检查：源码比二进制新 = 这一版会拿旧二进制打包（「新版本 + 旧行为」的假闭环）。
# 根源是构建机墙上时间比真实时间快 8 小时，sync 落地的源码 mtime 比上一次的
# 二进制还旧，cargo 按 mtime 判 Fresh，**静默跳过编译**（此前实测：
# `Compiling aqua-portal` 之后 md5 一模一样）。sync.sh 现在统一 touch 兜底，
# 这里再挡一层：宁可停下，也不打假包。
echo "[1.5/4] 陈旧检查"
STALE=0
check_newer() {
  bin=$1
  shift
  hit=$(find "$@" -type f \( -name '*.rs' -o -name 'Cargo.toml' \) -newer "$bin" -print -quit 2>/dev/null || true)
  if [ -n "$hit" ]; then
    echo "  源码比 $(basename "$bin") 新：$hit" >&2
    STALE=1
  fi
}
check_newer "$TGT/release/aqua-shell" "$SRC/shell" "$SRC/crates"
check_newer "$TGT/release/aqua-portal" "$SRC/crates/aqua-portal"
check_newer "$TGT/release/examples/portal_probe" "$SRC/crates/aqua-portal"
check_newer "$TGT/release/aqua-uinject" "$SRC/crates/aqua-uinject"
check_newer "$TGT/release/aqua-mountd" "$SRC/crates/aqua-mountd"
check_newer "$TGT/release/aqua-logind" "$SRC/crates/aqua-logind"
check_newer "$TGT/release/aqua-indexd" "$SRC/crates/aqua-indexd"
# ustan 的二进制必须真的在：它在独立 target 目录，[1.2/4] 失败时这里不能放行。
if [ ! -x "$USTAN_TGT/release/ustan-gui" ]; then
  echo "  缺少 $USTAN_TGT/release/ustan-gui（ustan 没编出来）" >&2
  STALE=1
fi
check_newer "$USTAN_TGT/release/ustan-gui" "$SRC/components/ustan/crates" "$SRC/components/ustan/Cargo.toml"
NIRI_GUARD=${NIRI_BIN:-/build/niri/src/target/release/niri}
if [ -d /build/niri/src/src ] && [ -x "$NIRI_GUARD" ]; then
  # 只比仓库里有的文件：构建树里可能留着上一版布局的 `mod.rs` 之类的杂物，
  # 直接 `diff -rq` 会把它当成「不一致」，永远打不了包。
  niri_changed=$(cd "$SRC/compositor/niri/src" && find . -type f -name '*.rs' | while read -r f; do
    cmp -s "$f" "/build/niri/src/src/$f" || echo "$f"
  done | head -n 3)
  if [ -n "$niri_changed" ]; then
    echo "  niri 源码没同步进 /build/niri/src/src：$(echo "$niri_changed" | tr '\n' ' ')" >&2
    STALE=1
  fi
  niri_newer=$(find /build/niri/src/src -type f -name '*.rs' -newer "$NIRI_GUARD" -print -quit 2>/dev/null || true)
  if [ -n "$niri_newer" ]; then
    echo "  niri 源码比 niri 二进制新：$niri_newer" >&2
    STALE=1
  fi
fi
if [ "$STALE" = 1 ]; then
  echo "错误：有源码没编进二进制（会打出「新版本 + 旧二进制」）。先重新编译 / 重跑 niri build.sh；确实要跳过就 AQUA_ALLOW_STALE=1。" >&2
  [ "${AQUA_ALLOW_STALE:-0}" = 1 ] || exit 1
fi

echo "[2/4] 账号 / sudo / 装进 rootfs"
# rootfs 基础目录：chroot 里的 dpkg postinst（adduser）会打开 /run/adduser，
# 缺 /run 时 ssl-cert / cups-client 直接返回 71，cups 整条依赖链都配不上。
# /dev/shm 也一并建好，Java/Qt 类应用在 live 会话里同样要用。
for d in run run/lock dev dev/pts dev/shm tmp var/tmp; do
  sudo mkdir -p "$R/$d"
done
sudo chmod 0755 "$R/run"
sudo chmod 1777 "$R/run/lock" "$R/dev/shm" "$R/tmp" "$R/var/tmp" 2>/dev/null || true

# ISO 账号初始密码：构建时可用 AQUA_PASSWORD 覆盖。
PW=${AQUA_PASSWORD:-aqua1234}
if sudo test -f "$R/etc/shadow"; then
  sudo chroot "$R" /bin/sh -c "echo 'aqua:$PW' | chpasswd"
fi
# root 默认是**无密码**状态（`passwd -S root` → `NP`）：串口 / tty 上按回车
# 就是 root，aqua 那层密码等于白设。这里默认锁掉 root，
# 日常走 aqua + sudo；要应急 shell 用 `init=/bin/sh`。确实需要 root 口令时
# 构建时给 `AQUA_ROOT_PASSWORD=<口令>`。
if [ -n "${AQUA_ROOT_PASSWORD:-}" ]; then
  sudo chroot "$R" /bin/sh -c "echo 'root:$AQUA_ROOT_PASSWORD' | chpasswd"
else
  sudo chroot "$R" passwd -l root 2>/dev/null || sudo chroot "$R" usermod -L root || true
fi
sudo chroot "$R" passwd -S root || echo "警告：rootfs 里没有 passwd，root 状态未改动"
# sudo / polkit 都会做主机名解析：rootfs 里没有 /etc/hosts 时，每一条 sudo
# 都先打一行 "unable to resolve host"，看起来像出错。补一份最小 hosts。
if ! sudo test -f "$R/etc/hosts"; then
  sudo sh -c "printf '127.0.0.1 localhost\n127.0.1.1 aqua-de\n::1 localhost\n' > '$R/etc/hosts'"
fi
if ! sudo chroot "$R" getent group seat >/dev/null 2>&1; then
  sudo chroot "$R" groupadd -r seat
fi
# PipeWire / WirePlumber 以 aqua 身份跑：不在 audio 组时打不开 /dev/snd，
# 结果就是「VM 有声卡、wpctl 里只有 Dummy Output」。每次构建都补一遍（幂等）。
for grp in seat audio video render lpadmin; do
  sudo chroot "$R" usermod -aG "$grp" aqua 2>/dev/null || true
done
sudo chroot "$R" id aqua
# ISO 里没有 sudo 时提权只能走 polkit 弹窗（只适合演示机）。缺了就装，
# 装不上至少把话说清楚，不要让「没有 sudo」静悄悄带进镜像。
if ! sudo test -x "$R/usr/bin/sudo" && ! sudo test -x "$R/bin/sudo"; then
  echo "rootfs 没有 sudo，尝试安装"
  sudo chroot "$R" /bin/sh -c \
    'export DEBIAN_FRONTEND=noninteractive; apt-get install -y -qq --no-install-recommends sudo' \
    || echo "警告：sudo 安装失败，镜像内提权只能走 polkit"
fi
# 系统不再有安装器：账户与密码由首次开机向导收集，改动落在 AQUA-STATE
# 状态盘上，所以镜像里**不需要**任何免密 sudo 规则。rootfs 是复用的，
# 上一版写进去的规则要显式删掉，否则会跟着旧 rootfs 进新 ISO。
sudo rm -f "$R/etc/sudoers.d/aqua-installer"
sudo install -m 0755 "$TGT/release/aqua-shell" "$R/usr/local/bin/aqua-shell"
# 可移动介质自动挂载。rootfs 没有 udisks2，挂载守护自己轮询 lsblk。
sudo install -m 0755 "$TGT/release/aqua-mountd" "$R/usr/local/bin/aqua-mountd"
sudo install -m 0755 "$TGT/release/aqua-logind" "$R/usr/local/bin/aqua-logind"
sudo install -m 0755 "$TGT/release/aqua-indexd" "$R/usr/local/bin/aqua-indexd"
test -x "$R/usr/local/bin/aqua-logind" \
  || { echo "错误：aqua-logind 没有装进 rootfs" >&2; exit 1; }
# Aqua 自己的 portal 后端（当前只实现 Screenshot）。
sudo install -m 0755 "$TGT/release/aqua-portal" "$R/usr/local/bin/aqua-portal"
# uinput 注入器——造一块真的内核输入设备，走 libinput → niri，
# 与物理键盘同一条路（wtype 走的是合成器协议，绕开了 libinput）。
sudo install -m 0755 "$TGT/release/aqua-uinject" "$R/usr/local/bin/aqua-uinject"
test -x "$R/usr/local/bin/aqua-uinject" \
  || { echo "错误：aqua-uinject 没有执行位" >&2; exit 1; }
# 系统安装器已删除：rootfs 是复用的，上一版装进去的二进制要显式清掉，
# 否则会跟着旧 rootfs 进新 ISO（源码删了、镜像里还在）。
sudo rm -f "$R/usr/local/bin/aqua-installer"
# 前端级端到端探针——像真实应用一样调 xdg-desktop-portal，
# 也用于 `access-impl` 直连后端验证权限对话框。必须在镜像里，缺了就是构建错误。
sudo install -m 0755 "$TGT/release/examples/portal_probe" "$R/usr/local/bin/aqua-portal-probe"
cmp -s "$TGT/release/examples/portal_probe" "$R/usr/local/bin/aqua-portal-probe" \
  || { echo "错误：aqua-portal-probe 没装进 rootfs" >&2; exit 1; }
# ScreenCast 真实消费探针；和 portal_probe 的 `capture` 参数配套。
sudo install -m 0755 "$TGT/aqua-cast-probe" "$R/usr/local/bin/aqua-cast-probe"
cmp -s "$TGT/aqua-cast-probe" "$R/usr/local/bin/aqua-cast-probe" \
  || { echo "错误：aqua-cast-probe 没装进 rootfs" >&2; exit 1; }
echo "aqua-portal-probe：$(md5sum "$R/usr/local/bin/aqua-portal-probe")"
echo "aqua-cast-probe：$(md5sum "$R/usr/local/bin/aqua-cast-probe")"
# 设置页「添加用户」的 root 助手；只由 pkexec 调用，密码走 stdin。
sudo install -m 0755 "$SRC/tools/aqua-useradd" "$R/usr/local/bin/aqua-useradd"
cmp -s "$SRC/tools/aqua-useradd" "$R/usr/local/bin/aqua-useradd" \
  || { echo "错误：aqua-useradd 没同步进 rootfs" >&2; exit 1; }
# 固定 PAM 服务名：锁屏/改密不再按候选列表猜（14.6）。
sudo install -D -m 0644 "$SRC/tools/pam.d/aqua" "$R/etc/pam.d/aqua"
cmp -s "$SRC/tools/pam.d/aqua" "$R/etc/pam.d/aqua" \
  || { echo "错误：/etc/pam.d/aqua 没同步进 rootfs" >&2; exit 1; }

# ── ustan：双击软件包的默认打开方式 ─────────────────────────────────────────
# 二进制和外壳同层放 /usr/local/bin；desktop 文件进系统目录，默认关联写
# /etc/xdg/mimeapps.list。用户之后在「设置 → 默认应用」里改的会落到
# ~/.config/mimeapps.list，优先级更高，不会被这份系统默认值盖回去。
for _b in ustan ustan-gui; do
  sudo install -m 0755 "$USTAN_TGT/release/$_b" "$R/usr/local/bin/$_b" \
    || { echo "错误：ustan 没编出来（缺 $_b）" >&2; exit 1; }
done
sudo install -D -m 0644 "$SRC/components/ustan/packaging/io.github.tarilka0gg.Ustan.desktop" \
  "$R/usr/share/applications/io.github.tarilka0gg.Ustan.desktop"
sudo install -D -m 0644 "$SRC/components/ustan/packaging/io.github.tarilka0gg.Ustan.metainfo.xml" \
  "$R/usr/share/metainfo/io.github.tarilka0gg.Ustan.metainfo.xml"
sudo install -D -m 0644 "$SRC/components/ustan/packaging/icons/ustan.svg" \
  "$R/usr/share/icons/hicolor/scalable/apps/ustan.svg"
sudo install -D -m 0644 "$SRC/components/ustan/packaging/mime/aqua-ustan.mimeapps.list" \
  "$R/etc/xdg/mimeapps.list"
# chroot 里没有会话，缓存只能手动刷：desktop 数据库不刷，右键「打开方式」列不出
# ustan；MIME 数据库不刷，xdg-open 还按旧表找默认应用。
sudo chroot "$R" /bin/sh -c \
  'command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q /usr/share/applications || true'
sudo chroot "$R" /bin/sh -c \
  'command -v update-mime-database >/dev/null 2>&1 && update-mime-database /usr/share/mime || true'
cmp -s "$USTAN_TGT/release/ustan-gui" "$R/usr/local/bin/ustan-gui" \
  || { echo "错误：ustan-gui 没装进 rootfs" >&2; exit 1; }
test -s "$R/etc/xdg/mimeapps.list" \
  || { echo "错误：软件包默认关联没写进 rootfs" >&2; exit 1; }
echo "ustan-gui：$(md5sum "$R/usr/local/bin/ustan-gui")"
sudo install -m 0755 "$SRC/tools/aqua-doctor" "$R/usr/local/bin/aqua-doctor"
cmp -s "$SRC/tools/aqua-doctor" "$R/usr/local/bin/aqua-doctor" \
  || { echo "错误：aqua-doctor 没同步进 rootfs" >&2; exit 1; }
# ElyOffice：解包目录存在才装（AppImage 不在仓库里）；缺了只警告，
# 不让一次可选安装挡住整个 ISO 构建。
ELY_SRC=${ELY_SRC:-/build/ely-extract/squashfs-root}
if [ -d "$ELY_SRC" ] || [ -d "$R/opt/elyoffice" ]; then
  sudo bash "$SRC/tools/install-elyoffice.sh" "$R"
else
  echo "警告：没有 $ELY_SRC，ElyOffice 不装（需要时先解包 AppImage）"
fi
bash "$SRC/tools/rootfs-portal.sh" "$R"
# / 验收用的虚拟键盘 / 虚拟指针（wtype / wlrctl）。niri 导出
# zwp_virtual_keyboard_v1 + zwlr_virtual_pointer_v1，VM 里就能精确发按键与
# 相对指针位移，不再被 VNC 注入限制。
bash "$SRC/tools/rootfs-input.sh" "$R"
bash "$SRC/tools/rootfs-tools.sh" "$R"
# 中文输入法：fcitx5 + 拼音引擎 + GTK/Qt 前端。会话变量与 fcitx5 启动在
# tools/aqua-session 里；这里只保证引擎和前端模块进镜像。
bash "$SRC/tools/rootfs-ime.sh" "$R"
# XWayland：配置里的 /usr/local/bin/xwayland-satellite + Xwayland 本体。
bash "$SRC/tools/rootfs-xwayland.sh" "$R"
# CUPS：打印面板要的 lp/lpstat 与 cupsd；cupsd 由 /init 在系统总线后拉起。
bash "$SRC/tools/rootfs-cups.sh" "$R"
# NTP：Live 没有 systemd，chronyd 由 /init 拉起；设置页同步按钮回退到 chronyc。
bash "$SRC/tools/rootfs-time.sh" "$R"
# 开机动画。只装 plymouth + libplymouth5 两个包（dpkg-deb -x 手工解包，
# 不跑 postinst、不触发 update-initramfs），再装 assets/boot 的 aqua 主题。
# 脚本自带自检（plymouthd / drm.so / 主题文件 / plymouthd --help 能跑）。
bash "$SRC/tools/rootfs-boot.sh" "$R"
# 验收脚本本体：只做诊断，不参与桌面日常路径。
sudo install -m 0755 "$SRC/tools/aqua-verify-input" "$R/usr/local/bin/aqua-verify-input"
cmp -s "$SRC/tools/aqua-verify-input" "$R/usr/local/bin/aqua-verify-input" \
  || { echo "错误：aqua-verify-input 没同步进 rootfs" >&2; exit 1; }
NIRI_BIN=${NIRI_BIN:-/build/niri/src/target/release/niri}
if sudo test -x "$NIRI_BIN"; then
  # 旧二进制留在构建机（/build/niri.prev），**不要**放进 rootfs：
  # 它会被 initrd 打包，白白给 ISO 增加约 10 MB。
  if sudo test -x "$R/usr/local/bin/niri"; then
    sudo cp -f "$R/usr/local/bin/niri" /build/niri.prev 2>/dev/null || true
  fi
  sudo cp -f "$NIRI_BIN" "$R/usr/local/bin/niri"
  sudo chmod 0755 "$R/usr/local/bin/niri"
  cmp -s "$NIRI_BIN" "$R/usr/local/bin/niri" \
    || { echo "错误：niri 没进 rootfs" >&2; exit 1; }
  echo "niri：$(md5sum "$R/usr/local/bin/niri")"
  # 产物自检：断电后 rlib 可能被写成 0 字节，cargo 仍会“成功”链接出一个
  # 立刻返回 0 的空壳。曾这样发过一版起不来的 ISO（niri 启动即退出）。
  # 在构建 chroot 里跑一次 `niri --version`，没有版本号就直接停。
  if [ -x /build/niri/trixie/usr/bin/env ]; then
    if [ ! -e /build/niri/trixie/build/live-niri ]; then
      sudo mkdir -p /build/niri/trixie/build
      mountpoint -q /build/niri/trixie/build || sudo mount --bind /build /build/niri/trixie/build
    fi
    niri_ver=$(sudo chroot /build/niri/trixie "$NIRI_BIN" --version 2>/dev/null || true)
    case "$niri_ver" in
      niri\ *) echo "niri 自检：$niri_ver" ;;
      *) echo "错误：niri 二进制不工作（--version 输出为空），拒绝打包" >&2; exit 1 ;;
    esac
  fi
else
  echo "错误：找不到 $NIRI_BIN（先跑 /build/niri/build.sh）" >&2
  exit 1
fi
# 外壳守护：崩了退避重启、连续崩 5 次就停，stderr 追加到 /tmp/aqua-shell.log。
# config.kdl 里 spawn 的是 aqua-session，由它按 session-mode 决定起向导还是桌面。
sudo install -m 0755 "$SRC/tools/aqua-shell-guard" "$R/usr/local/bin/aqua-shell-guard"
sudo install -m 0755 "$SRC/tools/aqua-session" "$R/usr/local/bin/aqua-session"
sudo install -m 0755 "$SRC/tools/aqua-supervisor" "$R/usr/local/bin/aqua-supervisor"
sudo install -D -m 0644 "$SRC/tools/aqua-services-system.conf" \
  "$R/usr/local/share/aqua/services-system.conf"
sudo install -D -m 0644 "$SRC/tools/aqua-services-session.conf" \
  "$R/usr/local/share/aqua/services-session.conf"
sudo install -D -m 0644 "$SRC/tools/aqua-services-portal.conf" \
  "$R/usr/local/share/aqua/services-portal.conf"
sudo install -m 0755 "$SRC/tools/_init_niri_live" "$R/init"
sudo install -m 0644 "$SRC/niri-config/config.kdl" "$R/etc/niri/config.kdl"
sudo md5sum "$R/usr/local/bin/aqua-shell" "$R/usr/local/bin/aqua-mountd" "$R/usr/local/bin/aqua-portal" "$R/usr/local/bin/aqua-shell-guard" \
  "$R/usr/local/bin/aqua-session" "$R/init" "$R/etc/niri/config.kdl"
grep -n 'spawn-sh-at-startup' "$R/etc/niri/config.kdl"
# 装机校验：不能只看 md5 打印，三份输入必须真的和源码逐字节一致。
# 这一步拦的是「源码改了、rootfs 还是旧文件」的假闭环（本轮 /init 就栽过）。
cmp -s "$SRC/niri-config/config.kdl" "$R/etc/niri/config.kdl" \
  || { echo "错误：config.kdl 没同步进 rootfs" >&2; exit 1; }
cmp -s "$SRC/tools/_init_niri_live" "$R/init" \
  || { echo "错误：/init 没同步进 rootfs" >&2; exit 1; }
cmp -s "$SRC/tools/aqua-shell-guard" "$R/usr/local/bin/aqua-shell-guard" \
  || { echo "错误：aqua-shell-guard 没同步进 rootfs" >&2; exit 1; }
cmp -s "$SRC/tools/aqua-session" "$R/usr/local/bin/aqua-session" \
  || { echo "错误：aqua-session 没同步进 rootfs" >&2; exit 1; }
cmp -s "$SRC/tools/aqua-supervisor" "$R/usr/local/bin/aqua-supervisor" \
  || { echo "错误：aqua-supervisor 没同步进 rootfs" >&2; exit 1; }
cmp -s "$SRC/tools/aqua-services-system.conf" "$R/usr/local/share/aqua/services-system.conf" \
  || { echo "错误：services-system.conf 没同步进 rootfs" >&2; exit 1; }
cmp -s "$SRC/tools/aqua-services-session.conf" "$R/usr/local/share/aqua/services-session.conf" \
  || { echo "错误：services-session.conf 没同步进 rootfs" >&2; exit 1; }
# 录屏后端：镜像里至少得有一个能录的东西，否则设置页只能显示「缺少录屏后端」。
# gpu-screen-recorder / wl-screenrec 不一定在 Debian 仓库里，wf-recorder 是兜底。
if ! find "$R/usr/bin" "$R/usr/local/bin" -maxdepth 1 \
  \( -name 'gpu-screen-recorder' -o -name 'wl-screenrec' -o -name 'wf-recorder' \) \
  -print -quit | grep -q .; then
  echo "错误：rootfs 里没有任何录屏后端（gpu-screen-recorder / wl-screenrec / wf-recorder）" >&2
  exit 1
fi
cmp -s "$SRC/tools/aqua-services-portal.conf" "$R/usr/local/share/aqua/services-portal.conf" \
  || { echo "错误：services-portal.conf 没同步进 rootfs" >&2; exit 1; }
# 验收用开关：`AQUA_OOBE_STATE_DEMO=1` 时烤一份「上次向导选了 English + 东京」
# 的状态进 /etc，用来验证冷启动确实会跳过向导并恢复环境。真正持久化走
# AQUA-STATE 盘上的 ~/.config/aqua/oobe.state，这一份只是没有可写盘时的替身。
if [ "${AQUA_OOBE_STATE_DEMO:-0}" = 1 ]; then
  printf 'TZ=Asia/Tokyo\nLANG=en_US.UTF-8\nLANGUAGE=en_US:en\nXKB=us\nDONE=1\n' \
    | sudo tee "$R/etc/aqua-oobe.state" >/dev/null
  echo "demo: /etc/aqua-oobe.state（English + Asia/Tokyo）"
else
  # rootfs 不是每次从零重建，上一版验收用的状态文件会留在里面（曾带着
  # demo 状态出厂，开机直接跳过向导）。正常构建必须把它清掉。
  sudo rm -f "$R/etc/aqua-oobe.state"
fi
test -x "$R/usr/local/bin/aqua-session" \
  || { echo "错误：aqua-session 没有执行位" >&2; exit 1; }
grep -q 'aqua-session' "$R/etc/niri/config.kdl" \
  || { echo "错误：config.kdl 的 spawn 没指向 aqua-session（OOBE 永远起不来）" >&2; exit 1; }
test -x "$R/usr/local/bin/aqua-shell-guard" \
  || { echo "错误：aqua-shell-guard 没有执行位" >&2; exit 1; }
test -x "$R/usr/local/bin/aqua-supervisor" \
  || { echo "错误：aqua-supervisor 没有执行位" >&2; exit 1; }
test -r "$R/usr/local/share/aqua/services-system.conf" \
  || { echo "错误：services-system.conf 缺失" >&2; exit 1; }
test -r "$R/usr/local/share/aqua/services-session.conf" \
  || { echo "错误：services-session.conf 缺失" >&2; exit 1; }
test -r "$R/usr/local/share/aqua/services-portal.conf" \
  || { echo "错误：services-portal.conf 缺失" >&2; exit 1; }
test -x "$R/usr/local/bin/aqua-mountd" \
  || { echo "错误：aqua-mountd 没有执行位" >&2; exit 1; }
echo "装机校验：config.kdl / init / guard / mountd / portal 与源码一致"
# 开机动画必须真的进了 rootfs（rootfs-boot.sh 已自检过一次，这里再挡一层
# 「调用顺序被挪走 / 脚本被跳过」，避免又出一版没有 splash 的 ISO）。
test -x "$R/usr/sbin/plymouthd" \
  || { echo "错误：rootfs 里没有 plymouthd（开机动画会整段消失）" >&2; exit 1; }
for f in aqua.plymouth aqua.script logo.png bar-bg.png bar-fill.png; do
  cmp -s "$SRC/assets/boot/$f" "$R/usr/share/plymouth/themes/aqua/$f" \
    || { echo "错误：Plymouth 主题没进 rootfs：$f" >&2; exit 1; }
done
echo "开机动画：plymouthd + aqua 主题已进 rootfs"
# 运行环境三件套：脚本被跳过时在这里停，而不是等用户进桌面才发现没输入法/X11/打印。
test -x "$R/usr/bin/fcitx5" && test -f "$R/usr/share/fcitx5/addon/pinyin.conf" \
  || { echo "错误：fcitx5 / 拼音引擎没进 rootfs" >&2; exit 1; }
test -x "$R/usr/local/bin/xwayland-satellite" \
  && { test -x "$R/usr/bin/xwayland" || test -x "$R/usr/bin/Xwayland"; } \
  || { echo "错误：xwayland-satellite / Xwayland 没进 rootfs" >&2; exit 1; }
test -x "$R/usr/sbin/cupsd" && test -x "$R/usr/bin/lp" && test -x "$R/usr/bin/lpstat" \
  || { echo "错误：CUPS 的 cupsd / lp / lpstat 没进 rootfs" >&2; exit 1; }
test -x "$R/usr/bin/gsettings" \
  && test -f "$R/usr/share/glib-2.0/schemas/org.gnome.system.proxy.gschema.xml" \
  || { echo "错误：gsettings / 系统代理 schema 没进 rootfs" >&2; exit 1; }
echo "运行环境：fcitx5 / xwayland-satellite / CUPS / gsettings 代理已进 rootfs"

echo "[2.5/4] 写入 /etc/aqua-build"
[ -n "$V" ] || { echo "错误：版本号为空" >&2; exit 1; }
BUILD_STAMP=$(date -u '+%Y-%m-%dT%H:%M:%SZ')
PKG_HASH=$(sha256sum "$SRC/tools/packages.txt" | awk '{print $1}')
BAKE=$(mktemp)
{
  echo "AQUA_VERSION=$V"
  echo "AQUA_BUILD_TIME=$BUILD_STAMP"
  echo "AQUA_DEBIAN_SNAPSHOT=${AQUA_DEBIAN_SNAPSHOT:-none}"
  echo "AQUA_PACKAGES_SHA256=$PKG_HASH"
} >"$BAKE"
sudo install -m 0644 "$BAKE" "$R/etc/aqua-build" || {
  echo "错误：写不进 $R/etc/aqua-build（版本号会退回 BUILD_TAG）" >&2
  rm -f "$BAKE"
  exit 1
}
rm -f "$BAKE"
grep -qx "AQUA_VERSION=$V" "$R/etc/aqua-build" || {
  echo "错误：$R/etc/aqua-build 里的版本不是 $V" >&2
  exit 1
}
echo "  版本身份：AQUA_VERSION=$V  AQUA_BUILD_TIME=$BUILD_STAMP"

echo "[3/4] rootfs.squashfs + 小 initramfs"
mkdir -p "$W"

# 空间门槛：squashfs（~1.2 GB）→ isoroot → ISO（~1.3 GB），峰值约 2.5 GB，
# grub-mkrescue 自己还要一点临时空间。低于 3 GB 直接停，别写出截断的 ISO
# （曾有一次只剩 114 MB，日志照样打了 ISO_DONE）。
AVAIL=$(df -Pk "$W" | awk 'NR==2{print int($4/1024)}')
[ "$AVAIL" -ge 3072 ] || {
  echo "错误：$W 只剩 ${AVAIL} MB，至少 3 GB（先清 /build 上的旧 ISO）" >&2
  exit 1
}

# ── 第一段 initramfs（busybox + 存储模块 + /init）────────────────────────────
# 只给 ISO 自己用：/live/initrd.img 挂 squashfs + overlay（上层落在 AQUA-STATE
# 状态盘上，没有盘就退回 tmpfs）。系统不再安装到磁盘，所以不需要再往 rootfs
# 里塞一份「已安装系统的种子」。
INITRD="$W/initrd.img"
rm -f "$INITRD"
ROOTFS="$R" WORK="$W" SRC="$SRC" bash "$SRC/tools/mk-initramfs.sh" "$INITRD"
# rootfs 是复用的：上一版留下的种子文件没人读了，显式删掉别白占 squashfs。
sudo rm -f "$R/usr/lib/aqua/initrd-installed.img"

# ── 真正的根：只读 squashfs ─────────────────────────────────────────────────
# 此前是把整棵 3 GB rootfs `cpio | zstd` 成 ~1.3 GB initrd：GRUB 在 BIOS
# 下要按字节读完整份、内核再全解进内存，光驱上 215 s 才进内核、333 s 到 OOBE，
# 而且 3 GB 内存被钉死（ramfs 回收不掉）。现在 rootfs 只压一次放 ISO 上，
# 启动时按需读，initramfs 只剩 busybox + 存储模块。
#   · zstd：与内核 CONFIG_SQUASHFS_ZSTD=y 一致（已核对 config）；
#   · 256K 块：1M 块顺序读快，但随机读要解压整块，光驱上反而更慢。
SQFS="$W/rootfs.squashfs"
rm -f "$SQFS"
echo "  mksquashfs（3 GB rootfs，几分钟）"
sudo mksquashfs "$R" "$SQFS" -noappend -comp zstd -Xcompression-level 9 \
  -b 256K -processors "$(nproc)" -quiet
ls -l "$SQFS"
# 只读超级块自检：解不开的 squashfs 在开机时表现成「卡在品牌图」，最难查。
unsquashfs -s "$SQFS" >/dev/null \
  || { echo "错误：$SQFS 不是可读的 squashfs" >&2; exit 1; }

# ── 第一段 init + 存储模块 ───────────────────────────────────────────────────
# 已在上面生成。装机校验：这两个文件缺一个，开机就是黑屏 + 「找不到卷标」。
# 注意 `cpio -t` 列出来的路径**不带** `./` 前缀（"init" 而不是 "./init"），
# 按 './init' 匹配会误判成缺失——此前第一次构建就栽在这。
(cd "$W" && zstd -dcq "$INITRD" | cpio -t 2>/dev/null) | grep -Eqx '(\./)?init' \
  || { echo "错误：initramfs 里没有 /init" >&2; exit 1; }
(cd "$W" && zstd -dcq "$INITRD" | cpio -t 2>/dev/null) | grep -Eqx '(\./)?loadmods' \
  || { echo "错误：initramfs 里没有 /loadmods（模块表没生成）" >&2; exit 1; }

rm -rf "$W/isoroot"
mkdir -p "$W/isoroot/live" "$W/isoroot/boot/grub"
# ── 图形引导：GRUB（替代 isolinux）────────────────────────────────────
# 为什么换：isolinux 在 vesamenu 画出来之前会先打一行自己的
# `ISOLINUX 6.04 … Copyright …` 文本横幅，这一行没有任何配置项能关掉
# （MENU CLEAR 只是菜单出现后清屏，那时它已经被底图盖住了）。GRUB 走
# gfxterm，第一帧就是 1024×768 的品牌图，没有这段裸文本。
# 顺带拿到 EFI 引导（grub-mkrescue 自带 BOOTX64.EFI），之前的 UEFI-only
# 机器不能启动的问题一起解决。
cp "$SRC/assets/boot/menu-bg.png" "$W/isoroot/boot/grub/menu-bg.png"
cp /usr/share/grub/unicode.pf2 "$W/isoroot/boot/grub/unicode.pf2"
cat > "$W/isoroot/boot/grub/grub.cfg" <<'CFG'
# 品牌画面 + 隐藏菜单：macOS 的启动盘不会先给一张「选哪个内核」的菜单。
# timeout_style=hidden 让条目和倒计时都不画，只剩 background_image；
# 需要排障时按 ↑/Esc 仍能叫出菜单（两条目：正常启动 / verbose）。
#
# 10 秒等待改成 2 秒。隐藏菜单下用户看不到倒计时，只会觉得
# 「品牌图卡住不动」；2 秒仍够在启动瞬间按 ↑ 叫出排障项。
set timeout=2
set default=0
set timeout_style=hidden
insmod all_video
insmod gfxterm
insmod png
loadfont /boot/grub/unicode.pf2
set gfxmode=1024x768
set gfxpayload=keep
terminal_output gfxterm
background_image /boot/grub/menu-bg.png

# 正常入口：ISO 启动就是正式系统。第一次进向导（账户 / 密码 / 语言 /
# 地区 / 键盘），之后改动落在 ext4 状态盘上。
# 注意：没有可写 ext4 数据盘时**不会**自动退回内存盘——第一段 init 会停在
# 救援页，要跑内存会话必须显式选下面的 RAM session 入口（等同于内核参数
# aqua.state=ram）。
menuentry "Aqua DE" {
  linux /live/vmlinuz rdinit=/init quiet splash loglevel=3 vt.global_cursor_default=0 consoleblank=0 plymouth.ignore-serial-consoles console=tty0 console=ttyS0,115200
  initrd /live/initrd.img
}

# 内存会话入口：没有数据盘（或盘坏了）时先把桌面跑起来。改动重启全丢，
# 适合排障和首次分区；和正常入口相比只多了 aqua.state=ram。
menuentry "Start Aqua DE (RAM session, changes are lost on reboot)" {
  linux /live/vmlinuz rdinit=/init aqua.state=ram quiet splash loglevel=3 vt.global_cursor_default=0 consoleblank=0 plymouth.ignore-serial-consoles console=tty0 console=ttyS0,115200
  initrd /live/initrd.img
}

# 排障入口：完整内核日志（aqua.nosplash 让 /init 不起 Plymouth）
menuentry "Start Aqua DE (verbose boot, full kernel log)" {
  linux /live/vmlinuz rdinit=/init aqua.nosplash console=tty0 console=ttyS0,115200 loglevel=7 ignore_loglevel
  initrd /live/initrd.img
}
CFG
VMLINUZ=$(ls "$R"/boot/vmlinuz-* 2>/dev/null | head -n 1)
test -n "$VMLINUZ" || { echo "错误：rootfs 里没有 /boot/vmlinuz-*" >&2; exit 1; }
echo "  内核：$(basename "$VMLINUZ")"
cp "$VMLINUZ" "$W/isoroot/live/vmlinuz"
mv "$INITRD" "$W/isoroot/live/initrd.img"
# squashfs 直接搬进 isoroot（不 cp）：1.2 GB 再复制一份在 40 GB 盘上会顶到边。
sudo mv "$SQFS" "$W/isoroot/live/rootfs.squashfs"
ls -l "$W/isoroot/live/"

echo "[4/4] grub-mkrescue → $OUT"
# grub-mkrescue 会做 El Torito（BIOS）+ EFI 两套引导，卷标仍叫 AQUA_DE。
# 它同时把 boot_hybrid.img 写进 System Area，U 盘 dd 也能启动。
grub-mkrescue -o "$OUT" "$W/isoroot" -- -volid AQUA_DE 2>&1 | tail -4
ls -l "$OUT"
rm -rf "$W/isoroot"
bash "$SRC/tools/write-build-manifest.sh" "$OUT" "$V" "$R" "$SRC" \
  || { echo "错误：构建清单没写出来（/etc/aqua-build 会缺），拒绝出包" >&2; exit 1; }
if [ "${AQUA_UPDATE_BUNDLE:-0}" = "1" ]; then
  BUNDLE_ARGS="--iso $OUT"
  if [ -n "${AQUA_UPDATE_BASE:-}" ]; then
    BUNDLE_ARGS="--iso $OUT --base $AQUA_UPDATE_BASE"
  fi
  # shellcheck disable=SC2086 # 参数是有意拆开的
  if ! bash "$SRC/tools/make-update-bundle.sh" "$R" "$V" "$(dirname "$OUT")" $BUNDLE_ARGS; then
    echo "警告：更新包没打出来（ISO 本身不受影响）" >&2
  fi
fi
echo ISO_DONE "$OUT"
