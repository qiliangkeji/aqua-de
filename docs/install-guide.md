# Aqua DE 安装教程（Linux x86_64 便携包）

本文对应已经编译好的 Aqua DE 0.1.0 便携包，目标是把“解压 → 装依赖 → 装会话 → 登录”这条路径走通。

如果你要从源码编译，或者要打包成发行版原生包，先看本文第 8 节，再看 [`install-other-distros.md`](install-other-distros.md)。

## 0. 一键安装（推荐）

目标机已经在第 1.1 节的支持范围内时，直接执行：

```bash
curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" | sudo bash
```

脚本按顺序做这些事：

1. 检查 x86_64、glibc 2.35+、systemd，以及 libinput 是否带 `LIBINPUT_1.21` 符号。
2. 从 `ghfast.top` 镜像下载 `aqua-de-0.1.0-linux-x86_64.tar.gz`；镜像失败自动回退 GitHub 原始地址。
3. 用内置 SHA256 校验安装包，解压到临时目录。
4. 执行包内 `install-deps.sh --runtime --yes` 安装运行依赖。
5. 执行包内 `install.sh --prefix=/usr/local --version 0.1.0`，写入二进制、会话文件、systemd 单元和 portal 配置。

只验证下载、SHA256 和解压，不安装：

```bash
curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" | sudo bash -s -- --dry-run
```

常用参数：

```bash
# 装到其他前缀
curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" \
  | sudo bash -s -- --prefix /usr/local

# 依赖已经自己装好，跳过 install-deps.sh
curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" \
  | sudo bash -s -- --no-deps

# 不用镜像，直连 GitHub
curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" \
  | sudo bash -s -- --mirror ""
```

如果 raw 地址暂时不可用，克隆仓库后执行根目录的 `install.sh`：

```bash
git clone https://github.com/qiliangkeji/aqua-de.git
cd aqua-de
sudo bash install.sh
```

Ubuntu 22.04 原版 libinput 是 1.20，脚本会直接拒绝；先按附录 A.2 升到 1.21，或者改用 Ubuntu 24.04+/Debian 12+。脚本不会自动升级 libinput，也不会自动改 `aqua-mountd` 的 uid。NixOS、Alpine、FreeBSD 不在这个二进制包范围内，脚本也会拒绝，按 [`install-other-distros.md`](install-other-distros.md) 源码构建。

## 1. 支持范围

### 1.1 这套二进制包支持什么

| 项目 | 要求 |
| --- | --- |
| CPU 架构 | x86_64 |
| libc | glibc 2.35 或更新 |
| init / 会话 | systemd + systemd-logind |
| 图形栈 | Wayland；X11 会话不支持 |
| 合成器 | 包内自带打过 Aqua 装饰补丁的 niri 26.4.0，装成 `aqua-niri` |
| libinput | 1.21 或更新 |
| libdisplay-info | 包内自带 0.3.0，不要求目标机预装 |
| PipeWire | 0.3.33 或更新可登录；0.3.65 或更新才保证录屏/屏幕共享 |
| Pango | 1.44 或更新 |

已按这组边界验证或覆盖的发行版：

| 发行版 | 建议版本 | 说明 |
| --- | --- | --- |
| Debian | 12+ | libinput 1.22+，可直接用 |
| Ubuntu | 24.04+ | libinput 1.25+，可直接用 |
| Ubuntu | 22.04 | libinput 只有 1.20；需要先按附录 A 编 1.21，或者用源码构建。PipeWire 0.3.48 只够登录，录屏要升级到 0.3.65+ |
| Fedora | 39+ | libinput 1.24+ |
| Arch / Manjaro | 当前 rolling | libinput 1.28+ |
| openSUSE | Tumbleweed | Leap 15 的 libinput 太旧，不在二进制包范围内 |

不支持或不在本文范围：

- Alpine（musl + OpenRC）、NixOS（无 FHS）、FreeBSD：不要用这个包，见 `install-other-distros.md` 的评估。
- RHEL 9 / Rocky 9 / Alma 9：glibc 2.34、libinput 1.19，低于二进制包下限；要装只能在目标系统上重编，并自行解决依赖版本。
- openSUSE Leap 15：同上，libinput 版本不够。
- 32 位、ARM、RISC-V：这个包只有 x86_64。

### 1.2 包内有什么

解压后的目录结构：

```text
aqua-de-0.1.0/
├── bin/
│   ├── aqua-shell
│   ├── aqua-indexd
│   ├── aqua-portal
│   ├── aqua-mountd
│   ├── aqua-niri
│   ├── aqua-niri-session
│   ├── aqua-session
│   ├── aqua-shell-guard
│   └── aqua-useradd
├── integration/
│   ├── aqua.desktop.in
│   ├── aqua-niri.service.in
│   ├── aqua-indexd.service.in
│   ├── aqua-mountd.service.in
│   ├── aqua-portal.service.in
│   ├── aqua-shutdown.target
│   ├── 50-aqua.rules.in
│   ├── config.kdl
│   ├── aqua.portal
│   ├── niri-portals.conf
│   └── aqua.pam
├── lib/
│   └── libdisplay-info.so.3
├── install.sh
├── install-deps.sh
├── VERSION
└── LICENSE
```

`aqua-shell` 里已经用 `include_bytes!` 嵌入了壁纸、图标等资源，安装器不需要单独复制 `assets/`。

### 1.3 交付物

```text
aqua-de-0.1.0-linux-x86_64.tar.gz
aqua-de-0.1.0-linux-x86_64.tar.gz.sha256
```

校验：

```bash
sha256sum -c aqua-de-0.1.0-linux-x86_64.tar.gz.sha256
```

预期输出：

```text
aqua-de-0.1.0-linux-x86_64.tar.gz: OK
```

包大小 34,920,037 字节（约 33.3 MiB），SHA256 为：

```text
d81028465bc8beba1a6fe7f50dde1a2b213372961a92717bb7469534ca928216
```

国内镜像下载（GitHub Release 经 `ghfast.top` 加速）：

```bash
curl -fL --retry 3 -o aqua-de-0.1.0-linux-x86_64.tar.gz \
  "https://ghfast.top/https://github.com/qiliangkeji/aqua-de/releases/download/v0.1.0/aqua-de-0.1.0-linux-x86_64.tar.gz"
```

如果镜像不可用，把前缀去掉，改用 GitHub 原始地址：

```text
https://github.com/qiliangkeji/aqua-de/releases/download/v0.1.0/aqua-de-0.1.0-linux-x86_64.tar.gz
```

## 2. 安装前检查

先确认自己在目标机上，不要在构建机或容器里执行安装：

```bash
uname -m
# 期望：x86_64

ldd --version | head -n 1
# 期望：glibc 2.35 或更新

systemctl --user show-environment >/dev/null && echo "systemd user OK"
# 没有输出或报错，说明不是 systemd 会话，别继续

printf 'session=%s desktop=%s\n' "${XDG_SESSION_TYPE:-}" "${XDG_CURRENT_DESKTOP:-}"
```

再确认 libinput 版本。不同发行版的查询方式：

```bash
# Debian / Ubuntu
dpkg-query -W -f='${Version}\n' libinput10 2>/dev/null || true

# Fedora / openSUSE
rpm -q libinput 2>/dev/null || true

# Arch / Manjaro
pacman -Q libinput 2>/dev/null || true

# 如果系统装了 libinput 工具，最直观：
libinput --version 2>/dev/null || true
```

版本低于 1.21 时，先看附录 A 的 libinput 编译步骤；否则 `aqua-niri` 启动时会报 `LIBINPUT_1.21 not found`。

还需要一个普通桌面用户。`aqua-mountd` 默认找 uid 1000 的账户；如果你的主用户不是 uid 1000，装完后按第 6.3 节改它的启动参数。

## 3. 安装运行依赖

进入解压目录，先跑依赖脚本：

```bash
cd aqua-de-0.1.0
sudo bash install-deps.sh --runtime --yes
```

脚本按 `/etc/os-release` 自动选择：

- Debian / Ubuntu：`apt`
- Fedora / RHEL 系：`dnf`
- Arch / Manjaro：`pacman`
- openSUSE：`zypper`

它装的是桌面运行需要的东西：终端 `foot`、截图 `grim`/`slurp`、剪贴板 `wl-clipboard`、音频 `pipewire`/`wireplumber`、网络 `NetworkManager`、输入法 `fcitx5`、portal、字体、打印/扫描等。`cliphist`、`wf-recorder`、`xwayland-satellite` 属于可选包，仓库里没有时只警告，不会中断。

如果不想用脚本，或者脚本在某个发行版上找不到包，按下面的分组手动装。

### 3.1 Debian / Ubuntu

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  foot grim slurp wl-clipboard brightnessctl playerctl \
  network-manager bluez bluez-tools upower power-profiles-daemon \
  pipewire pipewire-pulse wireplumber \
  fcitx5 fcitx5-chinese-addons fcitx5-frontend-gtk3 fcitx5-frontend-qt5 \
  xdg-desktop-portal xdg-desktop-portal-gtk \
  fonts-noto-cjk fonts-noto-color-emoji poppler-utils \
  gvfs gvfs-backends xdg-utils xdg-user-dirs \
  cups cups-client cups-filters sane-utils libsane1 \
  avahi-daemon chrony gsettings-desktop-schemas libglib2.0-bin \
  shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme \
  libgtk-4-1 libadwaita-1-0 polkitd pkexec dbus fontconfig libgl1-mesa-dri
```

### 3.2 Fedora

```bash
sudo dnf install -y \
  foot grim slurp wl-clipboard brightnessctl playerctl \
  NetworkManager bluez bluez-tools upower power-profiles-daemon \
  pipewire pipewire-pulseaudio wireplumber \
  fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-qt \
  xdg-desktop-portal xdg-desktop-portal-gtk \
  google-noto-sans-cjk-fonts google-noto-color-emoji-fonts poppler-utils \
  gvfs gvfs-smb xdg-utils xdg-user-dirs \
  cups cups-filters sane-backends avahi chrony \
  gsettings-desktop-schemas glib2 gtk4 libadwaita \
  shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme \
  polkit dbus fontconfig mesa-dri-drivers
```

### 3.3 Arch / Manjaro

```bash
sudo pacman -S --needed \
  foot grim slurp wl-clipboard brightnessctl playerctl \
  networkmanager bluez bluez-utils upower power-profiles-daemon \
  pipewire pipewire-pulse wireplumber \
  fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-qt \
  xdg-desktop-portal xdg-desktop-portal-gtk \
  noto-fonts-cjk noto-fonts-emoji poppler \
  gvfs gvfs-smb xdg-utils xdg-user-dirs \
  cups cups-filters sane avahi chrony \
  gsettings-desktop-schemas glib2 gtk4 libadwaita \
  shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme \
  polkit dbus fontconfig mesa
```

### 3.4 openSUSE Tumbleweed

```bash
sudo zypper install -y \
  foot grim slurp wl-clipboard brightnessctl playerctl \
  NetworkManager bluez bluez-tools upower power-profiles-daemon \
  pipewire pipewire-pulseaudio wireplumber \
  fcitx5 fcitx5-chinese-addons fcitx5-gtk3 fcitx5-qt5 \
  xdg-desktop-portal xdg-desktop-portal-gtk \
  noto-sans-sc-fonts noto-coloremoji-fonts poppler-tools \
  gvfs xdg-utils xdg-user-dirs \
  cups cups-filters sane-backends avahi chrony \
  gsettings-desktop-schemas glib2 gtk4 libadwaita-1-0 \
  shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme \
  polkit dbus-1 fontconfig Mesa-dri-drivers
```

### 3.5 启用后端服务

```bash
sudo systemctl enable --now NetworkManager
sudo systemctl enable --now bluetooth
sudo systemctl enable --now cups
sudo systemctl enable --now avahi-daemon
sudo systemctl enable --now chrony
sudo systemctl enable --now power-profiles-daemon
```

如果某个服务不存在，跳过即可；对应的面板功能会显示为空或不可用，不影响登录桌面。

### 3.6 xwayland-satellite（可选）

Aqua 的 niri 配置里写的是 `$PREFIX/bin/xwayland-satellite`。发行版通常把它装在 `/usr/bin/xwayland-satellite`，安装后二选一：

```bash
# 方案 A：做一条同前缀软链（推荐，不动配置）
sudo ln -sf /usr/bin/xwayland-satellite /usr/local/bin/xwayland-satellite

# 方案 B：改 ~/.config/aqua/niri.kdl 里的 path
# xwayland-satellite {
#     path "/usr/bin/xwayland-satellite"
# }
```

没有它时 Wayland 原生应用正常，Steam、旧 Qt、Java 等 X11 应用会报 `error spawning xwayland-satellite`。

## 4. 安装 Aqua DE

> 不想手工执行本节，直接用第 0 节的一键脚本。

如果还没下载安装包，先执行第 1.3 节的国内镜像 `curl` 命令。

```bash
tar -xzf aqua-de-0.1.0-linux-x86_64.tar.gz
cd aqua-de-0.1.0
sudo bash install.sh --prefix=/usr/local --version 0.1.0
```

说明：

- 手工安装用 `/usr/local`，不覆盖发行版包；发行版打包才用 `/usr`。
- 包里已经有 `bin/aqua-niri`，不需要再传 `--niri`。
- 安装器会写入：`/usr/local/bin/aqua-*`、`/usr/local/share/aqua/niri/config.kdl`、`/usr/local/share/wayland-sessions/aqua.desktop`、systemd user/system 单元、portal 元数据、`/etc/pam.d/aqua`、`/etc/xdg/xdg-desktop-portal/niri-portals.conf`、polkit 规则和 `/etc/aqua-build`。
- 安装器最后会启用并启动 `aqua-mountd.service`。如果它启动失败，先看第 9.4 节，不影响先登录。
- 如果 `/etc/xdg/xdg-desktop-portal/niri-portals.conf` 或 `/etc/pam.d/aqua` 已经存在，安装器默认保留原文件，把新版本写成 `.new`。确认要覆盖时再加 `--force-config`。

安装后检查关键文件：

```bash
ls -l /usr/local/bin/aqua-shell /usr/local/bin/aqua-niri
ls -l /usr/local/share/wayland-sessions/aqua.desktop
ls -l /usr/local/lib/aqua/libdisplay-info.so.3
readelf -d /usr/local/bin/aqua-niri | grep -E 'RPATH|RUNPATH'
# 期望看到：$ORIGIN/../lib/aqua
```

`readelf` 不在时，装 `binutils`，或者用 `objdump -x` 看 `RPATH`。

## 5. 首次登录

### 5.1 有显示管理器

注销当前会话，在 GDM / SDDM / greetd 的会话菜单里选 **Aqua**，然后登录。

如果菜单里没有 Aqua：

```bash
ls -l /usr/local/share/wayland-sessions/aqua.desktop
sudo update-desktop-database /usr/local/share/wayland-sessions 2>/dev/null || true
```

仍然没有就重启显示管理器：

```bash
sudo systemctl restart gdm    # 或 sddm / greetd
```

### 5.2 没有显示管理器

在 TTY 登录后直接启动会话：

```bash
aqua-niri-session
```

`aqua-niri-session` 会把 `/usr/local/share/aqua/niri/config.kdl` 首次复制到 `~/.config/aqua/niri.kdl`，再把 `NIRI_CONFIG` 交给 niri。之后改配置改用户目录那一份。

### 5.3 第一次进入桌面

- 默认终端是 `foot`，快捷键 `Mod+Return`。
- 菜单栏、Dock、Spotlight、启动台由 `aqua-shell` 提供；窗口标题栏由 `aqua-niri` 绘制。
- 左上角不是 Mission Control 热区；配置里已经关掉 `hot-corners`。
- 如果只看到黑屏，先按 `Ctrl+Alt+F2` 切 TTY，按第 9 节收日志。

## 6. 安装后配置

### 6.1 niri 配置

用户配置在：

```text
~/.config/aqua/niri.kdl
```

改完后 niri 会监视文件并热重载。常见改动：

```kdl
// X11 兼容
xwayland-satellite {
    path "/usr/bin/xwayland-satellite"
}

// 键盘布局
input {
    keyboard {
        xkb {
            layout "us"
        }
    }
}
```

如果升级后行为不对，先备份并删除 `~/.config/aqua/niri.kdl`，让会话脚本重新复制系统默认配置。

### 6.2 portal 冲突

`aqua.portal` 的 `UseIn=niri`，`niri-portals.conf` 把 Screenshot、FileChooser、ScreenCast 等指到 `aqua`。这意味着：

- 只装 Aqua 时，portal 正常工作。
- 同时装原生 niri 时，Aqua 的 portal 也会接管 niri 会话。要么不要同时装两套 niri，要么删掉 `/usr/local/share/xdg-desktop-portal/portals/aqua.portal`，改用原生 niri 的 portal 配置。
- 改过 `/etc/xdg/xdg-desktop-portal/niri-portals.conf` 后，注销重登，或者 `systemctl --user restart xdg-desktop-portal`。

### 6.3 aqua-mountd 的 uid

`aqua-mountd.service` 默认不带参数，按 uid 1000 找用户，挂到 `/run/media/<用户名>`。主用户不是 uid 1000 时：

```bash
sudo systemctl edit aqua-mountd.service
```

写入（把 1001 换成你的 uid/gid）：

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/aqua-mountd --uid 1001 --gid 1001
```

然后：

```bash
sudo systemctl daemon-reload
sudo systemctl restart aqua-mountd
```

### 6.4 输入法

`tools/aqua-session` 只在 `/usr/bin/fcitx5` 存在时启动 fcitx5，并设置 `GTK_IM_MODULE`、`QT_IM_MODULE`、`SDL_IM_MODULE`、`XMODIFIERS`。装好 `fcitx5` 和中文引擎后注销重登即可；发行版会话不会覆盖你已有的 fcitx5 配置。

## 7. 升级与卸载

### 7.1 升级

解压新包，重复第 4 节：

```bash
cd aqua-de-<新版本>
sudo bash install.sh --prefix=/usr/local --version <新版本>
```

`aqua-shell` 与 `aqua-niri` 必须同版本，安装器会一起替换。用户配置 `~/.config/aqua/niri.kdl` 不会动；`/etc` 下的配置默认只写 `.new`。

### 7.2 卸载

```bash
cd aqua-de-0.1.0
sudo bash install.sh uninstall --prefix=/usr/local
```

卸载按 `/usr/local/share/aqua/installed.manifest` 删除安装器写入的文件。用户目录下的 `~/.config/aqua`、`~/.local/state/aqua` 不会被删；需要彻底清理时手动删。

## 8. 从源码构建（可选）

如果目标发行版的 libinput 低于 1.21，或者你想在自己的发行版上重编，走这一节。

### 8.1 装构建依赖

```bash
cd /path/to/aqua-de
sudo bash packaging/install-deps.sh --build --yes
```

Debian/Ubuntu 上 `libdisplay-info-dev` 被当作可选构建依赖；Ubuntu 22.04 没有这个包时脚本只警告，接着按附录 A.1 从源码编 0.3 即可。

Rust 用 rustup 装 1.88+（本次构建用 1.93.1）：

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.93.1
. "$HOME/.cargo/env"
```

### 8.2 检查三个版本下限

```bash
pkg-config --modversion libdisplay-info libinput wayland-protocols
```

要求：

- `libdisplay-info` 0.3.x
- `libinput` 1.21+
- `wayland-protocols` 至少包含 `ext-foreign-toplevel-list-v1`、`ext-workspace-v1`、`ext-image-capture-source-v1`（本次用 1.46）

低于下限时按附录 A 编。

### 8.3 编译

```bash
cd /path/to/aqua-de

# 外壳和四个服务
cargo build --release -p aqua-shell -p aqua-indexd -p aqua-portal -p aqua-mountd

# 补丁版 niri；rpath 让它在安装后从 ../lib/aqua 找 libdisplay-info
cd compositor/niri
RUSTFLAGS='-C link-arg=-Wl,-rpath,$ORIGIN/../lib/aqua' \
  cargo build --release --locked
cd ../..
```

`compositor/niri` 已经是打好 Aqua 装饰补丁的 26.4.0 树。iced 和 smithay 是 git 依赖，首次构建需要能访问 GitHub。

### 8.4 打便携包

```bash
bash packaging/make-bundle.sh \
  --version 0.1.0 \
  --bindir "$PWD/target/release" \
  --niri "$PWD/compositor/niri/target/release/niri" \
  --out dist
```

`make-bundle.sh` 会从 `/usr/local/lib/x86_64-linux-gnu` 收集 `libdisplay-info.so.3`，和二进制一起放进 `lib/`。如果你的库装在别处：

```bash
AQUA_LIBDIR=/opt/aqua/lib make-bundle.sh ...
```

然后按第 4 节安装生成的 `dist/aqua-de-0.1.0.tar.gz`。

## 9. 故障排查

### 9.1 先收三份日志

```bash
journalctl --user -u aqua-niri -b --no-pager
journalctl --user -u aqua-indexd -b --no-pager
tail -n 200 ~/.local/state/aqua/shell.log
```

如果 `aqua-niri` 没起来，再看系统日志：

```bash
journalctl -b -u aqua-mountd --no-pager
journalctl -b -p err --no-pager
```

### 9.2 `libdisplay-info.so.3: cannot open shared object file`

检查包里的库和 rpath：

```bash
ls -l /usr/local/lib/aqua/libdisplay-info.so.3
readelf -d /usr/local/bin/aqua-niri | grep -E 'RPATH|RUNPATH'
ldd /usr/local/bin/aqua-niri | grep 'not found'
```

如果 `lib/aqua` 是空的，说明打包时 `AQUA_LIBDIR` 没找到库；重新按 8.4 打包，或者手动把 `libdisplay-info.so.3` 放到 `/usr/local/lib/aqua/`。

### 9.3 `libinput.so.10: version LIBINPUT_1.21 not found`

目标机的 libinput 太旧。按附录 A 编 1.21+ 并 `sudo ldconfig`，或者换 Ubuntu 24.04+/Debian 12+。

### 9.4 `aqua-mountd` 起不来

```bash
systemctl status aqua-mountd --no-pager
journalctl -u aqua-mountd -b --no-pager
```

最常见原因是主用户不是 uid 1000；按 6.3 改 unit。另一个原因是 `udisks2` 已经占用了挂载点；两者不要同时管同一块盘。

### 9.5 显示管理器里没有 Aqua

```bash
ls -l /usr/local/share/wayland-sessions/aqua.desktop
cat /usr/local/share/wayland-sessions/aqua.desktop
```

确认 `Exec=/usr/local/bin/aqua-niri-session` 存在、可执行；`DesktopNames=niri` 是有意为之，portal 靠它选配置。改完重启显示管理器。

### 9.6 portal 不工作（文件选择器、截图、录屏）

```bash
systemctl --user status xdg-desktop-portal --no-pager
systemctl --user status xdg-desktop-portal-gtk --no-pager
```

确认当前会话的 `XDG_CURRENT_DESKTOP` 是 `niri`：

```bash
printf '%s\n' "${XDG_CURRENT_DESKTOP:-}"
```

如果是空的，检查 `/usr/local/share/wayland-sessions/aqua.desktop` 是否被正确读取，以及 `aqua-niri-session` 是否走了 systemd 分支。

### 9.7 X11 应用报 `xwayland-satellite`

```bash
command -v xwayland-satellite
ls -l /usr/local/bin/xwayland-satellite
```

按 3.6 装好并改路径。只有 X11 应用需要它，Wayland 原生应用不受影响。

### 9.8 锁屏 / 解锁失败

确认 PAM 服务文件存在：

```bash
ls -l /etc/pam.d/aqua
```

安装器默认不覆盖已有文件；如果只看到 `aqua.new`，说明系统里已有一份 `aqua`，需要人工比对后替换。

### 9.9 `aqua-shell` 反复重启

`aqua-shell-guard` 会退避重启外壳。先看：

```bash
tail -n 300 ~/.local/state/aqua/shell.log
```

如果是资源文件或字体缺失，补 `fonts-noto-cjk`、`fonts-noto-color-emoji`、`hicolor-icon-theme`、`adwaita-icon-theme`；如果是 GPU/EGL 问题，本项目默认走 vello-cpu，不依赖 `/dev/dri`，但仍需要 Wayland 和 layer-shell。

## 10. 已知边界

- 只支持 Wayland，不提供 X11 会话。
- 二进制包只覆盖 glibc + systemd 的 x86_64 桌面；Alpine、NixOS、FreeBSD 不在范围内。
- `aqua-mountd` 默认 uid 1000；多用户或非 1000 用户要改 unit。
- 同时安装原生 niri 时，`aqua.portal` 的 `UseIn=niri` 会让 Aqua portal 接管 niri 会话；见 6.2。
- CPU 渲染优先保证虚拟机/无 GPU 环境能跑；动画和模糊的性能取决于 CPU。
- 首次登录会复制系统 niri 配置到用户目录；升级不会覆盖用户配置。

## 附录 A：在旧发行版上补 libdisplay-info / libinput / wayland-protocols

只有在目标发行版低于第 1.1 节版本下限时才需要。以下命令以 Ubuntu 22.04 为例，其他发行版把 `apt-get` 换成对应包管理器即可。

### A.1 libdisplay-info 0.3.0

```bash
sudo apt-get install -y build-essential meson ninja-build pkg-config hwdata
git clone --depth 1 --branch 0.3.0 https://gitlab.freedesktop.org/emersion/libdisplay-info.git
cd libdisplay-info
meson setup build --prefix=/usr/local --buildtype=release
ninja -C build
sudo ninja -C build install
sudo ldconfig
pkg-config --modversion libdisplay-info
```

### A.2 libinput 1.21.0

```bash
sudo apt-get install -y build-essential meson ninja-build pkg-config \
  libudev-dev libevdev-dev libmtdev-dev libwacom-dev
git clone --depth 1 --branch 1.21.0 https://gitlab.freedesktop.org/libinput/libinput.git
cd libinput
meson setup build --prefix=/usr/local --buildtype=release \
  -Ddebug-gui=false -Ddocumentation=false -Dtests=false
ninja -C build
sudo ninja -C build install
sudo ldconfig
libinput --version
```

### A.3 wayland-protocols 1.46

```bash
git clone --depth 1 --branch 1.46 https://gitlab.freedesktop.org/wayland/wayland-protocols.git
cd wayland-protocols
meson setup build --prefix=/usr/local --buildtype=release -Dtests=false
ninja -C build
sudo ninja -C build install
PKG_CONFIG_PATH=/usr/local/share/pkgconfig:/usr/local/lib/x86_64-linux-gnu/pkgconfig \
  pkg-config --modversion wayland-protocols
```

编 niri 时把这两个路径都带上：

```bash
export PKG_CONFIG_PATH=/usr/local/share/pkgconfig:/usr/local/lib/x86_64-linux-gnu/pkgconfig
```

## 附录 B：安装清单速查

| 路径 | 内容 |
| --- | --- |
| `/usr/local/bin/aqua-shell` | 桌面外壳与内置应用 |
| `/usr/local/bin/aqua-niri` | 打过 Aqua 装饰补丁的 niri |
| `/usr/local/bin/aqua-indexd` | 文件索引（Spotlight） |
| `/usr/local/bin/aqua-portal` | xdg-desktop-portal 后端 |
| `/usr/local/bin/aqua-mountd` | 可移动介质挂载 |
| `/usr/local/bin/aqua-niri-session` | 显示管理器会话入口 |
| `/usr/local/bin/aqua-session` | niri 启动后拉起外壳 |
| `/usr/local/lib/aqua/libdisplay-info.so.3` | 便携包自带的 libdisplay-info |
| `/usr/local/share/aqua/niri/config.kdl` | 系统默认 niri 配置 |
| `/usr/local/share/wayland-sessions/aqua.desktop` | 显示管理器会话文件 |
| `/etc/pam.d/aqua` | 锁屏 PAM 服务 |
| `/etc/xdg/xdg-desktop-portal/niri-portals.conf` | portal 选择 |
| `/usr/local/lib/systemd/user/aqua-niri.service` | 合成器 user 单元 |
| `/usr/local/lib/systemd/system/aqua-mountd.service` | 挂载 system 单元 |

卸载：

```bash
sudo bash install.sh uninstall --prefix=/usr/local
```
