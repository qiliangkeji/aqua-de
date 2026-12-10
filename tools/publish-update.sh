#!/bin/bash
# 用法：
#   publish-update.sh <rootfs> <version> <输出目录>
#                     [--base <旧 rootfs>] [--iso <iso>] [--channel stable|beta]
#                     [--notes "一句话更新说明"] [--repo OWNER/REPO]
#
# 把一次构建发布成 GitHub Release，客户端「设置 → 软件更新」直接拉：
#
#   <输出目录>/rootfs-<version>.tar.gz   更新包（make-update-bundle.sh 生成）
#   <输出目录>/update-<version>.txt      清单；上传时改名为 update.txt
#
# 客户端固定读这个地址，不随版本变：
#   https://github.com/<repo>/releases/latest/download/update.txt
#
# ## 为什么清单要改名成 update.txt
# `releases/latest/download/<资产名>` 里的资产名是固定的一段路径，清单要是
# 叫 update-170.txt，客户端就只能把版本号写死在地址里，每次发版都要改配置。
# 包本身仍叫 rootfs-<version>.tar.gz：清单里的 `rootfs_url` 是相对地址，
# 按清单自身位置补全后指向同一个 release，客户端不需要知道包叫什么。
#
# ## 版本与通道
# 每个版本打一个 `v<version>` 的 tag。GitHub 的「latest」只认非 prerelease
# 的 release，所以 `--channel beta` 发布时自动标成 prerelease，稳定版客户端
# 的 latest 地址不会被测试版顶掉（通道过滤在客户端也有一层，见 update.rs）。
#
# ## 依赖
# 需要 `gh`（GitHub CLI）且已 `gh auth login`。发布在构建机上跑，不进镜像。
#
# 发布完把下面这段抄进 /etc/aqua/update.conf（或设置页里填）：
#   manifest_url=https://github.com/<repo>/releases/latest/download/update.txt
#   mirror=                     # 国内加速填 https://ghfast.top/ 这类前缀
set -eu

die() {
  echo "publish-update: $*" >&2
  exit 1
}

[ $# -ge 3 ] || die "用法：publish-update.sh <rootfs> <version> <outdir> [--base DIR] [--iso FILE] [--channel C] [--notes TEXT] [--repo OWNER/REPO]"

ROOT=$1
VERSION=$2
OUTDIR=$3
shift 3

BASE=
ISO=
CHANNEL=stable
NOTES=
REPO=qiliangkeji/aqua-de

while [ $# -gt 0 ]; do
  case "$1" in
    --base) BASE=${2:-}; shift 2 ;;
    --iso) ISO=${2:-}; shift 2 ;;
    --channel) CHANNEL=${2:-stable}; shift 2 ;;
    --notes) NOTES=${2:-}; shift 2 ;;
    --repo) REPO=${2:-}; shift 2 ;;
    *) die "不认识的参数：$1" ;;
  esac
done

command -v gh >/dev/null || die "没有 gh（GitHub CLI）：https://cli.github.com/"
gh auth status >/dev/null 2>&1 || die "gh 还没登录：先跑 gh auth login"

HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

# 打包参数原样转交给 make-update-bundle.sh：那样「打包」只有一份实现，
# 这里只管发布。
set -- "$ROOT" "$VERSION" "$OUTDIR" --channel "$CHANNEL"
if [ -n "$BASE" ]; then set -- "$@" --base "$BASE"; fi
if [ -n "$ISO" ]; then set -- "$@" --iso "$ISO"; fi
if [ -n "$NOTES" ]; then set -- "$@" --notes "$NOTES"; fi
bash "$HERE/make-update-bundle.sh" "$@"

BUNDLE="$OUTDIR/rootfs-$VERSION.tar.gz"
MANIFEST="$OUTDIR/update-$VERSION.txt"
[ -f "$BUNDLE" ] || die "没找到更新包：$BUNDLE"
[ -f "$MANIFEST" ] || die "没找到清单：$MANIFEST"

# 固定的资产名，客户端靠它做「永远指向最新版」的地址。
ASSET_MANIFEST="$OUTDIR/update.txt"
cp -f "$MANIFEST" "$ASSET_MANIFEST"

TAG="v$VERSION"
TITLE="Aqua DE $VERSION"
if [ -n "$NOTES" ]; then BODY=$NOTES; else BODY=$TAG; fi

set -- "$ASSET_MANIFEST" "$BUNDLE"
if [ -n "$ISO" ] && [ -f "$ISO" ]; then set -- "$@" "$ISO"; fi

if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
  # 同一版重发（版本号没变、内容改了）：覆盖同名资产，别让 GitHub 报 422。
  echo "  更新已有 release：$TAG"
  gh release upload "$TAG" --repo "$REPO" --clobber "$@"
else
  if [ "$CHANNEL" = beta ]; then
    gh release create "$TAG" --repo "$REPO" --title "$TITLE" --notes "$BODY" --prerelease "$@"
  else
    gh release create "$TAG" --repo "$REPO" --title "$TITLE" --notes "$BODY" "$@"
  fi
fi

LATEST_URL="https://github.com/$REPO/releases/latest/download/update.txt"
echo
echo "发布完成：$TAG（$REPO）"
echo "  清单（latest，写进 update.conf 的 manifest_url）："
echo "    $LATEST_URL"
if [ "$CHANNEL" = beta ]; then
  echo "  这是 prerelease：latest 不指向它，测试版客户端用固定 tag 地址："
  echo "    https://github.com/$REPO/releases/download/$TAG/update.txt"
fi
echo "  国内加速：mirror=https://ghfast.top/（客户端把前缀拼在前面取文件）"
