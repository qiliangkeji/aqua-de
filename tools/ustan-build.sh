#!/bin/sh
# 在 trixie chroot 里编译 ustan（Aqua 内置的软件包安装器）。
#
# 为什么不在构建机上直接编：构建机是 Ubuntu 22.04，GTK 只有 4.6、libadwaita 1.1，
# 而 ustan 的 GUI 声明的是 GTK 4.10 + libadwaita 1.6（gtk::FileDialog、adw 1.6 控件）。
# 镜像 rootfs 是 Debian trixie（GTK 4.18 + libadwaita 1.7），所以在 trixie chroot
# 里编，编译期头文件和运行期库是同一套，不会出现「编得过、镜像里跑不起来」。
#
# 用法：tools/ustan-build.sh <ustan 源码目录> [产物目录]
#   源码目录：aqua-de/components/ustan
#   产物目录：默认 /build/tgt-ustan，产出 release/ustan、release/ustan-gui
#
# 环境变量：
#   USTAN_CHROOT  trixie chroot（默认 /build/niri/trixie，mk-iso 编 cast 探针也用它）
#   USTAN_RUST    chroot 里 rustup 装的工具链（默认 stable）
#
# 首次运行会在 chroot 里装 GTK4/libadwaita 开发包和 rustup（各几百 MB，只装一次）；
# 之后 cargo 走 /root/.cargo 的缓存，只编改动的 crate。
set -eu

SRC=${1:?用法: ustan-build.sh <ustan 源码目录> [产物目录]}
OUT=${2:-/build/tgt-ustan}
CHROOT=${USTAN_CHROOT:-/build/niri/trixie}
RUST=${USTAN_RUST:-stable}

test -f "$SRC/Cargo.toml" || { echo "错误：$SRC 不是 ustan 源码目录" >&2; exit 1; }
test -d "$CHROOT" || {
  echo "错误：找不到 chroot $CHROOT（用 USTAN_CHROOT 指定一个 Debian trixie chroot）" >&2
  exit 1
}

if [ "$(id -u)" -eq 0 ]; then
  SUDO=""
else
  SUDO="sudo -n"
  $SUDO true || { echo "错误：需要 root 进 chroot（sudo 免密不可用）" >&2; exit 1; }
fi

IN_SRC="$CHROOT/root/ustan"
IN_TGT="$CHROOT/root/ustan-target"

# 构建机重启后 chroot 里的 /proc 不会自动回来；rustup/cargo 要靠
# /proc/self/exe 找自己，缺了就是「装不上 Rust」。每次编译前补挂一次。
if ! mountpoint -q "$CHROOT/proc" 2>/dev/null; then
  $SUDO mount -t proc proc "$CHROOT/proc" 2>/dev/null || true
fi

# ── chroot 依赖 ─────────────────────────────────────────────────────────────
# 只在缺的时候装：日常构建不该每次跑 apt。
echo "[ustan] 检查 chroot 依赖"
$SUDO chroot "$CHROOT" /bin/sh -c '
  set -e
  if ! pkg-config --exists gtk4 2>/dev/null || ! pkg-config --exists libadwaita-1 2>/dev/null; then
    echo "  安装 libgtk-4-dev / libadwaita-1-dev（只装一次）"
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      libgtk-4-dev libadwaita-1-dev pkg-config build-essential ca-certificates curl git
  fi
  pkg-config --modversion gtk4 libadwaita-1
' || { echo "错误：chroot 里装不上 GTK4/libadwaita 开发包" >&2; exit 1; }

echo "[ustan] 检查 Rust 工具链"
$SUDO chroot "$CHROOT" /bin/sh -c "
  set -e
  if [ ! -x /root/.cargo/bin/cargo ]; then
    echo '  安装 rustup（只装一次）'
    curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --default-toolchain $RUST --no-modify-path
  fi
  /root/.cargo/bin/cargo --version
" || { echo "错误：chroot 里装不上 Rust" >&2; exit 1; }

# ── 源码进 chroot ───────────────────────────────────────────────────────────
# target 留在 chroot 里单独的目录，源码可以整棵换掉，不必为了增量编译保留旧文件。
echo "[ustan] 同步源码"
$SUDO rm -rf "$IN_SRC"
$SUDO mkdir -p "$IN_SRC"
$SUDO cp -a "$SRC/." "$IN_SRC/"
$SUDO rm -rf "$IN_SRC/target"
$SUDO find "$IN_SRC/crates" -type f \( -name '*.rs' -o -name 'Cargo.toml' \) -exec touch {} +

# ── 编译 ────────────────────────────────────────────────────────────────────
echo "[ustan] cargo build --release"
$SUDO chroot "$CHROOT" /bin/sh -c '
  set -e
  cd /root/ustan
  export CARGO_HOME=/root/.cargo RUSTUP_HOME=/root/.rustup
  export PATH=/root/.cargo/bin:$PATH
  export CARGO_TARGET_DIR=/root/ustan-target
  cargo build --release --locked
' || { echo "错误：ustan 编译失败" >&2; exit 1; }

for b in ustan ustan-gui; do
  # chroot 的 /root 是 0700，普通用户看不见；检查也得走 root。
  $SUDO test -x "$IN_TGT/release/$b" || { echo "错误：没有产出 $b" >&2; exit 1; }
  $SUDO install -D -m 0755 "$IN_TGT/release/$b" "$OUT/release/$b"
  # 产物交回调用者：mk-iso 是普通用户跑的，后面要 touch / cmp 这些文件。
  if [ -n "$SUDO" ]; then
    $SUDO chown "$(id -u):$(id -g)" "$OUT/release/$b"
  fi
done

echo "[ustan] 产物："
md5sum "$OUT/release/ustan" "$OUT/release/ustan-gui"
