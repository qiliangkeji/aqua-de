# FreeBSD 移植说明

> 状态：**G0–G8 完成，轨道 B（无 GPU 闭合）**（2026-12-14）。本文写的是"已经在
> FreeBSD 上验过的"和"首版明确不提供的"，不是愿景清单。
> 验收记录：`/root/evidence/accept.txt`（15 PASS / 0 FAIL / 3 ENV-BLOCKED），
> 汇总见仓库根 `REPORT.md`。
>
> 目标平台：FreeBSD 15.1-RELEASE / amd64，Wayland 会话，`seatd` + `dbus`，单用户桌面。
> OpenBSD / NetBSD 不在范围内（没有完整的 KMS/DRM，niri 起不来）。

## 1. 为什么要单独一层 `aqua-platform`

Linux 上能跑的代码里散着一批"只有 Linux 有"的假设：`/proc/self/exe`、`/proc/mounts`、
`/sys/class/backlight`、`inotify`、`/run` 目录、`nmcli` / `pactl` / `bluetoothctl`。
FreeBSD 一个都没有，但**大部分不是"缺功能"，而是"缺一个实现"**。

所以约定一条硬规则（对应方案 R4）：

> 业务代码不得新增 `/proc`、`/sys`、`sysctl` 外部命令、`Command::new` 系统工具；
> 必须经 `aqua-platform`。

`crates/aqua-platform` 是这条规则的落点。当前已落地：

| 模块 | 内容 | 状态 |
| --- | --- | --- |
| `paths` | `exe()`（FreeBSD 走 `sysctl kern.proc.pathname`）、`run_dir()`（`/var/run/aqua`）、`media_root()`（`/var/run/media`） | 已实现，带单测 |
| `caps` | 能力探测：网络 / Wi-Fi / 蓝牙 / 剪贴板历史 / 录屏 / 音量 / XWayland | 已实现，带单测 |
| `sysinfo` | 内存、挂载点、合盖、亮度、触控板 | P3 |
| `power` | 挂起 / 关机 / 重启 / 抑制器 | P3 |
| `net` / `bt` / `clip` / `fs_watch` | 网络、蓝牙、剪贴板、目录监听 | P3/P4 |

## 2. 路径对照（最容易踩的坑）

| 用途 | Linux | FreeBSD | 备注 |
| --- | --- | --- | --- |
| 自身可执行文件 | `/proc/self/exe` | `sysctl -n kern.proc.pathname` | FreeBSD 默认**不挂 procfs**，读 `/proc/self/exe` 必失败 |
| 运行目录 | `/run/aqua` | `/var/run/aqua` | `/run` 在 FreeBSD 上通常是指向 `/var/run` 的符号链接，但别赌 |
| 介质挂载根 | `/run/media` | `/var/run/media` | 与运行目录同父 |
| 挂载点枚举 | `/proc/mounts` | `getmntinfo(3)` | 不要解析 `mount -p` 的输出当唯一来源 |
| 进程内存 | `/proc/self/status` 的 `VmRSS` | `getrusage(RUSAGE_SELF).ru_maxrss` | **FreeBSD 的单位是 KB**，Linux 是 KB 也一致，但仍要按平台取证 |
| 亮度 | `/sys/class/backlight` | `backlight(8)` / `/dev/backlight/*` | 没有 ACPI 背光的机器要允许为空 |
| 合盖 | `/proc/acpi/button/lid/*/state` | devd 的 `acpi_lid` 事件 + `hw.acpi.lid_switch_state` | |
| 磁盘设备名 | `/dev/sda`、`/dev/nvme0n1` | `/dev/ada0`（ATA）、`/dev/da0`（SCSI/USB） | **VMware 的 lsilogic 盘是 `da0`，不是 `ada0`** |
| 分区工具 | `parted` / `sgdisk` | `gpart` | `gpart add -t freebsd-ufs`，bootcode 用 `gpart bootcode -b /boot/pmbr -p /boot/gptboot -i 1` |

## 3. 从零装一台能编译的机器

### 3.1 硬件/虚拟机前提

- 内存 ≥ 4 GB（iced + vello 编译实测需要 4–8 GB；4 GB 时请把 `CARGO_BUILD_JOBS` 压到 2）
- 磁盘 ≥ 40 GB（base ≈ 0.9 GB，Rust 工具链 + registry ≈ 4 GB，`target/` ≈ 10–15 GB）
- **显卡**：需要 KMS。物理机 `i915kms` / `amdgpu`；虚拟机只有 QEMU/UTM/libvirt 的
  virtio-gpu（FreeBSD 15.1 已移植）可用。**VMware 虚拟显卡没有 `vmwgfx`，`/dev/dri`
  不会出现，Wayland 起不来**——这不是能修的 port 问题。

### 3.2 系统与依赖

```sh
pkg bootstrap -y
pkg install -y rust git sqlite3 pkgconf cmake meson ninja \
  libxkbcommon libinput libudev-devd seatd dbus polkit \
  wayland wayland-protocols libdisplay-info mesa-dri mesa-libs \
  cairo pango harfbuzz pixman fontconfig freetype2 \
  pipewire wireplumber wl-clipboard xwayland foot
sysrc dbus_enable=YES seatd_enable=YES sshd_enable=YES
service dbus start
service seatd start
```

`rustc` 需要 ≥ 1.88（niri 26.4 的下限，edition 2024）。

用户必须加入 `video` 组，否则 `seatd` 拿不到 DRM 设备：

```sh
pw groupmod video -m aqua
```

### 3.3 编译

```sh
cd ~/aqua-de
CARGO_BUILD_JOBS=2 cargo check --workspace --exclude aqua-uinject
```

`aqua-uinject` 不移植：它靠 Linux 的 `uinput`，FreeBSD 没有对应设备节点，且只服务于测试。

### 3.4 会话启动（无 systemd）

```
greetd + tuigreet（或 tty 登录）
  └─ dbus-run-session -- /usr/local/bin/aqua-niri-session
        └─ exec aqua-niri --session
              └─ aqua-shell-guard --layer-shell → aqua-shell --layer-shell
```

`aqua-niri-session` 已有非 systemd 退化分支（直接 `exec aqua-niri --session`），
`aqua-session` 与 `aqua-shell-guard` 是 POSIX sh，这两处不需要改。

## 4. 首版降级清单（对外明示）

对应方案 R7：不可用的功能必须**隐藏或禁用**，不留"点了没反应"的入口。
`aqua-platform::caps` 是这份清单的唯一事实来源。

| 功能 | FreeBSD 首版 | 原因 | 代码里的处置 |
| --- | --- | --- | --- |
| 蓝牙面板 | 隐藏 | 无 BlueZ；base 只有 `hccontrol` / `bthid` | `caps.bluetooth = false` |
| Wi-Fi 扫描/连接 | 延后 | 无 NetworkManager，需自建 `wpa_supplicant` 后端 | `caps.wifi = false`，只显示有线 up/down |
| 剪贴板历史 | 只保留当前剪贴板 | 无 `cliphist` | `caps.clipboard_history = false` |
| 录屏 | 隐藏 | 无 `gpu-screen-recorder` | `caps.screen_record = false` |
| 指纹 | 无 | 无 libfprint 后端 | 面板不渲染 |
| OOBE / 软件安装器 / 系统更新 | 不提供 | 这些是 Debian 镜像专属，FreeBSD 用 `pkg` / `freebsd-update` | — |
| X11 应用 | 不承诺 | `xwayland-satellite` 未进 ports | `caps.xwayland` 探测为 false 时不显示入口 |

## 5. 故障排查

| 现象 | 大概率原因 | 查什么 |
| --- | --- | --- |
| `aqua-shell` 起来是单窗口预览壳，没有菜单栏/Dock | `layer_shell` 被 `cfg` 门控掉了，编进去的是 Windows 分支 | `shell/aqua-shell/src/layer_shell.rs` 顶部必须是 `#![cfg(unix)]` |
| niri 报 DRM 初始化失败 | 没有 KMS 驱动 / 没有 `/dev/dri` | `ls /dev/dri`、`kldstat \| grep -E 'i915|amdgpu|virtio_gpu'` |
| `seatd` 起不来、会话拿不到 seat | `seatd_enable` 没开，或用户不在 `video` 组 | `sysrc seatd_enable`、`id` |
| 装了包但 `aqua-niri` 找不到 | `LOCALBASE` 与 `PATH` 不一致 | FreeBSD 的 `LOCALBASE` 是 `/usr/local` |
| 编译被 OOM kill | 内存不够，`rustc` 并发太高 | 降 `CARGO_BUILD_JOBS`，`dmesg \| grep -i kill` |

## 6. 与 Linux 的行为差异（要写进 release notes 的）

1. **没有 logind**：`aqua-logind` 自己充当 `org.freedesktop.login1` 提供者，改用
   `acpiconf -s 3` 与 `reboot(2)`。
2. **没有 UPower**：电量读 `hw.acpi.battery.*`。
3. **没有 NetworkManager**：首版只有 `ifconfig` 级别的状态显示与开关。
4. **没有 udev**：用 `libudev-devd`（兼容 udev API）或 `devinfo(8)`。
5. **文件监听**：`inotify` → `kqueue`（`notify` crate 或自写 `FsWatcher`）。
## 7. G0–G8 验收结果（FreeBSD 15.1 / VMware，轨道 B）

轨道判定：VMware SVGA II（`0x15ad:0x0405`）在 FreeBSD 15.1 没有 KMS 驱动，
`kldstat` 无 vmwgfx，`/dev/dri` 不存在 → **GUI 上屏项一律 ENV-BLOCKED**，
离屏渲染与进程级验证照做。

| 门禁 | 结果 | 证据 |
| --- | --- | --- |
| G3 编译/单测 | `cargo check --workspace --exclude aqua-uinject` 0 error；串行 `cargo test` 23 个 `test result: ok`、0 FAILED（含 `double_click…` 在低负载下通过） | `evidence/G3/{check.log,test.log,platform-test.log}` |
| G4 GPU | ENV-BLOCKED：无 KMS，`/dev/dri` 不存在 | `evidence/G4/dri.txt` |
| G5 niri | 补丁已内联且比 `aqua-decor.patch` 新，正/反向 apply 均不成立（以树为准）；release 构建通过，`aqua-niri --version` = `niri 26.04 (1999a0d)`；`niri msg version` ENV-BLOCKED（无会话） | `evidence/G5/{apply.log,build.log,session.txt}` |
| G6 外壳 | 离屏出图 1512×860（445 色采样），menubar/dock 均非空；`--layer-shell` 报 `NoCompositor`（ENV-BLOCKED）；进程表含 indexd/mountd，日志无 panic | `evidence/G6/{shell.log,shot-*.bmp,procstat.txt}` |
| G7 服务 | indexd kqueue：建文件 4s 内可查、删后消失，`--status` 含 `sqlite`；mountd：ISO→`/var/run/media/aqua/md0` 自动挂载、拔盘自动卸载并收目录；logind：`acpiconf -s 3` 返回 `Operation not supported`（无 S3，ENV-BLOCKED）；电量 ENV-BLOCKED（虚拟机无 ACPI 电池）；有线 em0 up；蓝牙/录屏/剪贴板历史无 `command -v` 后端 → UI 不渲染 | `evidence/G7/*.txt` |
| G8 打包 | `make makesum` 成功；`make stage` 成功（9 个 bin + rc.d + portal + desktop，18 个文件）；`accept.sh` = 15 PASS / 0 FAIL / 3 ENV-BLOCKED | `evidence/G8/{makesum.log,stage.log}`、`evidence/accept.txt` |

### 7.1 本机踩过的环境坑（复现时按此处理）

1. **libdisplay-info 0.3 vs 0.4**：`libdisplay-info-sys 0.3.0` 要求 C 库 `<0.4`，而
   pkg 装的是 0.4（`libdisplay-info.so.4`）。做法：把 0.3.0 装到 `/usr/local/lib`
   （`.so.3`）+ `/opt/ldi-0.3/lib/pkgconfig`，构建时
   `AQUA_PKG_CONFIG_PATH=/opt/ldi-0.3/lib/pkgconfig:/usr/local/libdata/pkgconfig`。
   注意别用 `cp` 顺着已有符号链接覆盖系统 `.so.0.4.0`。
2. **Smithay git 依赖**：需要 `54cf9c10…` 这个 commit；离线机器从宿主
   `~/.cargo/git/db` 打包裸库塞进 guest，比走 GitHub 稳。
3. **ports 框架**：`/usr/ports` 用
   `git clone --depth 1 --filter=blob:none --sparse https://git.FreeBSD.org/ports.git`
   再 `git sparse-checkout set Mk Templates Keywords` 即可，不必拉全树。
4. **共享 target 省时间**：`make stage AQUA_SRC=/home/aqua/aqua-de
   AQUA_CARGO_TARGET_DIR=/home/aqua/aqua-de/target` 可复用已编译产物
   （niri 用 `target/niri` 符号链接指到 `compositor/niri/target`）。

### 7.2 降级清单（与第 4 节一致，逐条落到代码/证据）

- 蓝牙：`caps.bluetooth=false`，设置页与控制中心都不渲染该行；无 BlueZ（`command -v bluetoothctl` 为空）。
- 录屏：`caps.screen_record=false`，电池页不渲染录制卡片；无 `gpu-screen-recorder`/`wl-screenrec`。
- 剪贴板历史：`caps.clipboard_history=false`，编辑菜单不渲染「剪贴板历史…」，快捷键兜底直接返回；无 `cliphist`。
- Wi-Fi：只显示有线（em0）状态；`wpa_supplicant` 后端留待下一版。
- 挂起：本 VM 无 S3（`hw.acpi.supported_sleep_state` = `S1 S4 S5`），`acpiconf -s 3` 返回 ENOTSUP；实体机复测即可。
- 电量：虚拟机无电池，`sysctl hw.acpi.battery` 不存在；实体机走 `hw.acpi.battery.life/state`。
