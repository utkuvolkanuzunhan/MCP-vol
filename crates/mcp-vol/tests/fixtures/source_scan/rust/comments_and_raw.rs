// Regression fixture: Rust comments, raw strings and lifetimes (scanner audit 2026-11-30).

const SEARCH_DESC: &str = "Searches the index.";

struct Query<'a> {
    /// Free-text search query.
    pub query: &'a str,
}

// Retired tool, kept for reference:
// #[tool(description = "Old search that no longer exists.")]
// fn old_search() {}

/* Block comment with a nested /* comment */ and a retired tool:
#[tool(description = "Another retired tool.")]
fn ghost_tool() {}
*/

impl Server {
    #[tool(
        description = r#"Searches documents by "query" and returns up to 20 [ranked] hits."#,
        annotations(read_only_hint = true)
    )]
    async fn search_docs<'a>(&self, Parameters(q): Parameters<Query<'a>>) -> String {
        let _sep = '"';
        let _help = "Register tools with Tool::new( or #[tool(";
        todo!()
    }

    #[tool(description = SEARCH_DESC)]
    async fn search_const(&self) -> String {
        todo!()
    }

    #[tool(
        description = "Deletes one document by id. \
                       Cannot be undone."
    )]
    async fn delete_doc(&self) -> String {
        todo!()
    }
}

fn list() -> Vec<Tool> {
    vec![Tool::new("raw_tool", r##"Reads a "quoted, raw" description, with commas."##, json!({"type": "object"}))]
}
