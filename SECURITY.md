# Security Policy

## Scope & Threat Model

- **`mcp-vol` library (`crates/mcp-vol`):** Purely local, deterministic in-memory analysis over JSON/Rust structs (plus read-only local source file traversal when the caller explicitly invokes `scan_path`). Performs **no network I/O and no subprocess execution**.
- **`mcp-vol` CLI (`--stdio`, `--http`, `compose --mcp-config`, `scan`, `fix --write`, `init`):**
  - `--stdio` spawns the exact command line explicitly provided by the caller to run the MCP `initialize` / `tools/list` handshake; never pass untrusted command strings. A hard wall-clock deadline (`--timeout-secs`, default 15s) terminates unresponsive child processes. The child's stderr is drained continuously (first 4 KiB kept for diagnostics).
  - `compose --mcp-config <file>` launches **every** `command` listed in that client config (and contacts every `url`). Treat it like running the config yourself: do not point it at a config from an untrusted repository.
  - `--http` sends JSON-RPC requests over `std::net::TcpStream` to the caller-supplied URL with per-read/write timeouts and a 64 MiB response cap. `https://` requires the opt-in `https` feature (`rustls` with bundled Mozilla roots, optional `--ca-cert`). Auth headers come from `--header` / `--bearer-token-env` (the token is read from an environment variable, never from argv); header values are validated against CR/LF injection, client-managed headers cannot be overridden, URL-embedded credentials are rejected, and a warning is printed before sending `Authorization` over plain `http://` to a non-loopback host.
  - `scan` reads source files read-only; `fix` is read-only unless `--write` is explicitly passed, in which case only the changed tool fields of that one file are rewritten; `init` only writes `.mcp-vol.json` (and `tests/mcp_vol_gate.rs` with `--rmcp`) in the requested directory.
- **Untrusted catalogs:** schema walking is bounded (recursion depth, `$ref` cycle protection, and a 10,000-node expansion budget), so a hostile `inputSchema` cannot hang `check`, `scan`, or the `mcp-vol mcp` tools.
- **`mcp-vol mcp` server:** Exposes 7 read-only, in-memory JSON analysis tools over stdio with no filesystem, subprocess, or network side effects.
- **Tool-poisoning / prompt-injection hygiene (`VOL019`):** `mcp-vol` flags invisible zero-width/BiDi Unicode characters, hidden XML/HTML directives, and coercive routing overrides embedded in MCP tool descriptions, hard-capping `behavioral_transparency` to `1.0`.

## Reporting a Vulnerability

If you discover a security issue (for example, a parser panic/DoS on untrusted JSON schemas, source scanner hang, or transport bug in the stdio/HTTP client), please report it privately via GitHub Security Advisories on this repository rather than opening a public issue.
