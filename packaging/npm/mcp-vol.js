#!/usr/bin/env node
// Thin launcher for the native mcp-vol binary.
//
// npm installs exactly one of the `@vthepro/mcp-vol-<os>-<cpu>` optional dependencies
// (selected by their `os` / `cpu` fields); this script finds it and execs the
// binary with stdio passed straight through, so `npx mcp-vol mcp` works as a
// stdio MCP server. Set MCP_VOL_BINARY to use a binary from somewhere else.
"use strict";

const { spawnSync } = require("child_process");
const path = require("path");

function binaryPath() {
  if (process.env.MCP_VOL_BINARY) {
    return process.env.MCP_VOL_BINARY;
  }
  const pkg = `@vthepro/mcp-vol-${process.platform}-${process.arch}`;
  const exe = process.platform === "win32" ? "mcp-vol.exe" : "mcp-vol";
  try {
    return require.resolve(`${pkg}/bin/${exe}`);
  } catch (_) {
    process.stderr.write(
      `mcp-vol: no prebuilt binary for ${process.platform}-${process.arch} ` +
        `(package ${pkg} is not installed).\n` +
        "If you installed with --no-optional / --omit=optional, reinstall without it.\n" +
        "Other platforms: `cargo binstall mcp-vol-cli` or `cargo install mcp-vol-cli`.\n" +
        "Supported: linux-x64, linux-arm64, darwin-x64, darwin-arm64, win32-x64.\n",
    );
    process.exit(1);
  }
}

const result = spawnSync(binaryPath(), process.argv.slice(2), {
  stdio: "inherit",
  windowsHide: true,
});

if (result.error) {
  process.stderr.write(`mcp-vol: failed to start ${path.basename(binaryPath())}: ${result.error.message}\n`);
  process.exit(1);
}
if (result.signal) {
  process.kill(process.pid, result.signal);
}
process.exit(result.status === null ? 1 : result.status);
