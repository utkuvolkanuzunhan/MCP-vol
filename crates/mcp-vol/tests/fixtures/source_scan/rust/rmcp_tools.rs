// Fuzz corpus for tests/robustness_fuzz.rs (copied from the source_scan unit tests).

struct IssueQuery {
    /// Target repository in owner/name format.
    pub repo: String,
    pub limit: Option<usize>,
}

#[tool(
    description = "Lists open GitHub issues for a repository, capped at 50 results.",
    annotations(read_only_hint = true, destructive_hint = false)
)]
async fn list_issues(Parameters(args): Parameters<IssueQuery>) -> String {
    todo!()
}
