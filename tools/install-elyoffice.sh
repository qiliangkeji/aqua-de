#!/bin/bash
# 把 ElyOffice 0.1.18 的 AppImage 解包结果装进 Aqua DE 的 rootfs。
# 用法：sudo bash tools/install-elyoffice.sh [rootfs]
set -euo pipefail

R=${1:-/build/live-niri/root}
SRC=${ELY_SRC:-/build/ely-extract/squashfs-root}
DEST="$R/opt/elyoffice"

if [ ! -d "$DEST" ]; then
  if [ ! -d "$SRC" ]; then
    echo "missing extracted AppImage: $SRC" >&2
    exit 1
  fi
  install -d -m 0755 "$R/opt"
  mv "$SRC" "$DEST"
fi

chown -R root:root "$DEST"
find "$DEST" -type d -exec chmod 0755 {} +
# 保留 AppImage 自带的可执行位；不要用 chmod -R 755 把数据文件全改一遍。
find "$DEST" -type f -perm /111 -exec chmod 0755 {} +

# 统一的启动器：固定安装不需要 AppRun 把 522MB LibreOffice 内核复制到用户家目录，
# 直接把 ELY_LOK_* 指到 /opt，首次启动更快，也不占用户空间。
install -m 0755 /dev/stdin "$R/usr/local/bin/elyoffice" <<'SH'
#!/bin/sh
set -eu

here=/opt/elyoffice
export ELY_LOK_DIR="$here/libreoffice/program"
export ELY_LOK_WORKER="$here/ely-doc/bin/ely-lok-worker"

name=$(basename "$0")
case "$name" in
  elyoffice)
    slug=ely-mark
    # ElyMark 的启动选择器只认 AppImage 环境；固定安装没有 .AppImage 文件，
    # 用下面的小调度脚本当 APPIMAGE，选择模块后它会 exec 对应二进制。
    export APPIMAGE="$here/ElyOffice.AppImage"
    export ELY_PICK=1
    ;;
  ely-doc|ely-table|ely-show|ely-pdf|ely-mail|ely-tree|ely-mark)
    slug=$name
    ;;
  *)
    echo "elyoffice: unknown launcher name: $name" >&2
    exit 2
    ;;
esac

exec "$here/$slug/bin/$slug" "$@"
SH

for app in ely-doc ely-table ely-show ely-pdf ely-mail ely-tree ely-mark; do
  ln -sf elyoffice "$R/usr/local/bin/$app"
done

# ElyMark 的 picker 选中模块后会执行 `$APPIMAGE <slug>`。固定安装没有真正的
# AppImage，就用这个同名小脚本接住：第一个参数是模块名，其余透传。
cat > "$DEST/ElyOffice.AppImage" <<'APPIMAGE'
#!/bin/sh
set -eu
here=/opt/elyoffice
export ELY_LOK_DIR="$here/libreoffice/program"
export ELY_LOK_WORKER="$here/ely-doc/bin/ely-lok-worker"
if [ $# -eq 0 ]; then
  exec /usr/local/bin/elyoffice
fi
slug=$1
shift
case "$slug" in
  ely-doc|ely-table|ely-show|ely-pdf|ely-mail|ely-tree|ely-mark) ;;
  *) echo "ElyOffice.AppImage: unknown app: $slug" >&2; exit 2 ;;
esac
exec "$here/$slug/bin/$slug" "$@"
APPIMAGE
chmod 0755 "$DEST/ElyOffice.AppImage"

# 系统菜单：套件一个入口，各模块各自的文件关联入口也保留。
install -d -m 0755 "$R/usr/share/applications" "$R/usr/share/icons/hicolor/512x512/apps"
install -m 0644 "$DEST/ely-doc.png" "$R/usr/share/icons/hicolor/512x512/apps/elyoffice.png"

cat > "$R/usr/share/applications/elyoffice.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=ElyOffice
Name[zh_CN]=ElyOffice
Comment=Documents, spreadsheets, presentations, PDF and mail
Comment[zh_CN]=文档、表格、演示、PDF 与邮件
Exec=/usr/local/bin/elyoffice %F
Icon=elyoffice
Terminal=false
Categories=Office;
StartupWMClass=ely-mark
DESKTOP
chmod 0644 "$R/usr/share/applications/elyoffice.desktop"

while IFS=$'\t' read -r slug name; do
  [ -n "$slug" ] || continue
  icon="$DEST/$slug/share/icons/hicolor/512x512/apps/$slug.png"
  if [ -f "$icon" ]; then
    install -m 0644 "$icon" "$R/usr/share/icons/hicolor/512x512/apps/$slug.png"
  fi
  src="$DEST/$slug/share/applications/$slug.desktop"
  [ -f "$src" ] || continue
  sed \
    -e "s|^Exec=.*|Exec=/usr/local/bin/$slug %F|" \
    -e "s|^Icon=.*|Icon=$slug|" \
    "$src" > "$R/usr/share/applications/$slug.desktop"
  chmod 0644 "$R/usr/share/applications/$slug.desktop"
done < "$DEST/apps.tsv"

# 让文件管理器 / xdg-open 能找到 MIME 关联；没有工具也不影响启动。
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$R/usr/share/applications" >/dev/null 2>&1 || true
fi

echo "installed ElyOffice 0.1.18 -> $DEST"
du -sh "$DEST"
