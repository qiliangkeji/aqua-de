#!/bin/sh
# 把 NTP 客户端 chrony 装进 live rootfs。
#
# Live 镜像没有 systemd 当 PID1，`timedatectl set-ntp true` 不起作用，
# 所以 /init 直接拉起 chronyd；设置页的「立即同步」在无 systemd 时
# 走 `pkexec chronyc makestep`。这个脚本只负责让二进制和配置进镜像。
#
# 用法：sh tools/rootfs-time.sh [/build/live-niri/root]
set -eu

R=${1:-/build/live-niri/root}

[ -d "$R" ] || { echo "错误：rootfs 不存在：$R" >&2; exit 1; }

if [ ! -x "$R/usr/sbin/chronyd" ] || [ ! -x "$R/usr/bin/chronyc" ]; then
  echo "安装 chrony（NTP 客户端）"
  sudo chroot "$R" /bin/sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends chrony
  '
else
  echo "chrony 已在 rootfs，跳过 apt"
fi

for bin in /usr/sbin/chronyd /usr/bin/chronyc; do
  if [ ! -x "$R$bin" ]; then
    echo "错误：rootfs 里没有 $bin" >&2
    exit 1
  fi
done

# 保留发行版默认配置；只在缺 pool 时补一行，避免以后包升级把配置顶掉。
sudo mkdir -p "$R/etc/chrony" "$R/var/lib/chrony" "$R/run/chrony"
if [ ! -f "$R/etc/chrony/chrony.conf" ]; then
  sudo tee "$R/etc/chrony/chrony.conf" >/dev/null <<'EOF'
pool pool.ntp.org iburst
driftfile /var/lib/chrony/chrony.drift
makestep 1.0 3
rtcsync
EOF
elif ! grep -q '^[[:space:]]*pool[[:space:]]' "$R/etc/chrony/chrony.conf"; then
  echo 'pool pool.ntp.org iburst' | sudo tee -a "$R/etc/chrony/chrony.conf" >/dev/null
fi

# chronyd 会降权到 _chrony；/run 是 tmpfs，启动后目录会没，所以 /init 还会再建一次。
sudo chown _chrony:_chrony "$R/var/lib/chrony" "$R/run/chrony" 2>/dev/null || true

echo "chrony ok：chronyd / chronyc 已在 rootfs（启动见 tools/_init_niri_live）"
