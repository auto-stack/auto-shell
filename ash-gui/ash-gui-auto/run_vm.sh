#!/usr/bin/env bash
# run_vm.sh — ash-gui ACE/AV 桌面模式（`auto run -r av` 装载
# 外部后端 ash-server 的 cdylib,pac.at back.project 链接契约)。见 run_vm.ps1 注释。
set -e
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
BACKEND_DIR="$(cd "$SCRIPT_DIR/.." && pwd)/ash-server"
AUTO_BIN="${AUTO_BIN:-auto}"

case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) lib=ash_server.dll ;;
    Darwin) lib=libash_server.dylib ;;
    *) lib=libash_server.so ;;
esac
if [ ! -f "$BACKEND_DIR/target/debug/$lib" ]; then
    echo "ash-server cdylib is missing: $BACKEND_DIR/target/debug/$lib. Run cargo build --locked in $BACKEND_DIR." >&2
    exit 1
fi

if ! AUTO_BIN_PATH="$(command -v "$AUTO_BIN")"; then
    echo "AutoMan executable not found ($AUTO_BIN). Install the SDK or set AUTO_BIN." >&2
    exit 1
fi
case "$AUTO_BIN_PATH" in
    /* | [A-Za-z]:/*) ;;
    */*) AUTO_BIN_PATH="$PWD/$AUTO_BIN_PATH" ;;
esac

cd "$SCRIPT_DIR"
exec "$AUTO_BIN_PATH" run -r av "$@"
