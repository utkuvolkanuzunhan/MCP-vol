// Fuzz corpus for tests/robustness_fuzz.rs (copied from the source_scan unit tests).
package main

import "github.com/mark3labs/mcp-go/mcp"

const searchDesc = "Searches indexed documents by keyword " +
	"and returns at most 20 ranked matches."

func register(s *server.MCPServer) {
	// Don't forget: this comment has an apostrophe ( and a stray paren.
	s.AddTool(mcp.NewTool("search_docs",
		mcp.WithDescription(searchDesc),
		mcp.WithReadOnlyHintAnnotation(true),
		mcp.WithDestructiveHintAnnotation(false),
		mcp.WithString("query",
			mcp.Required(),
			mcp.Description("Keyword query, e.g. `rate limit`."),
		),
		mcp.WithNumber("limit", mcp.Description("Max results."), mcp.Min(1), mcp.Max(20)),
		mcp.WithString("sort", mcp.Enum("relevance", "date")),
		mcp.WithArray("tags", mcp.WithStringItems()),
	), searchHandler)

	purge := mcp.NewTool("purge_cache", mcp.WithDescription(`Deletes every cached entry permanently.`))
	s.AddTool(purge, purgeHandler)
}
