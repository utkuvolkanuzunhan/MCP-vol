# Security Policy

## Scope & Threat Model

- **`mcp-vol` library (`crates/mcp-vol`):** Purely local, deterministic in-memory analysis over JSON/Rust structs (plus read-only local source file traversal when the caller explicitly invokes `scan_path`). Performs **no network I/O and no subprocess execution**.
- **`mcp-vol` CLI (`--stdio`, `--http`, `scan`, `fix --write`, `init`):**
  - `--stdio` spawns the exact command line explicitly provided by the caller to run the MCP `initialize` / `tools/list` handshake; never pass untrusted command strings. A hard wall-clock deadline (`--timeout-secs`, default 15s) terminates unresponsive child processes.
  - `--http` performs plain `http://` JSON-RPC requests over `std::net::TcpStream` strictly to the caller-supplied local endpoint URL with bounded read/write timeouts.
  - `scan` reads source files read-only; `fix` is read-only unless `--write` is explicitly passed; `init` only writes `.mcp-vol.json` (and `tests/mcp_vol_gate.rs` with `--rmcp`) in the requested directory.
- **`mcp-vol mcp` server:** Exposes 7 read-only, in-memory JSON analysis tools over stdio with no filesystem, subprocess, or network side effects.
- **Tool-poisoning / prompt-injection hygiene (`VOL019`):** `mcp-vol` flags invisible zero-width/BiDi Unicode characters, hidden XML/HTML directives, and coercive routing overrides embedded in MCP tool descriptions, hard-capping `behavioral_transparency` to `1.0`.

## Reporting a Vulnerability

If you discover a security issue (for example, a parser panic/DoS on untrusted JSON schemas, source scanner hang, or transport bug in the stdio/HTTP client), please report it privately via GitHub Security Advisories on this repository rather than opening a public issue.
