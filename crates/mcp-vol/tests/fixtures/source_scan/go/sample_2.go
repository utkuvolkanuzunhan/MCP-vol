// Fuzz corpus for tests/robustness_fuzz.rs (copied from the source_scan unit tests).
package main

type CreateIssueArgs struct {
	Repo   string   `json:"repo" jsonschema:"required,description=Repository in owner/name form"`
	Labels []string `json:"labels,omitempty" jsonschema:"description=Labels to apply\, optional"`
	secret string
}

var createTool = mcp.NewTool("create_issue",
	mcp.WithDescription("Creates a GitHub issue and returns its URL."),
	mcp.WithInputSchema[CreateIssueArgs](),
	mcp.WithoutDefaultAnnotations(),
)

var rawTool = mcp.NewToolWithRawSchema("echo", "Echoes text back unchanged.",
	json.RawMessage(`{"type":"object","properties":{"text":{"type":"string","description":"Text to echo."}},"required":["text"]}`))
