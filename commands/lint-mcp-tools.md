---
description: Lint the MCP tools defined in this repository with mcp-vol and fix what it finds
argument-hint: "[path or live server command]"
---

Audit the MCP tool definitions in this project with mcp-vol. It makes no LLM or network calls.

1. Pick the input:
   - If `$ARGUMENTS` is a path, scan it: `npx -y mcp-vol@0.2 scan $ARGUMENTS --format json --compact --max-findings 20`.
   - If `$ARGUMENTS` looks like a server start command, check it live: `npx -y mcp-vol@0.2 check --stdio "$ARGUMENTS" --format json --compact --max-findings 20`.
   - With no arguments, scan the source folder that holds the MCP server (usually `./src`).
2. Read `findings[]`. Each finding has a stable `code` (`VOL001`-`VOL024`), a `json_pointer`, a `source_location` (`file:line:column` for source scans) and a `fix_hint`.
3. For mechanical rules, show the RFC 6902 patches with `npx -y mcp-vol@0.2 patch ...` before changing anything. For prose and schema findings, edit the tool description or parameter schema at `source_location`, following `fix_hint`.
4. Re-run the same command until there are no `error` findings. Summarize what changed, tool by tool.

Do not change tool behavior, only names, descriptions, annotations and input schemas. If a finding looks wrong, say so and suggest opening an issue at https://github.com/utkuvolkanuzunhan/MCP-vol/issues/new?template=false_positive.yml instead of "fixing" correct code.
