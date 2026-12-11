#!/bin/sh
# Aqua DE 依赖安装器：按 /etc/os-release 识别发行版，调用对应的包管理器。
#
#   sudo bash packaging/install-deps.sh --all --yes
#   sudo bash packaging/install-deps.sh --runtime --yes
#   bash packaging/install-deps.sh --build --dry-run
#
# 只负责系统包；Rust 工具链请用 rustup 装 1.88+（脚本会检查并提示）。
# 可选包（cliphist / wf-recorder / xwayland-satellite）装不上只警告，不中断。
set -eu

MODE=all
DRY_RUN=0
ASSUME_YES=0
SUDO=${SUDO:-sudo}
OS_RELEASE=${OS_RELEASE:-/etc/os-release}
APT_UPDATED=0
ZYPPER_REFRESHED=0
RUST_OK=0
BUILD_OPTIONAL_PKGS=

say() { printf '%s\n' "$*"; }
warn() { printf '警告：%s\n' "$*" >&2; }
die() { printf '错误：%s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'EOF'
用法：bash packaging/install-deps.sh [选项]

  --all        构建依赖 + 运行依赖（默认）
  --build      只装构建依赖
  --runtime    只装运行依赖
  --dry-run    只打印命令，不执行
  --yes        跳过确认
  -h, --help   显示本帮助

支持：Debian/Ubuntu（apt）、Fedora/RHEL（dnf）、Arch/Manjaro（pacman）、
openSUSE/SLES（zypper）。Alpine/musl、NixOS 请按 docs/install-other-distros.md
从源码构建。

环境变量：
  SUDO=doas              换提权命令
  OS_RELEASE=/path/file  换 os-release（测试用）
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
    --all) MODE=all; shift ;;
    --build) MODE=build; shift ;;
    --runtime) MODE=runtime; shift ;;
    --dry-run | --print) DRY_RUN=1; shift ;;
    --yes | -y) ASSUME_YES=1; shift ;;
    -h | --help) usage; exit 0 ;;
    *) die "未知参数：$1（--help 看用法）" ;;
    esac
done

[ -r "$OS_RELEASE" ] || die "找不到 $OS_RELEASE，无法识别发行版"
# shellcheck disable=SC1090
. "$OS_RELEASE"
ID=${ID:-unknown}
ID_LIKE=${ID_LIKE:-}
PRETTY=${PRETTY_NAME:-${NAME:-$ID}}

FAMILY=unknown
case " $ID $ID_LIKE " in
*" debian "* | *" ubuntu "* | *" linuxmint "* | *" pop "* | *" elementary "* | *" kali "* | *" raspbian "*)
    FAMILY=debian
    ;;
*" fedora "* | *" rhel "* | *" centos "* | *" rocky "* | *" almalinux "* | *" ol "* | *" amzn "* | *" nobara "* | *" bazzite "* | *" mandriva "* | *" openmandriva "*)
    FAMILY=fedora
    ;;
*" arch "* | *" archlinux "* | *" manjaro "* | *" endeavouros "* | *" cachyos "* | *" garuda "*)
    FAMILY=arch
    ;;
*" opensuse "* | *" suse "* | *" sles "*)
    FAMILY=suse
    ;;
esac

case "$FAMILY" in
debian)
    # Debian/Ubuntu：包名来自 niri 官方 Ubuntu 依赖 + tools/packages.txt + Aqua 的 PAM 依赖。
    BUILD_PKGS="build-essential pkg-config clang libudev-dev libgbm-dev libxkbcommon-dev libegl1-mesa-dev libwayland-dev libinput-dev libdbus-1-dev libsystemd-dev libseat-dev libpipewire-0.3-dev libpango1.0-dev libcairo2-dev libpam0g-dev libdrm-dev wayland-protocols"
    # Ubuntu 22.04 没有 libdisplay-info-dev；把它作为可选构建依赖，装不上时
    # 由用户按 docs/install-guide.md 附录 A.1 从源码编 0.3。
    BUILD_OPTIONAL_PKGS="libdisplay-info-dev"
    RUNTIME_PKGS="foot grim slurp wl-clipboard brightnessctl playerctl network-manager bluez bluez-tools upower power-profiles-daemon pipewire pipewire-pulse wireplumber fcitx5 fcitx5-chinese-addons fcitx5-frontend-gtk3 fcitx5-frontend-qt5 xdg-desktop-portal xdg-desktop-portal-gtk fonts-noto-cjk fonts-noto-color-emoji poppler-utils gvfs gvfs-backends xdg-utils xdg-user-dirs cups cups-client cups-filters sane-utils libsane1 avahi-daemon chrony gsettings-desktop-schemas libglib2.0-bin shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme libgtk-4-1 libadwaita-1-0 polkitd pkexec dbus fontconfig libgl1-mesa-dri"
    OPTIONAL_PKGS="cliphist wf-recorder xwayland-satellite"
    ;;
fedora)
    BUILD_PKGS="gcc gcc-c++ clang libudev-devel mesa-libgbm-devel mesa-libEGL-devel libxkbcommon-devel wayland-devel libinput-devel dbus-devel systemd-devel libseat-devel pipewire-devel pango-devel cairo-gobject-devel libdisplay-info-devel wayland-protocols-devel pam-devel pkgconf-pkg-config libdrm-devel"
    RUNTIME_PKGS="foot grim slurp wl-clipboard brightnessctl playerctl NetworkManager bluez bluez-tools upower power-profiles-daemon pipewire pipewire-pulseaudio wireplumber fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-qt xdg-desktop-portal xdg-desktop-portal-gtk google-noto-sans-cjk-fonts google-noto-color-emoji-fonts poppler-utils gvfs gvfs-smb xdg-utils xdg-user-dirs cups cups-filters sane-backends avahi chrony gsettings-desktop-schemas glib2 gtk4 libadwaita shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme polkit dbus fontconfig mesa-dri-drivers"
    OPTIONAL_PKGS="cliphist wf-recorder xwayland-satellite"
    ;;
arch)
    BUILD_PKGS="base-devel pkgconf clang wayland wayland-protocols libinput libseat mesa libxkbcommon libdisplay-info pipewire libdrm pango cairo systemd-libs pam"
    RUNTIME_PKGS="foot grim slurp wl-clipboard brightnessctl playerctl networkmanager bluez bluez-utils upower power-profiles-daemon pipewire pipewire-pulse wireplumber fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-qt xdg-desktop-portal xdg-desktop-portal-gtk noto-fonts-cjk noto-fonts-emoji poppler gvfs gvfs-smb xdg-utils xdg-user-dirs cups cups-filters sane avahi chrony gsettings-desktop-schemas glib2 gtk4 libadwaita shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme polkit dbus fontconfig mesa"
    OPTIONAL_PKGS="cliphist wf-recorder xwayland-satellite"
    ;;
suse)
    BUILD_PKGS="gcc gcc-c++ clang pkg-config wayland-devel wayland-protocols-devel libinput-devel libseat-devel Mesa-libgbm-devel Mesa-libEGL-devel libxkbcommon-devel libdisplay-info-devel pipewire-devel libdrm-devel pango-devel cairo-devel systemd-devel pam-devel"
    RUNTIME_PKGS="foot grim slurp wl-clipboard brightnessctl playerctl NetworkManager bluez bluez-tools upower power-profiles-daemon pipewire pipewire-pulseaudio wireplumber fcitx5 fcitx5-chinese-addons fcitx5-gtk3 fcitx5-qt5 xdg-desktop-portal xdg-desktop-portal-gtk noto-sans-sc-fonts noto-coloremoji-fonts poppler-tools gvfs xdg-utils xdg-user-dirs cups cups-filters sane-backends avahi chrony gsettings-desktop-schemas glib2 gtk4 libadwaita-1-0 shared-mime-info desktop-file-utils hicolor-icon-theme adwaita-icon-theme polkit dbus-1 fontconfig Mesa-dri-drivers"
    OPTIONAL_PKGS="cliphist wf-recorder xwayland-satellite"
    ;;
unknown)
    say "未识别的发行版：ID=$ID ID_LIKE=$ID_LIKE（$PRETTY）"
    say "支持：Debian/Ubuntu（apt）、Fedora/RHEL（dnf）、Arch/Manjaro（pacman）、openSUSE（zypper）。"
    say "Alpine（musl）、NixOS、Void 等请按 docs/install-other-distros.md 从源码构建。"
    exit 1
    ;;
esac

if [ "$(id -u)" -eq 0 ]; then
    SUDO=
elif [ "$DRY_RUN" = 0 ]; then
    command -v "${SUDO%% *}" >/dev/null 2>&1 ||
        die "需要 root 或 sudo（也可以设 SUDO=doas）"
fi

run() {
    if [ "$DRY_RUN" = 1 ]; then
        printf '+'
        printf ' %s' "$@"
        printf '\n'
        return 0
    fi
    if [ -n "$SUDO" ]; then
        "$SUDO" "$@"
    else
        "$@"
    fi
}

install_pkgs() {
    [ "$#" -gt 0 ] || return 0
    case "$FAMILY" in
    debian)
        if [ "$APT_UPDATED" = 0 ]; then
            run env DEBIAN_FRONTEND=noninteractive apt-get update
            APT_UPDATED=1
        fi
        run env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "$@"
        ;;
    fedora)
        run dnf install -y "$@"
        ;;
    arch)
        run pacman -S --needed --noconfirm "$@"
        ;;
    suse)
        if [ "$ZYPPER_REFRESHED" = 0 ]; then
            run zypper --non-interactive refresh
            ZYPPER_REFRESHED=1
        fi
        run zypper --non-interactive install "$@"
        ;;
    esac
}

install_optional() {
    for pkg in $OPTIONAL_PKGS; do
        say "可选包：$pkg"
        if ! install_pkgs "$pkg"; then
            warn "可选包 $pkg 没装上，跳过（不影响桌面主体）"
        fi
    done
}

install_optional_build() {
    [ -n "$BUILD_OPTIONAL_PKGS" ] || return 0
    for pkg in $BUILD_OPTIONAL_PKGS; do
        say "可选构建依赖：$pkg"
        if ! install_pkgs "$pkg"; then
            warn "可选构建依赖 $pkg 没装上；如果版本不够，按 docs/install-guide.md 附录 A 从源码编"
        fi
    done
}

version_ge() {
    awk -v a="$1" -v b="$2" 'BEGIN {
        na = split(a, x, ".");
        nb = split(b, y, ".");
        for (i = 1; i <= 3; i++) {
            xi = (i <= na) ? x[i] + 0 : 0;
            yi = (i <= nb) ? y[i] + 0 : 0;
            if (xi > yi) exit 0;
            if (xi < yi) exit 1;
        }
        exit 0;
    }'
}

check_rust() {
    if ! command -v rustc >/dev/null 2>&1; then
        warn "没有找到 rustc。请先装 Rust 1.88+：https://rustup.rs/"
        return 1
    fi
    ver=$(rustc --version 2>/dev/null | awk '{print $2}')
    if [ -n "$ver" ] && version_ge "$ver" "1.88"; then
        say "Rust $ver（>= 1.88）"
        RUST_OK=1
        return 0
    fi
    warn "Rust ${ver:-未知} 低于 1.88 或不可用；niri 26.4 需要 1.88+"
    return 1
}

say "发行版：$PRETTY（ID=$ID，family=$FAMILY）"
say "模式：$MODE"

if [ "$MODE" != runtime ]; then
    check_rust || true
    say "构建依赖：$BUILD_PKGS"
fi
if [ "$MODE" != build ]; then
    say "运行依赖：$RUNTIME_PKGS"
    say "可选包：$OPTIONAL_PKGS"
fi
if [ "$FAMILY" = arch ]; then
    say "提示：Arch 如果提示找不到包，先 sudo pacman -Syu 再重跑本脚本。"
fi

if [ "$ASSUME_YES" != 1 ] && [ "$DRY_RUN" != 1 ]; then
    [ -t 0 ] || die "非交互环境请加 --yes"
    printf '继续？[y/N] '
    read -r answer
    case "$answer" in
    y | Y | yes | YES) ;;
    *) die "已取消" ;;
    esac
fi

if [ "$MODE" != runtime ]; then
    say "安装构建依赖"
    # 包名列表按空格拆分，故意不加引号。
    # shellcheck disable=SC2086
    install_pkgs $BUILD_PKGS
    install_optional_build
fi

if [ "$MODE" != build ]; then
    say "安装运行依赖"
    # shellcheck disable=SC2086
    install_pkgs $RUNTIME_PKGS
    install_optional
fi

if [ "$MODE" != runtime ] && command -v pkg-config >/dev/null 2>&1; then
    if pkg-config --exists libdisplay-info 2>/dev/null; then
        di_version=$(pkg-config --modversion libdisplay-info 2>/dev/null || true)
        version_ge "$di_version" "0.3" ||
            warn "libdisplay-info $di_version 低于 0.3；按 docs/install-guide.md 附录 A.1 从源码编"
    else
        warn "找不到 libdisplay-info；按 docs/install-guide.md 附录 A.1 从源码编 0.3"
    fi
    if pkg-config --exists libinput 2>/dev/null; then
        li_version=$(pkg-config --modversion libinput 2>/dev/null || true)
        version_ge "$li_version" "1.21" ||
            warn "libinput $li_version 低于 1.21；按 docs/install-guide.md 附录 A.2 从源码编"
    fi
fi

if [ "$MODE" != runtime ] && [ "$RUST_OK" != 1 ]; then
    warn "系统依赖已装完，但 Rust 未就绪；装好 rustup 后再执行 cargo build。"
    exit 1
fi

say "完成。下一步：按 docs/install-other-distros.md 编译，然后运行 packaging/install.sh。"
