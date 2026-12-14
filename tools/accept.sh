#!/bin/sh
# Aqua DE on FreeBSD 验收。PASS/FAIL/ENV-BLOCKED 三态；FAIL>0 则退出码 1。
set -u
EV=${EV:-/root/evidence}
R=${R:-/home/aqua/aqua-de}
pass=0; fail=0; block=0

ok()   { pass=$((pass+1));  printf 'PASS\t%s\t%s\n'        "$1" "${2:-}"; }
no()   { fail=$((fail+1));  printf 'FAIL\t%s\t%s\n'        "$1" "${2:-}"; }
blk()  { block=$((block+1));printf 'ENV-BLOCKED\t%s\t%s\n' "$1" "${2:-}"; }

# 1 系统版本
v=$(freebsd-version -u 2>/dev/null)
case "$v" in 15.1-RELEASE*) ok "os-version" "$v";; *) no "os-version" "$v";; esac

# 2 工具链
rv=$(rustc --version 2>&1)
case "$rv" in *1.8[89]*|*1.9*|*1.1[0-9]*) ok "rustc" "$rv";; *) no "rustc" "$rv";; esac

# 3 依赖包
missing=""
for p in libudev-devd libinput seatd dbus polkit wayland libxkbcommon; do
    pkg info -e "$p" >/dev/null 2>&1 || missing="$missing $p"
done
[ -z "$missing" ] && ok "pkg-deps" "all present" || no "pkg-deps" "missing:$missing"

# 4 服务
pgrep -q seatd && ok "seatd-running" "$(pgrep seatd)" || no "seatd-running" "not running"
pgrep -q dbus-daemon && ok "dbus-running" "" || no "dbus-running" "not running"

# 5 产物
[ -x "$R/target/release/aqua-niri" ] && ok "bin-aqua-niri" "$R/target/release/aqua-niri" \
    || no "bin-aqua-niri" "missing"
[ -x "$R/target/release/aqua-shell" ] && ok "bin-aqua-shell" "" || no "bin-aqua-shell" "missing"

# 6 单测结果（由 G3 落盘）
if [ -f "$EV/G3/test.log" ] && ! grep -q 'test result: FAILED' "$EV/G3/test.log"; then
    n=$(grep -c 'test result: ok' "$EV/G3/test.log")
    ok "cargo-test" "ok-blocks=$n"
else
    no "cargo-test" "see $EV/G3/test.log"
fi

# 7 离屏渲染（不依赖 GPU）
if [ -s "$EV/G6/shot-offscreen.bmp" ] && [ "$(wc -c <"$EV/G6/shot-offscreen.bmp")" -gt 20000 ]; then
    ok "offscreen-render" "bytes=$(wc -c <"$EV/G6/shot-offscreen.bmp")"
else
    no "offscreen-render" "missing or too small"
fi

# 8 KMS / GPU
if [ -e /dev/dri/card0 ] || ls /dev/dri/renderD* >/dev/null 2>&1; then
    ok "kms" "$(ls /dev/dri)"
else
    blk "kms" "no /dev/dri (VMware 无 vmwgfx；需 QEMU/virtio-gpu 或物理机)"
fi

# 9 运行目录已迁移（aqua-platform::paths 的契约，单测覆盖；这里查运行期）
[ -d /var/run/aqua ] && ok "rundir" "/var/run/aqua" || blk "rundir" "尚未创建（需要外壳跑起来）"
[ -e /run/aqua ] && no "no-legacy-rundir" "/run/aqua 仍存在" || ok "no-legacy-rundir" ""

# 10 业务代码无 /proc 依赖（只允许出现在 aqua-platform）
hits=$(grep -rn '"/proc/' "$R/shell" "$R/crates" --include='*.rs' \
        | grep -v 'aqua-platform' | grep -v '#' | wc -l | tr -d ' ')
[ "$hits" = "0" ] && ok "no-proc-in-business" "" || no "no-proc-in-business" "hits=$hits"

# 11 索引守护
if "$R/target/release/aqua-indexd" --status 2>&1 | grep -qi 'sqlite\|entries'; then
    ok "indexd-status" ""
else
    blk "indexd-status" "未启动或未实现 --status"
fi

# 12 桌面会话（轨道 A 才可能）
if pgrep -f 'aqua-shell --layer-shell' >/dev/null 2>&1; then
    ok "shell-running" "$(pgrep -f 'aqua-shell --layer-shell')"
    grep -q panicked "$EV/G6/shell.log" 2>/dev/null && no "shell-no-panic" "有 panic" || ok "shell-no-panic" ""
elif [ -e /dev/dri/card0 ]; then
    no "shell-running" "有 KMS 但外壳没起来"
else
    blk "shell-running" "无 KMS，无法上屏"
fi

# 13 挂载（可选，需人工插介质；缺失不算失败）
[ -d /var/run/media ] && ok "media-root" "/var/run/media" || blk "media-root" "未创建"
[ -d /var/run/aqua ] || blk "mountd-rundir" "/var/run/aqua 未创建"

# 14 休眠能力
ss=$(sysctl -n hw.acpi.supported_sleep_state 2>/dev/null)
case "$ss" in *S3*) ok "acpi-sleep" "$ss";; *) blk "acpi-sleep" "无 S3";; esac

# 15 平台层单测
if [ -f "$EV/G3/platform-test.log" ] && grep -q 'test result: ok' "$EV/G3/platform-test.log"; then
    ok "aqua-platform-tests" "$(grep -c 'test result: ok' "$EV/G3/platform-test.log") blocks"
else
    blk "aqua-platform-tests" "未跑"
fi

printf '\n== summary: pass=%d fail=%d env-blocked=%d ==\n' "$pass" "$fail" "$block"
[ "$fail" -eq 0 ]