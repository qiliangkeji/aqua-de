# Aqua DE

[English](PROJECT.en.md)

[安装教程](docs/install-guide.md) · [在线安装脚本](install.sh) · [国内镜像下载](https://ghfast.top/https://github.com/qiliangkeji/aqua-de/releases/download/v0.1.0/aqua-de-0.1.0-linux-x86_64.tar.gz)

Aqua DE 是一套面向 Linux 的 macOS 风格桌面环境。它不做发行版，重点是把“看起来和用起来像 macOS”这件事在 Wayland 上落地：窗口有服务端绘制的标题栏和红绿灯，桌面有菜单栏、Dock、启动台、Spotlight、通知中心和控制中心，常用的小工具也随系统一起提供。

## 安装（Linux）

支持 Debian 12+、Ubuntu 22.04+（libinput 需 1.21+）、Fedora 39+、Arch / Manjaro、openSUSE Tumbleweed 的 x86_64 桌面。执行：

```bash
curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" | sudo bash
```

脚本会通过 `ghfast.top` 镜像下载 `aqua-de-0.1.0-linux-x86_64.tar.gz`，校验 SHA256，安装运行依赖并注册 Aqua 会话。只想先验证下载和校验，不安装：

```bash
curl -fsSL "https://ghfast.top/https://raw.githubusercontent.com/qiliangkeji/aqua-de/master/install.sh" | sudo bash -s -- --dry-run
```

也可以克隆仓库后执行 `sudo bash install.sh`。完整参数、手工安装、卸载和故障排查见 [安装教程](docs/install-guide.md)。

做它的原因很直接：Linux 上不缺桌面环境，但把 macOS 那套窗口、菜单和快捷键细节做完整的并不多。Aqua DE 选择在 Wayland 上重做这些细节，而不是给现有桌面套一层主题。

项目主要用 Rust 写成，UI 基于 iced，合成器基于 niri。目标环境是 Debian 系的 live 镜像和虚拟机；用户数据可以放在独立状态盘上，找不到时退回内存盘。当前仍在开发中，功能和硬件兼容性都在持续打磨。

## 项目组成

| 目录 | 内容 |
| --- | --- |
| `shell/aqua-shell` | 桌面外壳：菜单栏、Dock、窗口管理、Spotlight、启动台、通知、控制中心、OOBE，以及全部内置应用 |
| `shell/aqua-ui` | 自绘控件库：按钮、图标、玻璃材质、布局辅助 |
| `shell/aqua-theme` | 配色、字号、间距等视觉规范 |
| `shell/aqua-niri` | niri IPC 的类型、协议和客户端封装 |
| `crates/aqua-layer` | layer-shell 运行时：把外壳的每块表面挂到 Wayland layer 上，并处理输入、帧同步和软件光栅化 |
| `crates/aqua-services` | 会话服务：账户、网络、蓝牙、电源、剪贴板、通知、打印、扫描等 |
| `crates/aqua-bridge` | 外壳与服务之间的桥接层 |
| `crates/aqua-mountd` | 可移动介质自动挂载 |
| `crates/aqua-logind` | 会话与电源管理 |
| `crates/aqua-indexd` | 文件索引，供 Spotlight 使用 |
| `crates/aqua-portal` | xdg-desktop-portal 后端（截图、录屏等） |
| `crates/aqua-uinject` | 验收测试用的 uinput 输入注入 |
| `components/ustan` | 软件包安装器，处理双击 `.deb` 这类场景 |
| `compositor/` | niri 的窗口装饰补丁、清单和说明 |
| `tools/` | rootfs、initramfs、ISO 构建脚本和会话守护脚本 |
| `assets/` | 图标、字体、壁纸和启动画面素材 |

## 几个设计选择

**窗口装饰放在合成器里。** macOS 的标题栏和红绿灯由窗口管理器绘制，客户端只负责内容。niri 本身只做 CSD，所以这里维护了一组改动：布局时为标题栏留出高度，命中测试把顶部区域识别为标题栏，红灯关窗、黄灯把内置窗口收进 Dock（真实窗口暂不支持最小化）、绿灯切换全宽或恢复浮动尺寸。这样所有 Wayland 应用都能得到同一套窗框，不依赖客户端自觉。

**外壳是 layer-shell 表面，不是普通窗口。** 菜单栏、Dock、壁纸、通知、Spotlight 各自是一块 layer surface，z 序和输入区域由图层规则控制。合成模式比“一个大窗口画所有东西”复杂一些，但换来了正确的层级、独占区和多输出行为。

**渲染器用纯 CPU 的 vello-cpu。** 目标机器里有不少没有 `/dev/dri` 的虚拟机和云主机，Vulkan 起不来。CPU 渲染慢一些，但至少能跑，而且 `aqua-layer` 的局部重绘和 damage 逻辑也更好控制。代价是动画和模糊要省着用。

**服务拆成独立进程。** 网络、电源、挂载、索引、portal 这些能力放在 `crates/aqua-*` 里，通过 D-Bus 或自定义 IPC 和外壳通信。外壳崩溃不会把整个会话带走，服务也能单独测试。

## 内置软件

外壳自带访达（文件管理）、系统设置、文本编辑、预览、照片、计算器、日历、备忘录、截图、表情与符号、暂存架等应用。它们编译在 `aqua-shell` 这一个二进制里，不是独立的可执行文件。

终端使用 `foot`；办公套件随镜像提供 ElyOffice；软件包安装器是 ustan。系统还接入了 CUPS 打印、SANE 扫描、PipeWire 音频和录屏、NetworkManager、BlueZ、UPower 等后端。

## 构建与运行

开发构建：

```bash
cargo build --release -p aqua-shell
cargo test
```

iced 依赖指向 `qiliangkeji/iced-master` 的 `aqua-de` 分支，首次构建需要能访问 GitHub。`aqua-layer` 中和平台无关的部分可以在 Windows 上直接 `cargo check -p aqua-layer --lib`，真正上屏需要 Linux + Wayland + niri。

制作镜像：

```bash
AQUA_BUILDER=user@build-host bash tools/sync.sh
# 在构建机上
bash /build/mk-iso.sh <版本号>
```

`tools/sync.sh` 只同步源码和构建输入，编译和打包在构建机上完成。`tools/mk-iso.sh` 会准备 Debian rootfs、编译外壳和服务、装好启动主题，最后生成可启动的 ISO。

## 当前状态

- 只支持 Linux/Wayland，不提供 X11 会话。
- 主要开发环境是虚拟机和少量真机，显卡、声卡、指纹、某些无线网卡的支持取决于内核和 niri。
- 内置应用覆盖日常轻量任务；复杂文档、表格和演示交给 ElyOffice。
- 镜像更新、回滚和首次开机向导已经打通，但仍在修细节。
- 项目按 GPLv3 许可发布（详见 [LICENSE](LICENSE)）。
