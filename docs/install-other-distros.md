# 在 Debian 以外的发行版安装 Aqua DE

本文面向两类人：想把 Aqua DE 装到 Arch、Fedora、openSUSE 等发行版的用户，以及要把 Aqua DE 打成这些发行版软件包的维护者。

## 0. 先弄清边界

`packaging/install.sh` 是**会话安装器**，不是发行版安装器。它装：

- `aqua-shell`、`aqua-indexd`、`aqua-portal`、`aqua-mountd`
- 打过 `compositor/aqua-decor.patch` 的 niri（装成 `aqua-niri`）
- `aqua-session`、`aqua-shell-guard`、`aqua-useradd`、`aqua-niri-session`
- `niri-config/config.kdl`（安装时按前缀替换 `/usr/local`）
- systemd user/system 单元、xdg-desktop-portal 后端、PAM、polkit 规则
- `wayland-sessions/aqua.desktop`

它不装：内核、固件、initramfs、plymouth、`/init`、OOBE、ustan、ElyOffice、启动主题。这些属于 Live 镜像，仍由 `tools/mk-iso.sh` 负责。

目标环境是 **glibc + Wayland + systemd**，没有 X11 会话。Alpine（musl）、NixOS 不要直接用这个安装器，见 §5。

> 不要拿 Debian 构建机上的二进制直接拷到别的发行版。glibc 符号版本、libdisplay-info/libinput/pipewire 的 ABI 都可能不匹配；在目标发行版上重编是正路。

## 1. 快速开始

最短路径：

```bash
# 1) Rust 1.88+（niri 26.4 的要求）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"

# 2) 系统依赖（按 /etc/os-release 自动选 apt/dnf/pacman/zypper）
cd /path/to/aqua-de
sudo bash packaging/install-deps.sh --all --yes

# 3) 编外壳、服务、补丁 niri
cargo build --release -p aqua-shell -p aqua-indexd -p aqua-portal -p aqua-mountd
( cd compositor/niri && cargo build --release )

# 4) 装会话
sudo bash packaging/install.sh \
  --prefix=/usr/local \
  --bindir "$PWD/target/release" \
  --niri "$PWD/compositor/niri/target/release/niri" \
  --version 0.1.0
```

注销，在显示管理器里选 “Aqua”。没有显示管理器时，在 TTY 里执行 `aqua-niri-session`。

### 1.1 依赖脚本

`packaging/install-deps.sh` 按 `/etc/os-release` 识别发行版，支持：

| 发行版 | 包管理器 | 识别方式 |
| --- | --- | --- |
| Debian / Ubuntu / Mint / Pop!_OS | apt | `ID` 或 `ID_LIKE` 含 debian/ubuntu |
| Fedora / RHEL / CentOS / Rocky / Alma | dnf | `ID` 或 `ID_LIKE` 含 fedora/rhel/centos |
| Arch / Manjaro / EndeavourOS / CachyOS | pacman | `ID` 或 `ID_LIKE` 含 arch |
| openSUSE / SLES | zypper | `ID` 或 `ID_LIKE` 含 opensuse/suse |

常用命令：

```bash
# 只看看要装什么
bash packaging/install-deps.sh --all --dry-run

# 只装运行依赖（已经自己编好二进制）
sudo bash packaging/install-deps.sh --runtime --yes

# 只装构建依赖
sudo bash packaging/install-deps.sh --build --yes
```

脚本只装系统包，不装 Rust；Rust 请用 rustup。`cliphist`、`wf-recorder`、`xwayland-satellite` 放在“可选包”里，仓库没有时只警告，不中断。

### 1.2 编译

```bash
cd /path/to/aqua-de

# 外壳与四个服务
cargo build --release -p aqua-shell -p aqua-indexd -p aqua-portal -p aqua-mountd

# 补丁版 niri（compositor/niri 已经是打好补丁的 26.4.0 树）
( cd compositor/niri && cargo build --release )
```

iced 走 `qiliangkeji/iced-master` 的 `aqua-de` 分支；`compositor/niri` 的 smithay 也是 git 依赖。第一次构建要能访问 GitHub。

如果你用上游 niri 源码，而不是仓库里的 `compositor/niri`：

```bash
git clone https://github.com/niri-wm/niri.git
cd niri
git checkout 26.4.0   # 以实际 tag 为准，可能是 v26.4.0
git apply /path/to/aqua-de/compositor/aqua-decor.patch
cargo build --release
```

### 1.3 安装

```bash
cd /path/to/aqua-de
sudo bash packaging/install.sh \
  --prefix=/usr/local \
  --bindir "$PWD/target/release" \
  --niri "$PWD/compositor/niri/target/release/niri" \
  --version 0.1.0
```

- 手工安装建议 `/usr/local`，不碰发行版包；发行版打包用 `/usr`。
- `--version` 会写 `/etc/aqua-build`，影响设置页“关于本机”和更新检查。
- 卸载：`sudo bash packaging/install.sh uninstall --prefix=/usr/local`。

### 1.4 登录

- 注销，在 GDM/SDDM/greetd 里选 “Aqua”。
- 没有显示管理器：在 TTY 里执行 `aqua-niri-session`。
- 首次登录会把 `$PREFIX/share/aqua/niri/config.kdl` 复制到 `~/.config/aqua/niri.kdl`。之后改配置改这份；升级后行为不对，先删掉它让脚本重新复制系统配置。

## 2. 手动安装

不想用依赖脚本时，按下面的包名手动装。

### 2.1 构建依赖

Arch：

```bash
sudo pacman -S --needed base-devel rust pkgconf clang wayland wayland-protocols \
  libinput libseat mesa libxkbcommon libdisplay-info pipewire libdrm pango cairo \
  systemd-libs pam
```

Fedora：

```bash
sudo dnf install gcc gcc-c++ clang pkgconf-pkg-config wayland-devel wayland-protocols-devel \
  libinput-devel libseat-devel mesa-libgbm-devel mesa-libEGL-devel libxkbcommon-devel \
  libdisplay-info-devel pipewire-devel libdrm-devel pango-devel cairo-gobject-devel \
  systemd-devel pam-devel libudev-devel dbus-devel
```

openSUSE：

```bash
sudo zypper install gcc gcc-c++ clang pkg-config wayland-devel wayland-protocols-devel \
  libinput-devel libseat-devel Mesa-libgbm-devel Mesa-libEGL-devel libxkbcommon-devel \
  libdisplay-info-devel pipewire-devel libdrm-devel pango-devel cairo-devel \
  systemd-devel pam-devel
```

Debian/Ubuntu：

```bash
sudo apt-get install build-essential pkg-config clang libudev-dev libgbm-dev \
  libxkbcommon-dev libegl1-mesa-dev libwayland-dev libinput-dev libdbus-1-dev \
  libsystemd-dev libseat-dev libpipewire-0.3-dev libpango1.0-dev libcairo2-dev \
  libdisplay-info-dev libpam0g-dev libdrm-dev wayland-protocols
```

版本下限（来自 `compositor/niri/Cargo.toml` 和 niri 的 crate features）：

| 依赖 | 要求 |
| --- | --- |
| Rust | 1.88+ |
| libdisplay-info | 0.3 系列 |
| libinput | 1.21+ |
| pipewire | 0.3.33+ |
| Pango | 1.44+ |

老 LTS 先查：

```bash
pkg-config --modversion libdisplay-info libinput libpipewire-0.3 pango
```

### 2.2 运行依赖

Arch：

```bash
sudo pacman -S --needed foot grim slurp wl-clipboard brightnessctl playerctl \
  networkmanager bluez bluez-utils upower power-profiles-daemon \
  pipewire pipewire-pulse wireplumber fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-qt \
  xdg-desktop-portal xdg-desktop-portal-gtk noto-fonts-cjk noto-fonts-emoji \
  poppler gvfs gvfs-smb xdg-utils xdg-user-dirs cups cups-filters sane avahi chrony \
  gsettings-desktop-schemas glib2 gtk4 libadwaita shared-mime-info desktop-file-utils \
  hicolor-icon-theme adwaita-icon-theme polkit dbus fontconfig mesa
```

Fedora：

```bash
sudo dnf install foot grim slurp wl-clipboard brightnessctl playerctl NetworkManager \
  bluez bluez-tools upower power-profiles-daemon pipewire pipewire-pulseaudio wireplumber \
  fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-qt \
  xdg-desktop-portal xdg-desktop-portal-gtk \
  google-noto-sans-cjk-fonts google-noto-color-emoji-fonts poppler-utils gvfs gvfs-smb \
  xdg-utils xdg-user-dirs cups cups-filters sane-backends avahi chrony \
  gsettings-desktop-schemas glib2 gtk4 libadwaita shared-mime-info desktop-file-utils \
  hicolor-icon-theme adwaita-icon-theme polkit dbus fontconfig mesa-dri-drivers
```

Debian/Ubuntu 的完整清单见 `tools/packages.txt`。除了桌面主体，建议确认 `polkitd`、`pkexec`、`dbus`、`fontconfig`、`libgl1-mesa-dri` 和 `fcitx5-frontend-gtk3`/`fcitx5-frontend-qt5` 也在。`cliphist`、`wf-recorder`、`xwayland-satellite` 不是所有仓库都有：

- 录屏：`wf-recorder`、`wl-screenrec`、`gpu-screen-recorder` 有一个即可。
- 剪贴板历史：`cliphist`。
- X11：`xwayland-satellite`，见 §2.3。

启用后端服务：

```bash
sudo systemctl enable --now NetworkManager bluetooth cups avahi-daemon chrony power-profiles-daemon
```

### 2.3 xwayland-satellite

`install.sh` 不装它，但 `niri-config/config.kdl` 里写的是 `$PREFIX/bin/xwayland-satellite`。发行版通常把它装在 `/usr/bin`：

```bash
command -v xwayland-satellite
sudo ln -sf "$(command -v xwayland-satellite)" /usr/local/bin/xwayland-satellite
```

没有它，Steam、旧 Qt、Java 等 X11 应用会报 `error spawning xwayland-satellite`。也可以按 `tools/rootfs-xwayland.sh` 里的下载逻辑手工装一份到 `/usr/local/bin`。

### 2.4 验证

```bash
systemctl --user status aqua-niri.service aqua-indexd.service
systemctl status aqua-mountd.service
journalctl --user -u aqua-niri -b -o cat
busctl --user introspect org.freedesktop.impl.portal.desktop.aqua /org/freedesktop/portal/desktop
tail -n 50 ~/.local/state/aqua/shell.log
```

Portal 配置的坑：`install.sh` 会写 `/etc/xdg/xdg-desktop-portal/niri-portals.conf`，这是**全局 niri 配置**。目标机已有同名文件时，默认保留原文件、只写 `.new`，Aqua 的 FileChooser/Screenshot 就不会被选中。用 `--force-config` 覆盖，或手动合并 `[preferred]` 里的 `aqua` 项。

## 3. 打成可分发包

### 3.1 通用 tarball

在目标发行版/架构上编好后：

```bash
packaging/make-bundle.sh --version 0.1.0 \
  --bindir target/release \
  --niri compositor/niri/target/release/niri \
  --out dist
```

目标机：

```bash
tar -xzf aqua-de-0.1.0.tar.gz
cd aqua-de-0.1.0
sudo ./install.sh --prefix=/usr/local
```

包里的 `install.sh` 在安装时才把前缀写进配置，所以同一个包能装 `/usr` 或 `/usr/local`。

### 3.2 原生包（PKGBUILD / RPM spec / deb）

用 `DESTDIR` 暂存：

```bash
DESTDIR="$pkgdir" bash packaging/install.sh --prefix=/usr --version=0.1.0 \
  --niri /path/to/niri
```

要点：

- 依赖按 `tools/packages.txt` 映射；Arch 的 `depends`、Fedora 的 `Requires`、deb 的 `Depends` 一一对应。
- `post_install` 执行 `systemctl daemon-reload`；`aqua-mountd.service` 是系统级，按发行版策略 `systemctl enable`。
- 文件清单直接用 `$PREFIX/share/aqua/installed.manifest`；卸载 `install.sh uninstall` 也按它。
- 拆 `aqua-de` / `aqua-niri` 两个包时，按 manifest 自己分文件，并用 `=版本` 锁死（合成器和外壳必须同版本）。

### 3.3 离线构建

根仓库和 `compositor/niri` 都有 git 依赖（iced、smithay）。发行版构建沙箱通常没网：

```bash
cargo vendor vendor
```

把 `vendor/` 和 `.cargo/config.toml` 打进源码包；`compositor/niri` 单独再做一份。根仓库已有 `vendor/js-sys`、`vendor/web-sys` 补丁，别直接覆盖。

## 4. 代码级适配清单

按优先级：

1. **任意前缀**：`aqua-indexd`、`aqua-portal`、`aqua-useradd`、`aqua-logind` 的 fallback 是 `/usr/local/bin`，但都先找“同目录”。`/usr`、`/usr/local` 可用，`/opt` 会断。要支持任意前缀，改成从 `/proc/self/exe` 推导。
2. **`tools/aqua-doctor`**：固定查 `/usr/local/bin/*`，装 `/usr` 会全 FAIL；改成 `command -v` 或读 `AQUA_PREFIX`。它本来也不在 `install.sh` 的安装清单里。
3. **Portal 命名**：`tools/portal/aqua.portal` 的 `UseIn=niri` 与 `packaging/integration/aqua.desktop.in` 的 `DesktopNames=niri` 会让 Aqua portal 接管所有 niri 会话。要共存，改 `UseIn`/`DesktopNames` 为 `aqua`，并处理 niri `--session` 覆盖 `XDG_CURRENT_DESKTOP` 的行为。
4. **更新链路**：`aqua-shell` 自更新假设 `/usr/local` 可写、Debian tar 布局。发行版包安装要让 `/etc/aqua/update.conf` 的 `manifest_url` 为空（默认就是空）；从 Live 迁移的机器要检查这个文件。
5. **非 systemd**：`aqua-niri-session` 会退化为直接 `exec aqua-niri --session`；`aqua-indexd`、`aqua-mountd` 没有守护，portal 只有 D-Bus 激活。要写 OpenRC/runit 单元。`aqua-mountd` 按 uid 1000 找用户，多用户/非 1000 要加 `--uid/--gid` 或改服务。
6. **musl / NixOS / immutable**：Alpine 是 musl，Aqua 和 niri 的系统库都是 glibc ABI，必须全部重编，且没有 systemd；NixOS 没有 FHS，别跑 `install.sh`，写 module + derivation；Silverblue 用 `/usr/local` 前缀。
7. **SELinux（Fedora）**：`ausearch -m avc -ts recent` 看拒绝；`/usr/local` 的二进制一般是 `bin_t`，`aqua-mountd` 挂载和 portal 截图可能触发策略，按需 `restorecon` 或加本地策略。
8. **双自动挂载**：发行版已有 udisks2 自动挂载时，`aqua-mountd` 可能和它抢盘；二选一，或停 `aqua-mountd.service`。
9. **Windows 换行**：仓库没有 `.gitattributes`；shell 脚本必须是 LF。用 `git archive`/tar 打包，别用记事本改脚本。

## 5. 不支持 / 需要额外工作的发行版

- **Alpine / musl**：所有二进制和 niri 的系统库都是 glibc ABI，需要全部重编；没有 systemd，服务要自己写。
- **NixOS**：没有 FHS，`install.sh` 的 `/usr`、`/etc` 假设不成立；要写 NixOS module + derivation，参考 niri-flake 的做法。
- **Fedora Silverblue / ostree**：`/usr` 只读；用 `/usr/local` 前缀可以，但别改 `/usr`。首次安装后可能要 `restorecon`。
- **Void / Gentoo（OpenRC）**：可以编，但要把 systemd 单元换成对应 init 的服务；`aqua-niri-session` 的 systemd 分支不会走。

## 6. 相关文件

- `packaging/install.sh`：会话安装器
- `packaging/make-bundle.sh`：通用 tarball
- `packaging/install-deps.sh`：按发行版装依赖
- `tools/packages.txt`：Debian 包清单
- `tools/rootfs-xwayland.sh`：xwayland-satellite 的安装逻辑
- `compositor/niri`：补丁版 niri 树
- `compositor/aqua-decor.patch`：装饰补丁
- `tools/aqua-doctor`：体检脚本（Live 路径假设）
