#!/bin/sh
# 构建机上的一条命令：编译 + 跑测试 + 出 release 二进制。
#
# 为什么要有它：aqua-builder 的 ssh 登录环境 **PATH 是空的**，每轮都要手敲
#   export CARGO_HOME=/build/cargo RUSTUP_HOME=/build/rustup
#   PATH=/build/cargo/bin:... CARGO_TARGET_DIR=/build/tgt-mine
# 少一个就 `cargo: command not found` 或 `linker cc not found`（曾踩过）。
# 路径和参数固定在这里，别再靠记忆。
#
# 用法（在构建机上）：
#   sh tools/build_test.sh # 全量：shell + niri 单测 + release 构建
#   sh tools/build_test.sh --quick # 只跑 shell 单测
#
# 第六十二轮起 已修（`iced_renderer` + `iced_vello_cpu` 的 x11/wayland
# 显式打开），全量模式顺带跑 `aqua-layer` 的 63 条单测 + 7 条集成测试，
# 也就同时编了 `examples/ui.rs`（它以前是编不过的那一个）。
# `wayland.rs` 的 Linux 编译仍由 `cargo build -p aqua-shell` 覆盖。
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
export CARGO_HOME=${CARGO_HOME:-/build/cargo}
export RUSTUP_HOME=${RUSTUP_HOME:-/build/rustup}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/build/tgt-mine}
export PATH=/build/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

cd "$ROOT"

echo "== aqua-shell 单测 =="
cargo test --release -p aqua-shell --bin aqua-shell -- --test-threads=1 2>&1 | tail -4

if [ "${1:-}" != "--quick" ]; then
    echo "== aqua-niri 单测 =="
    cargo test --release -p aqua-niri --lib -- --test-threads=1 2>&1 | tail -4

    echo "== aqua-layer 单测 + 集成（含 examples 编译）=="
    cargo test -p aqua-layer 2>&1 | grep -E 'test result|error' | tail -4
fi

echo "== release 构建 =="
cargo build --release -p aqua-shell 2>&1 | tail -3
ls -l "$CARGO_TARGET_DIR/release/aqua-shell"
md5sum "$CARGO_TARGET_DIR/release/aqua-shell"
