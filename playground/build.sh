#!/usr/bin/env bash
# Assembles the static playground into ./_site (or $1): page assets, the wasm auditor,
# and the official MCP reference-server catalogs used as one-click examples.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/_site}"

rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true

# Size-optimized build without touching the workspace release profile used by the CLI.
CARGO_PROFILE_RELEASE_OPT_LEVEL=s \
CARGO_PROFILE_RELEASE_LTO=true \
CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
CARGO_PROFILE_RELEASE_STRIP=true \
CARGO_PROFILE_RELEASE_PANIC=abort \
  cargo build --manifest-path "$root/Cargo.toml" -p mcp-vol-wasm \
    --target wasm32-unknown-unknown --release

rm -rf "$out"
mkdir -p "$out/catalogs"
cp "$root/playground/index.html" "$root/playground/app.js" "$root/playground/style.css" "$out/"
cp "$root/target/wasm32-unknown-unknown/release/mcp_vol_wasm.wasm" "$out/"
cp "$root"/benchmarks/catalogs/*.json "$out/catalogs/"
cp "$root/benchmarks/NOTICE.md" "$out/catalogs/NOTICE.md"
touch "$out/.nojekyll"

echo "playground built in $out ($(du -h "$out/mcp_vol_wasm.wasm" | cut -f1) wasm)"
