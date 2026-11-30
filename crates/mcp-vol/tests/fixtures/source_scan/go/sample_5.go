// Fuzz corpus for tests/robustness_fuzz.rs (copied from the source_scan unit tests).
package github

type ToolName string

const ListAlerts ToolName = "list_alerts"

func ListAlertsTool(t translations.TranslationHelperFunc) inventory.ServerTool {
	schema := &jsonschema.Schema{
		Type: "object",
		Properties: map[string]*jsonschema.Schema{
			"owner": {Type: "string", Description: "Repository owner."},
			"state": {
				Type:        "string",
				Description: "Alert state filter.",
				Enum:        []any{"open", "fixed"},
				Default:     json.RawMessage(`"open"`),
			},
			"per_page": {Type: "integer", Minimum: jsonschema.Ptr(1.0), Maximum: jsonschema.Ptr(100.0)},
			"dynamic": {Type: "string", Enum: buildEnum()},
		},
		Required: []string{"owner"},
	}
	return NewTool(
		mcp.Tool{
			Name:        string(ListAlerts),
			Description: t("TOOL_LIST_ALERTS_DESCRIPTION", "Lists code scanning alerts for a repository, newest first."),
			Annotations: &mcp.ToolAnnotations{Title: t("TOOL_LIST_ALERTS_TITLE", "List alerts"), ReadOnlyHint: true},
			InputSchema: schema,
		},
		handler,
	)
}
