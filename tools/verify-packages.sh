# 用法：
#   tools/verify-packages.sh                 # 检查当前系统 apt 源
#   AQUA_DEBIAN_SNAPSHOT=20240101T000000Z tools/verify-packages.sh
# 只做只读检查：apt-cache show 每个包，不安装。CI 里跑在 debian:bookworm
# 容器里；本地构建机也可以先跑它，避免 debootstrap 到一半才发现包名写错。
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
LIST=${1:-$ROOT/tools/packages.txt}

if ! command -v apt-cache >/dev/null 2>&1; then
    echo "verify-packages: 需要 apt-cache（Debian/Ubuntu）" >&2
    exit 2
fi
if [ ! -r "$LIST" ]; then
    echo "verify-packages: 读不到 $LIST" >&2
    exit 2
fi

missing=0
checked=0
declare -A seen=()

while IFS= read -r line || [ -n "$line" ]; do
    line=${line%$'\r'}
    line=${line%%#*}
    line=$(printf '%s' "$line" | tr -d '[:space:]')
    [ -n "$line" ] || continue

    if [ -n "${seen[$line]:-}" ]; then
        echo "重复: $line"
        missing=$((missing + 1))
        continue
    fi
    seen[$line]=1

    # Debian 的虚拟包（Provides）也会出现在 apt-cache show 里；只认
    # `Package: name` 这一行，避免把“被提供”误当成“可安装”。
    if apt-cache show "$line" 2>/dev/null | grep -qx "Package: $line"; then
        checked=$((checked + 1))
    else
        echo "缺失: $line"
        missing=$((missing + 1))
    fi
done <"$LIST"

echo "verify-packages: 已检查 $checked 个包，问题 $missing 个"
[ "$missing" -eq 0 ] || exit 1
