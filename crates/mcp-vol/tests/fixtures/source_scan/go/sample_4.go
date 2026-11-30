// Fuzz corpus for tests/robustness_fuzz.rs (copied from the source_scan unit tests).
package main
// s.AddTool(mcp.NewTool("old_tool", mcp.WithDescription("Gone.")), h)
/* mcp.AddTool(server, &mcp.Tool{Name: "older"}, h) */
var t = myTool{Name: "not_a_tool"}
var u = server.ServerTool{Handler: h}
