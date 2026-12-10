#!/bin/bash
# ─────────────────────────────────────────────────────────────────────────────
# 生成 Aqua DE 的小 initramfs（~20 MB），配合 ISO 上的 rootfs.squashfs 使用。
#
#   用法：sh tools/mk-initramfs.sh /build/iso-work/initrd.img
#
# 里面只有三样：
#   1. 静态 busybox + 全套 applet 软链（构建机 /usr/bin/busybox 是静态的）；
#   2. /loadmods 列出的内核模块（依赖闭包，xz 解压成 .ko）；
#   3. /init ——tools/_init_mount_root，负责挂 squashfs + overlay + pivot_root。
#
# 为什么用 insmod 列表而不是 modprobe + modules.dep：
#   这一段只需要"把这十几个模块按顺序装上"，不需要 alias/blacklist 那套；
#   构建时用宿主的 kmod 算好顺序烧成一行一个路径，init 里就是 for 循环，
#   少一个运行期依赖（也就不用把 depmod 的产物塞进 initramfs）。
#
# 环境变量：ROOTFS（root 树）、WORK（工作目录）、SRC（源码树）、KVER（内核版本）
# ─────────────────────────────────────────────────────────────────────────────
set -eu

OUT=${1:?用法: mk-initramfs.sh <输出 initrd 路径>}
ROOTFS=${ROOTFS:-/build/live-niri/root}
WORK=${WORK:-/build/iso-work}
SRC=${SRC:-/build/mine-src/aqua-de}
KVER=${KVER:-$(basename "$(find "$ROOTFS/lib/modules" -maxdepth 1 -mindepth 1 -type d | head -n 1)")}
D="$WORK/initramfs"

# 预挂根需要的驱动。少一个的表现：
#   sr_mod/ahci/ata_piix 缺 → 光驱看不见；usb-storage/xhci 缺 → U 盘启动失败；
#   nvme/vmd 缺 → 装到 NVMe（或 Intel VMD 后面的盘）开机找不到根；
#   virtio_scsi/vmw_pvscsi/mpt* 缺 → QEMU/VMware/LSI 控制器上的系统盘看不见；
#   mmc_block/sdhci 缺 → eMMC/SD 卡启动失败；
#   isofs 缺 → 挂不上 ISO；loop/squashfs/overlay 缺 → 挂不上 Live 根；
#   ext4/jbd2 缺 → 装到磁盘的系统找不到根分区，开机停在品牌图。
MODS="loop squashfs overlay isofs sr_mod sd_mod scsi_mod
      ext4 jbd2 mbcache crc16
      ahci ata_piix libata
      nvme nvme-core vmd
      virtio_blk virtio_scsi virtio_pci virtio_pci_legacy_dev virtio_pci_modern_dev virtio virtio_ring
      vmw_pvscsi mptspi mpt3sas megaraid_sas
      mmc_block mmc_core sdhci sdhci-pci sdhci-acpi
      usb-storage uas usb-common xhci-pci xhci-hcd ehci-pci ehci-hcd ohci-pci ohci-hcd uhci-hcd"

echo "[initrd] 内核 $KVER"
test -x /usr/bin/busybox || { echo "错误：构建机没有 /usr/bin/busybox" >&2; exit 1; }
file /usr/bin/busybox | grep -q 'statically linked' \
  || { echo "错误：/usr/bin/busybox 不是静态链接，initramfs 里跑不起来" >&2; exit 1; }

sudo rm -rf "$D"
mkdir -p "$D"/bin "$D"/sbin "$D"/etc "$D"/proc "$D"/sys "$D"/dev "$D"/run "$D"/newroot "$D"/tmp
mkdir -p "$D/lib/modules/$KVER"

# ── 1. busybox ───────────────────────────────────────────────────────────────
install -m 0755 /usr/bin/busybox "$D/bin/busybox"
for a in $(busybox --list); do
  [ "$a" = busybox ] && continue
  ln -sf busybox "$D/bin/$a"
done
ln -sf /proc/mounts "$D/etc/mtab"

# 内核在 initramfs 里至少要能找到 /dev/console，否则 "unable to open an
# initial console"；devtmpfs 挂上来之后这两个节点会被真设备取代。
sudo mknod -m 600 "$D/dev/console" c 5 1
sudo mknod -m 666 "$D/dev/null" c 1 3

# ── 2. 模块依赖闭包 ──────────────────────────────────────────────────────────
# 宿主 kmod 支持 -S/-d：直接查 rootfs 那份 modules.dep，不用把整棵
# /lib/modules 搬进来。输出顺序就是加载顺序（依赖在前），去重保序。
echo "[initrd] 计算模块依赖"
: > "$D/loadmods"
for m in $MODS; do
  modprobe -S "$KVER" -d "$ROOTFS" --show-depends "$m" 2>/dev/null \
    | awk '/^insmod /{print $2}' || true
done | awk '!seen[$0]++' > /tmp/.aqua-mods.$$

while read -r ko; do
  [ -n "$ko" ] || continue
  [ -f "$ko" ] || continue
  rel=${ko#"$ROOTFS"/}
  rel=${rel%.xz}
  mkdir -p "$D/$(dirname "$rel")"
  case "$ko" in
    *.xz) xz -dc "$ko" > "$D/$rel" ;;
    *.zst) zstd -dcq "$ko" > "$D/$rel" ;;
    *) cp "$ko" "$D/$rel" ;;
  esac
  echo "$rel" >> "$D/loadmods"
done < /tmp/.aqua-mods.$$
rm -f /tmp/.aqua-mods.$$
MODN=$(wc -l < "$D/loadmods")
[ "$MODN" -ge 10 ] || { echo "错误：只解析出 $MODN 个模块，modprobe --show-depends 没工作" >&2; exit 1; }
echo "[initrd] 模块 $MODN 个"

# ── 3. /init ─────────────────────────────────────────────────────────────────
install -m 0755 "$SRC/tools/_init_mount_root" "$D/init"

# ── 4. 打包 ──────────────────────────────────────────────────────────────────
(cd "$D" && sudo find . -print0 \
   | sudo cpio --null -o -H newc --owner=0:0 2>/dev/null \
   | zstd -19 -T0 -q) > "$OUT"
ls -l "$OUT"
echo "INITRD_DONE $OUT"
