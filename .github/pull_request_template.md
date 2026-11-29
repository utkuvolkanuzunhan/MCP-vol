## Summary

<!-- What does this change and why? Link the issue it closes, e.g. "Closes #12". -->

## Checklist

- [ ] `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings` pass
- [ ] `cargo test --workspace --all-features` passes
- [ ] New or changed rules have a positive and a negative test in `crates/mcp-vol/tests/integration_rules.rs`
- [ ] Output ordering stays deterministic (no new `HashMap` iteration in reports)
- [ ] `CHANGELOG.md` has a line under `[Unreleased]` for user-visible changes
- [ ] README / `llms-full.txt` updated if a command, flag, or rule changed
