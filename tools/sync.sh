#!/bin/sh
# 把源码同步到构建机（aqua-builder）。
# 以前每轮都是手敲 `tar -czf .syncN.tgz crates shell` + scp + `tar -xzf`：
# 包名越攒越多、仓库根全是临时包，还漏过 `niri-config`——而 `mk-iso.sh` 是
# 构建时从源码树往 rootfs 拷 `config.kdl` 的，漏同步就是「源码改了 binds、
# 镜像里还是旧的」这种假闭环。这里固定同步范围、固定落地路径，每次都覆盖。
# 同步完不会自动编译：编译入口是构建机上的
#   cargo build --release -p aqua-shell     （环境变量见 `tools/build_test.sh`）
#   bash /build/mk-iso.sh <版本号>
set -eu

HOST=${AQUA_BUILDER:?请设置 AQUA_BUILDER，例如 user@build-host}
DEST=${AQUA_SRC:-/build/mine-src/aqua-de}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TGZ=/tmp/aqua-sync.$$.tgz

cd "$ROOT"
# 只带源码和构建输入：`target` 有几十 G，`iso` 是产物，临时包本身也不要打进去。
# `tools/` 只带打包链路真正要用的几个：`/init` 与守护脚本是 `mk-iso.sh` 的输入，
# 漏同步就是「源码改了、镜像还是旧的」。
tar -czf "$TGZ" \
  --exclude='target' --exclude='*.tgz' --exclude='*.bmp' \
  --exclude='compositor/niri/target' \
  Cargo.toml Cargo.lock \
  crates shell niri-config assets/boot assets/brand assets/icons components/ustan \
  compositor/niri/src compositor/niri/niri-config/src compositor/niri/niri-ipc/src \
  packaging \
  tools/aqua-shell-guard tools/_init_niri_live tools/_init_mount_root tools/mk-iso.sh \
  tools/mk-initramfs.sh tools/sync.sh tools/ustan-build.sh \
  tools/build_test.sh tools/rootfs-portal.sh tools/rootfs-input.sh tools/portal \
  tools/session-aqua.conf tools/aqua-useradd tools/aqua-verify-input tools/aqua-session \
  tools/pam.d tools/aqua-cast-probe.c tools/rootfs-boot.sh tools/gen-boot-logo \
  tools/rootfs-base.sh tools/packages.txt tools/aqua-doctor tools/install-elyoffice.sh \
  tools/write-build-manifest.sh tools/make-update-bundle.sh tools/verify-packages.sh \
  tools/aqua-supervisor tools/aqua-services-portal.conf tools/aqua-services-session.conf \
  tools/aqua-services-system.conf tools/rootfs-cups.sh \
  tools/rootfs-ime.sh tools/rootfs-time.sh tools/rootfs-tools.sh tools/rootfs-xwayland.sh

BYTES=$(wc -c < "$TGZ")
echo "打包 $BYTES 字节 → $HOST:$DEST"
# 注意：构建机的墙上时间比本地快 8 小时（`date -u` 打出的是本地的钟点），
# tar 里存的是真实 epoch，落地后源码的 mtime 会比「上一次构建出来的二进制」
# 还旧 ——cargo 按 mtime 判新，于是**静默跳过编译**，mk-iso 就把旧二进制打进
# 新版本（此前踩过：aqua-portal 显示 Compiling，md5 一点没变）。
# 所以落地后统一把 crates/shell 的源码 touch 成「构建机的现在」。
scp -q "$TGZ" "$HOST:/tmp/aqua-sync.tgz"
rm -f "$TGZ"
ssh "$HOST" "set -eu; cd '$DEST'; tar -xzf /tmp/aqua-sync.tgz; rm -f /tmp/aqua-sync.tgz; \
  find crates shell -type f \( -name '*.rs' -o -name 'Cargo.toml' \) -exec touch {} + ; \
  if [ -d '$DEST/compositor/niri/src' ] && [ -d /build/niri/src/src ]; then \
    sudo -n cp -a '$DEST/compositor/niri/src/.' /build/niri/src/src/; \
    if [ -d '$DEST/compositor/niri/niri-config/src' ]; then sudo -n cp -a '$DEST/compositor/niri/niri-config/src/.' /build/niri/src/niri-config/src/; fi; \
    if [ -d '$DEST/compositor/niri/niri-ipc/src' ]; then sudo -n cp -a '$DEST/compositor/niri/niri-ipc/src/.' /build/niri/src/niri-ipc/src/; fi; \
    echo 'niri 源码已落到 /build/niri/src（要重跑 /build/niri/build.sh 才会出新二进制）'; \
  fi; \
  sudo -n cp -f '$DEST/tools/mk-iso.sh' /build/mk-iso.sh && echo '打包入口已更新：/build/mk-iso.sh'; \
  echo '落地校验：'; \
  md5sum shell/aqua-shell/src/app.rs crates/aqua-layer/src/wayland.rs niri-config/config.kdl \
    compositor/niri/src/layout/monitor.rs 2>/dev/null || true"

# iced 现在由 Cargo 从 qiliangkeji/iced-master 的 aqua-de 分支 fetch，
# 不再需要把本地 iced-master 的补丁 scp 到构建机。


