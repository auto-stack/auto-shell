#!/usr/bin/env bash
# run_vm.sh — ash-gui ACE/AV 桌面模式（`auto run -r av` 装载
# 外部后端 ash-server 的 cdylib,pac.at back.project 链接契约)。见 run_vm.ps1 注释。
set -e
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
BACKEND_DIR="$(cd "$SCRIPT_DIR/.." && pwd)/ash-server"
AUTO_BIN="${AUTO_BIN:-auto}"

# 后端 cdylib 缺失则构建(merged 装载需要)
if [ ! -f "$BACKEND_DIR/target/debug/ash_server.dll" ] && [ ! -f "$BACKEND_DIR/target/debug/libash_server.so" ]; then
    echo "building ash-server cdylib (requires auto-lang master build first)..."
    (cd "$BACKEND_DIR" && cargo build)
fi

if ! AUTO_BIN_PATH="$(command -v "$AUTO_BIN")"; then
    echo "AutoMan executable not found ($AUTO_BIN). Install the SDK or set AUTO_BIN." >&2
    exit 1
fi
if [[ "$AUTO_BIN_PATH" == ./* || "$AUTO_BIN_PATH" == ../* ]]; then
    AUTO_BIN_PATH="$PWD/$AUTO_BIN_PATH"
fi

cd "$SCRIPT_DIR"
exec "$AUTO_BIN_PATH" run -r av "$@"
