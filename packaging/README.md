# mcp-vol

<!-- mcp-name: io.github.utkuvolkanuzunhan/mcp-vol -->

**Clippy / Ruff for MCP tools.** A zero-LLM, deterministic linter and CI gate for Model Context Protocol tool definitions.
It audits all 16 official MCP reference servers (115 tools) in **36.6 ms**, with **$0 API cost** and the same result on every run.

This package ships the prebuilt native `mcp-vol` binary (Linux x64/arm64, macOS x64/arm64, Windows x64). No Rust toolchain, no runtime dependencies.

```bash
npx mcp-vol check --stdio "npx -y @modelcontextprotocol/server-memory" --format text
uvx mcp-vol scan ./src --format text          # or: pipx run mcp-vol scan ./src
```

- **Catches what makes agents pick the wrong tool:** 24 rules (`VOL001`–`VOL024`) for vague purpose, missing parameter docs, contradictory annotations, broken schemas, hidden Unicode and token bloat.
- **Works on any MCP server:** JSON catalogs, live `stdio` / Streamable HTTP servers (including `https://` with bearer or header auth), or a zero-build source scan of TypeScript (`@modelcontextprotocol/sdk` + Zod), Python (FastMCP), Go and Rust (`rmcp`).
- **Fits CI:** SARIF 2.1.0 with `file:line:column`, exit codes via `--fail-on`, and RFC 6902 auto-fixes for mechanical defects (`mcp-vol fix tools.json --write`).

## Use it as an MCP server

```json
{
  "mcpServers": {
    "mcp-vol": { "command": "npx", "args": ["-y", "mcp-vol", "mcp"] }
  }
}
```

With Python tooling, use `"command": "uvx", "args": ["mcp-vol", "mcp"]` instead.

## Common commands

```bash
mcp-vol scan ./src --format sarif > mcp-vol.sarif          # static scan, no build needed
mcp-vol check tools.json --format text                      # audit a JSON catalog
mcp-vol check --http https://mcp.example.com/mcp --bearer-token-env MCP_TOKEN
mcp-vol compose --mcp-config .mcp.json --format markdown    # multi-server collisions and token share
mcp-vol fix tools.json --min-confidence high --write        # deterministic auto-fix
```

Full documentation, rules and benchmarks: <https://github.com/utkuvolkanuzunhan/MCP-vol>

Licensed under MIT OR Apache-2.0.
