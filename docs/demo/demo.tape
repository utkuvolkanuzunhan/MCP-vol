# Terminal demo for the README.
#
# Regenerate from the repository root (needs vhs, ttyd and ffmpeg on PATH):
#   cargo build --release --bin mcp-vol
#   PATH="$PWD/target/release:$PATH" vhs docs/demo/demo.tape
#
# Output: docs/demo/demo.gif

Output docs/demo/demo.gif

Set Shell "bash"
Set FontSize 15
Set Width 1280
Set Height 720
Set Padding 24
Set Theme "Dracula"
Set TypingSpeed 40ms
Set WindowBar Colorful

Hide
Type "export PS1='$ '"
Enter
Type "clear"
Enter
Show

# 1. Static scan of a Python FastMCP server, no build and no LLM call.
Type "sed -n 8,17p docs/demo/server.py"
Enter
Sleep 2.5s

Type "mcp-vol scan docs/demo --format text --max-findings 3"
Enter
Sleep 4s
Type 'echo "exit code: $?  (fails CI)"'
Enter
Sleep 4s

Hide
Type "clear"
Enter
Show

# 2. The same gate against a live stdio MCP server (mcp-vol's own).
Type `mcp-vol check --stdio "mcp-vol mcp" --format text`
Enter
Sleep 2s
Type 'echo "exit code: $?"'
Enter
Sleep 4s
