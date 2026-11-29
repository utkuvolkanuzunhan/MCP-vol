#!/bin/sh
# Launcher inside the mcp-vol MCPB bundle (macOS and Linux).
#
# MCPB has no per-architecture field, so the bundle carries one binary per
# OS/CPU pair and this script picks the right one. Windows does not use it:
# manifest.json points win32 straight at server/win32-x64/mcp-vol.exe.
set -eu

dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=darwin ;;
  *) echo "mcp-vol: unsupported OS $(uname -s)" >&2; exit 1 ;;
esac

case "$(uname -m)" in
  x86_64 | amd64) cpu=x64 ;;
  arm64 | aarch64) cpu=arm64 ;;
  *) echo "mcp-vol: unsupported CPU $(uname -m)" >&2; exit 1 ;;
esac

bin="$dir/$os-$cpu/mcp-vol"
if [ ! -f "$bin" ]; then
  echo "mcp-vol: this bundle has no $os-$cpu binary" >&2
  exit 1
fi
# Some unzip implementations drop the executable bit.
[ -x "$bin" ] || chmod +x "$bin" 2>/dev/null || true

exec "$bin" "$@"
