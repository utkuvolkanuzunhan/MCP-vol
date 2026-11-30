// Fuzz corpus for tests/robustness_fuzz.rs (copied from the source_scan unit tests).
package main

type GreetInput struct {
	Name     string `json:"name" jsonschema:"the name of the person to greet"`
	Language string `json:"language,omitempty" jsonschema:"BCP 47 language tag, defaults to en"`
}

func SayHi(ctx context.Context, req *mcp.CallToolRequest, input GreetInput) (*mcp.CallToolResult, GreetOutput, error) {
	return nil, GreetOutput{}, nil
}

func main() {
	server := mcp.NewServer(&mcp.Implementation{Name: "greeter"}, nil)
	mcp.AddTool(server, &mcp.Tool{
		Name:        "greet",
		Title:       "Greeter",
		Description: "Says hi to a person by name and returns the greeting text.",
		Annotations: &mcp.ToolAnnotations{ReadOnlyHint: true, OpenWorldHint: jsonschema.Ptr(false)},
	}, SayHi)
	mcp.AddTool(server, &mcp.Tool{Name: "ping", Description: "Checks liveness and returns pong."},
		func(ctx context.Context, req *mcp.CallToolRequest, in struct{}) (*mcp.CallToolResult, any, error) {
			return nil, nil, nil
		})
}
