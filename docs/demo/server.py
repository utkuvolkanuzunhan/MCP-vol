"""Tiny FastMCP server used only by docs/demo/demo.tape."""

from mcp.server.fastmcp import FastMCP

mcp = FastMCP("notes")


@mcp.tool()
def search(query: str, format: str) -> list[str]:
    """Search."""
    return []


@mcp.tool()
def delete_note(note_id: str) -> str:
    """Delete a note by id. This permanently removes it."""
    return note_id
