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
  - `--stdio` spawns exactly the command line the caller provides to run the MCP `initialize` / `tools/list` handshake. Never pass untrusted command strings. A wall-clock deadline (`--timeout-secs`, default 15s) terminates unresponsive child processes. A single stdout message is capped at 64 MiB. The child's stderr is drained continuously (the first 4 KiB are kept for diagnostics). Server stderr and HTTP error bodies are printed with control characters escaped and every line prefixed with `| `, so a server cannot inject terminal escape sequences or GitHub Actions workflow commands into the log.
  - The child inherits the caller's environment. In the GitHub Action, the PR-comment token is only present when `comment: true` and is removed from the environment of `mcp-vol` and of the audited server.
  - `compose --mcp-config <file>` launches **every** `command` in that client config and contacts every `url` (also stated in `mcp-vol compose --help`). Treat it like running the config yourself and do not point it at a config from an untrusted repository.
  - `--http` sends JSON-RPC requests only to the caller-supplied URL, with bounded read/write timeouts and a 64 MiB response cap. Plain `http://` uses `std::net::TcpStream`; `https://` requires the opt-in `https` feature (pure-Rust `rustls` with bundled Mozilla roots, `--ca-cert` for a private CA). Custom `--header` values are checked for CR/LF injection, client-managed headers cannot be overridden, credentials embedded in URLs are rejected (error messages show the URL with user-info and query string replaced by `***`), a server-sent `Mcp-Session-Id` is only echoed when it is visible ASCII, and a warning is printed when any custom request header (`--header` or `--bearer-token-env`) would travel over plain `http://` to a non-loopback host. `--bearer-token-env` reads the token from an environment variable so it stays out of shell history.
  - `scan` reads source files read-only. Inside the scanned directory it does not follow symbolic links, stops 64 directory levels deep, and skips files over 4 MiB, so a hostile checkout (a `loop -> .` link, a link to `/dev/zero`) cannot hang it or exhaust memory. `fix` is read-only unless `--write` is passed, and then rewrites only the changed tool fields of that one file, through a freshly created temp file (`create_new`) that is renamed into place. `init` only writes `.mcp-vol.json` (and `tests/mcp_vol_gate.rs` with `--rmcp`) in the requested directory.
- **Untrusted catalogs:** schema walking is bounded (recursion depth, `$ref` cycle protection, and a 10,000-node expansion budget), so a hostile `inputSchema` cannot hang `check`, `scan`, or the `mcp-vol mcp` tools.
- **`mcp-vol mcp` server:** exposes 7 read-only, in-memory JSON analysis tools over stdio with no filesystem, subprocess, or network side effects. Messages over 16 MiB are refused, and a panic inside one tool call becomes a JSON-RPC error instead of stopping the server.
- **Tool poisoning and prompt injection (`VOL019`):** `mcp-vol` flags invisible zero-width / BiDi Unicode characters, hidden XML/HTML directives, and coercive routing instructions inside tool descriptions. It is a linter, not a sandbox: a clean report does not prove a server is safe to run.
