# Security Policy

## Supported versions

Security fixes go into the latest released minor version. Please upgrade to the newest release before reporting.

| Version | Supported |
|---|---|
| latest `0.x` release | yes |
| older releases | no |

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Report them privately through [GitHub Security Advisories](https://github.com/utkuvolkanuzunhan/MCP-vol/security/advisories/new) on this repository.

Include the `mcp-vol` version, the command or API call, and the smallest input that reproduces the problem. Examples of what counts: a panic or hang on untrusted JSON schemas or source files, a way to make `--stdio` run something other than the given command, header or request smuggling in the `--http` client, or a path traversal in `fix --write` / `init`.

This is a volunteer-maintained project. Reports are acknowledged on a best-effort basis, usually within a week, and fixes are coordinated with the reporter before disclosure.

## Scope and threat model

- **`mcp-vol` library (`crates/mcp-vol`):** local, deterministic, in-memory analysis of JSON and Rust structs, plus read-only source file traversal when the caller explicitly calls `scan_path`. It performs **no network I/O and no subprocess execution**.
- **`mcp-vol` CLI:**
  - `--stdio` spawns exactly the command line the caller provides to run the MCP `initialize` / `tools/list` handshake. Never pass untrusted command strings. A wall-clock deadline (`--timeout-secs`, default 15s) terminates unresponsive child processes. The child's stderr is drained continuously (the first 4 KiB are kept for diagnostics).
  - `compose --mcp-config <file>` launches **every** `command` in that client config and contacts every `url`. Treat it like running the config yourself and do not point it at a config from an untrusted repository.
  - `--http` sends JSON-RPC requests only to the caller-supplied URL, with bounded read/write timeouts and a 64 MiB response cap. Plain `http://` uses `std::net::TcpStream`; `https://` requires the opt-in `https` feature (pure-Rust `rustls` with bundled Mozilla roots, `--ca-cert` for a private CA). Custom `--header` values are checked for CR/LF injection, client-managed headers cannot be overridden, credentials embedded in URLs are rejected, and a warning is printed when any custom request header (`--header` or `--bearer-token-env`) would travel over plain `http://` to a non-loopback host. `--bearer-token-env` reads the token from an environment variable so it stays out of shell history.
  - `scan` reads source files read-only. `fix` is read-only unless `--write` is passed, and then rewrites only the changed tool fields of that one file. `init` only writes `.mcp-vol.json` (and `tests/mcp_vol_gate.rs` with `--rmcp`) in the requested directory.
- **Untrusted catalogs:** schema walking is bounded (recursion depth, `$ref` cycle protection, and a 10,000-node expansion budget), so a hostile `inputSchema` cannot hang `check`, `scan`, or the `mcp-vol mcp` tools.
- **`mcp-vol mcp` server:** exposes 7 read-only, in-memory JSON analysis tools over stdio with no filesystem, subprocess, or network side effects.
- **Tool poisoning and prompt injection (`VOL019`):** `mcp-vol` flags invisible zero-width / BiDi Unicode characters, hidden XML/HTML directives, and coercive routing instructions inside tool descriptions. It is a linter, not a sandbox: a clean report does not prove a server is safe to run.
