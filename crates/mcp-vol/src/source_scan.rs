use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::Result;
use crate::model::{Catalog, SourceLocation, ToolHints, ToolSpec, SCHEMA_VERSION};

mod js;
mod py;
mod syntax;

pub use syntax::{check_source_syntax, SyntaxIssue};

/// Source language supported by [`scan_source_str`] and [`scan_path`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum SourceLanguage {
    /// Rust (`rmcp` `#[tool(...)]` attributes and `Tool::new(...)` constructors).
    Rust,
    /// TypeScript / JavaScript (`@modelcontextprotocol/sdk` `.tool(...)`, `.registerTool(...)`, or `tools: [...]`).
    TypeScript,
    /// Python (`FastMCP` / `mcp` `@*.tool(...)` decorated functions with docstrings and `Field(description=...)`).
    Python,
    /// Go (`mark3labs/mcp-go` `mcp.NewTool(...)` functional options and the official
    /// `modelcontextprotocol/go-sdk` `&mcp.Tool{...}` literals with typed input structs).
    Go,
}

impl SourceLanguage {
    /// Infers a supported source language from a file extension, if recognized.
    #[must_use]
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::TypeScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    /// Canonical lowercase label for reporting.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Python => "python",
            Self::Go => "go",
        }
    }
}

/// Output returned by [`scan_path`] summarizing static MCP tool extraction across a codebase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceScanReport {
    /// Report schema version.
    pub schema_version: String,
    /// Number of source files inspected.
    pub files_scanned: usize,
    /// Total MCP tool definitions extracted across all scanned files.
    pub tools_discovered: usize,
    /// Count of discovered tools grouped by source language (`rust`, `typescript`, `python`, `go`).
    pub by_language: BTreeMap<String, usize>,
    /// Extracted tool specifications (each carrying exact [`SourceLocation`]).
    pub tools: Vec<ToolSpec>,
    /// Structural problems (unbalanced brackets, unclosed strings or comments) found in the
    /// scanned files, at most one per file. Tools extracted from such a file may be incomplete
    /// or wrong, and the file would not compile or run as written. JSX/TSX files are not
    /// checked, because their markup text is not code.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub syntax_issues: Vec<SyntaxIssue>,
}

impl SourceScanReport {
    /// Converts the discovered tools into an auditable [`Catalog`].
    #[must_use]
    pub fn to_catalog(&self) -> Catalog {
        Catalog::new(self.tools.clone())
    }

    /// Serializes this scan report as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Serializes this scan report as minified single-line JSON.
    pub fn to_json_compact(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}

/// Recursively scans a source file or directory for static Rust (`rmcp`), TypeScript, Python, and Go
/// MCP tool definitions without compiling or spawning the server.
pub fn scan_path(path: &Path) -> Result<SourceScanReport> {
    let mut files = Vec::new();
    collect_source_files(path, &mut files)?;
    files.sort();

    let mut tools = Vec::new();
    let mut by_language: BTreeMap<String, usize> = BTreeMap::new();
    let mut files_scanned = 0usize;

    let sources: Vec<(std::path::PathBuf, SourceLanguage, String)> = files
        .into_iter()
        .filter_map(|(p, lang)| read_bounded_source(&p).map(|c| (p, lang, c)))
        .collect();
    // TypeScript tools often build schemas from helpers exported by sibling files
    // (`import { SEARCH_TYPES } from "./searchType.js"`): make those bindings visible.
    let mut ts_exports = js::Symbols::default();
    for (_, lang, content) in &sources {
        if *lang == SourceLanguage::TypeScript {
            let _budget = budget::start(content.len());
            ts_exports.merge_global(&js::collect_file_symbols(content));
        }
    }

    let cwd = std::env::current_dir().ok();
    let mut syntax_issues = Vec::new();
    for (file_path, lang, content) in sources {
        files_scanned += 1;
        let display_path = display_path(&file_path, cwd.as_deref());
        let is_markup = file_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tsx") || e.eq_ignore_ascii_case("jsx"));
        if !is_markup {
            syntax_issues.extend(check_source_syntax(&display_path, &content, lang));
        }

        let extracted = if lang == SourceLanguage::TypeScript {
            let _budget = budget::start(content.len());
            js::scan(&display_path, &content, &ts_exports)
        } else {
            scan_source_str(&display_path, &content, lang)
        };
        if !extracted.is_empty() {
            *by_language.entry(lang.as_str().to_string()).or_insert(0) += extracted.len();
            tools.extend(extracted);
        }
    }

    Ok(SourceScanReport {
        schema_version: SCHEMA_VERSION.into(),
        files_scanned,
        tools_discovered: tools.len(),
        by_language,
        tools,
        syntax_issues,
    })
}

/// Reads a UTF-8 source file of at most [`MAX_SOURCE_FILE_BYTES`]; larger, unreadable or
/// non-UTF-8 files are skipped. The read itself is capped too, so a file that grows (or a
/// device posing as a file) cannot exceed the limit between the size check and the read.
fn read_bounded_source(path: &Path) -> Option<String> {
    use std::io::Read;
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_SOURCE_FILE_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    file.take(MAX_SOURCE_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_SOURCE_FILE_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// The path reported in `source_location.file`: the scanned path as the caller gave it,
/// joined with the file's place below it, with `./` segments dropped and `/` separators.
/// Absolute paths under the current working directory are reported relative to it, so
/// `scan /repo/src` and `scan ./src` both report `src/server.ts` and SARIF URIs resolve
/// from the repository root in CI. Absolute paths outside the current working directory
/// stay absolute.
fn display_path(file_path: &Path, cwd: Option<&Path>) -> String {
    use std::borrow::Cow;
    use std::path::Component;

    let effective: Cow<'_, Path> = if file_path.is_absolute() {
        cwd.and_then(|cwd| {
            if let Some(rel) = file_path
                .strip_prefix(cwd)
                .ok()
                .filter(|r| !r.components().any(|c| c == Component::ParentDir))
            {
                Some(Cow::Borrowed(rel))
            } else if let (Ok(canon_file), Ok(canon_cwd)) =
                (fs::canonicalize(file_path), fs::canonicalize(cwd))
            {
                canon_file
                    .strip_prefix(&canon_cwd)
                    .ok()
                    .map(|rel| Cow::Owned(rel.to_path_buf()))
            } else {
                None
            }
        })
        .unwrap_or(Cow::Borrowed(file_path))
    } else {
        Cow::Borrowed(file_path)
    };

    let mut out = String::new();
    for component in effective.components() {
        let part = match component {
            Component::CurDir => continue,
            Component::RootDir => {
                out.push('/');
                continue;
            }
            Component::Prefix(prefix) => {
                out.push_str(&prefix.as_os_str().to_string_lossy());
                continue;
            }
            Component::ParentDir => "..".into(),
            Component::Normal(name) => name.to_string_lossy(),
        };
        if !out.is_empty() && !out.ends_with('/') {
            out.push('/');
        }
        out.push_str(&part);
    }
    out.replace('\\', "/")
}

/// Pure in-memory static extractor for a single Rust, TypeScript, Python, or Go source string.
///
/// ```
/// use mcp_vol::prelude::*;
///
/// let tools = scan_source_str(
///     "src/server.py",
///     "@mcp.tool()\ndef get_status():\n    \"\"\"Reads cluster status and returns JSON.\"\"\"\n    return {}\n",
///     SourceLanguage::Python,
/// );
/// assert_eq!(tools.len(), 1);
/// assert_eq!(tools[0].name, "get_status");
/// ```
#[must_use]
pub fn scan_source_str(file_path: &str, content: &str, language: SourceLanguage) -> Vec<ToolSpec> {
    let _budget = budget::start(content.len());
    match language {
        SourceLanguage::Rust => scan_rust(file_path, content),
        SourceLanguage::TypeScript => scan_typescript(file_path, content),
        SourceLanguage::Python => scan_python(file_path, content),
        SourceLanguage::Go => scan_go(file_path, content),
    }
}

fn collect_source_files(
    path: &Path,
    out: &mut Vec<(std::path::PathBuf, SourceLanguage)>,
) -> Result<()> {
    const SKIP_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        ".venv",
        "venv",
        "__pycache__",
        "dist",
        "build",
        ".next",
        "vendor",
    ];
    if path.is_file() {
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if let Some(lang) = SourceLanguage::from_extension(ext) {
                out.push((path.to_path_buf(), lang));
            }
        }
        return Ok(());
    }
    collect_dir(path, out, 0, SKIP_DIRS)
}

/// Deepest directory level below the scanned root that is still walked.
const MAX_SCAN_DEPTH: usize = 64;
/// Source files larger than this are skipped: no hand-written MCP server file is this big,
/// and an untrusted checkout cannot make `scan` read `/dev/zero`-sized inputs into memory.
const MAX_SOURCE_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Work budget for scanning one file. The extractors search forward for a closing bracket
/// from every candidate opening; a crafted file of thousands of unclosed `server.tool(`,
/// `#[tool(` or `mcp.NewTool(` makes each search run to the end of the file, which is
/// quadratic and stalls a CI job for minutes. Every bracket-search step spends one unit;
/// once the budget (64 steps per byte plus a floor, far above what real servers need) is
/// spent, searches fail fast and the rest of that file yields no further tools.
mod budget {
    use std::cell::Cell;

    thread_local! {
        static LEFT: Cell<u64> = const { Cell::new(u64::MAX) };
    }

    /// Restores the previous (normally unlimited) budget when dropped.
    pub(super) struct Guard(u64);

    impl Drop for Guard {
        fn drop(&mut self) {
            LEFT.with(|l| l.set(self.0));
            super::line_index::clear();
        }
    }

    pub(super) fn start(len: usize) -> Guard {
        let units = (len as u64).saturating_mul(64).saturating_add(4 << 20);
        let previous = LEFT.with(|l| l.replace(units));
        Guard(previous)
    }

    /// Spends one unit; `false` once the budget is gone.
    #[inline]
    pub(super) fn tick() -> bool {
        spend(1)
    }

    /// Spends `units`; `false` (and the budget is gone) if fewer were left.
    #[inline]
    pub(super) fn spend(units: usize) -> bool {
        LEFT.with(|l| {
            let left = l.get();
            match left.checked_sub(units as u64) {
                Some(rest) => {
                    l.set(rest);
                    true
                }
                None => {
                    l.set(0);
                    false
                }
            }
        })
    }
}

fn collect_dir(
    path: &Path,
    out: &mut Vec<(std::path::PathBuf, SourceLanguage)>,
    depth: usize,
    skip_dirs: &[&str],
) -> Result<()> {
    if depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        // `DirEntry::file_type` does not follow symbolic links: a link inside the scanned tree
        // is never walked or read, so `loop -> .` cannot recurse forever and `x.ts -> /dev/zero`
        // cannot be read. Only the root path the caller names may itself be a link.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let p = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if file_type.is_dir() {
            if skip_dirs.contains(&name_str.as_ref()) {
                continue;
            }
            collect_dir(&p, out, depth + 1, skip_dirs)?;
        } else if !file_type.is_file() {
            continue;
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            // Go `_test.go` files only compile under `go test`, so their tools never reach the wire.
            if name_str.ends_with("_test.go") {
                continue;
            }
            if let Some(lang) = SourceLanguage::from_extension(ext) {
                out.push((p, lang));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Rust (`rmcp`) extractor: `#[tool(...)]` + parameter structs + `Tool::new(...)`
// ---------------------------------------------------------------------------

fn scan_rust(file_path: &str, src: &str) -> Vec<ToolSpec> {
    // Comments and string contents blanked, offsets kept: matches are only searched for in
    // real code, so `// #[tool(...)]` or a doc string mentioning `Tool::new(` is no tool,
    // and quotes inside raw strings cannot unbalance the bracket search.
    let masked = mask_rust_comments_and_strings(src);
    let structs = parse_rust_structs(src, &masked);
    let mut tools = Vec::new();

    // Pattern A: `#[tool(...)]` or `#[rmcp::tool(...)]` attributes.
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#' && masked[i..].starts_with("#[") {
            if let Some(attr_end) = find_balanced_unquoted(&masked, i + 1, b'[', b']') {
                let inner = src[i + 2..attr_end].trim();
                let is_tool_attr = inner == "tool"
                    || inner.starts_with("tool(")
                    || inner.starts_with("rmcp::tool(")
                    || inner == "rmcp::tool";
                if is_tool_attr {
                    let attr_body = inner
                        .find('(')
                        .and_then(|open| inner.rfind(')').map(|close| &inner[open + 1..close]))
                        .unwrap_or("");
                    let loc = byte_to_location(file_path, src, i);

                    // Collect doc comments before or after the attribute and locate the `fn` item.
                    let leading_doc = collect_rust_doc_comments_before(src, i);
                    let after_attr = &src[attr_end + 1..];
                    let masked_after = &masked[attr_end + 1..];
                    let (trailing_doc, fn_offset_rel) =
                        collect_rust_doc_and_fn_after(after_attr, masked_after);

                    if let Some(fn_rel) = fn_offset_rel {
                        let fn_start = attr_end + 1 + fn_rel;
                        if let Some((fn_name, params_sig)) =
                            parse_rust_fn_header(&src[fn_start..], &masked[fn_start..])
                        {
                            let explicit_name = match rust_kv_string(attr_body, "name") {
                                RustValue::Literal(name) => Some(name),
                                _ => None,
                            };
                            let name = explicit_name.unwrap_or(fn_name);
                            let mut desc_unresolved = false;
                            let explicit_desc = match rust_kv_string(attr_body, "description") {
                                RustValue::Literal(desc) => Some(desc),
                                RustValue::Unreadable => {
                                    desc_unresolved = true;
                                    None
                                }
                                RustValue::Absent => None,
                            };
                            let combined_doc = if !trailing_doc.is_empty() {
                                Some(trailing_doc)
                            } else if !leading_doc.is_empty() {
                                Some(leading_doc)
                            } else {
                                None
                            };
                            let description = if desc_unresolved {
                                None
                            } else {
                                explicit_desc.or(combined_doc)
                            };

                            let annotations = parse_rust_tool_annotations(attr_body);
                            let input_schema = build_rust_input_schema(&params_sig, &structs);

                            let mut spec = ToolSpec::new(name, description, input_schema)
                                .with_source_location(loc);
                            if desc_unresolved {
                                // e.g. `description = DESC` or `concat!(...)`: present but not
                                // statically readable, so no "missing description" finding.
                                spec = spec.with_unresolved("/description");
                            }
                            if let RustValue::Literal(title) = rust_kv_string(attr_body, "title") {
                                spec = spec.with_title(title);
                            }
                            if let Some(ann) = annotations {
                                spec = spec.with_annotations(ann);
                            }
                            tools.push(spec);
                            i = fn_start + 2;
                            continue;
                        }
                    }
                }
                i = attr_end + 1;
                continue;
            }
        }
        i += 1;
    }

    // Pattern B: `Tool::new("name", "description", ...)`
    let mut search_from = 0usize;
    while let Some(rel) = masked[search_from..].find("Tool::new(") {
        let pos = search_from + rel;
        let open_paren = pos + "Tool::new".len();
        if let Some(close_paren) = find_balanced_unquoted(&masked, open_paren, b'(', b')') {
            // Split on the masked text (commas inside strings are blanked), then read the
            // original text at the same offsets.
            let masked_args = &masked[open_paren + 1..close_paren];
            let args: Vec<&str> = split_top_level_args(masked_args)
                .into_iter()
                .map(|a| {
                    let start =
                        open_paren + 1 + (a.as_ptr() as usize - masked_args.as_ptr() as usize);
                    &src[start..start + a.len()]
                })
                .collect();
            if args.len() >= 2 {
                if let Some(name) = parse_rust_string(args[0].trim()) {
                    let desc_arg = args[1].trim();
                    let desc = parse_rust_string(desc_arg);
                    let desc_unresolved = !desc_arg.is_empty() && desc.is_none();
                    let schema = args
                        .get(2)
                        .and_then(|a| extract_json_object_from_expr(a))
                        .unwrap_or_else(empty_object_schema);
                    let mut spec = ToolSpec::new(name, desc, schema)
                        .with_source_location(byte_to_location(file_path, src, pos));
                    if desc_unresolved {
                        spec = spec.with_unresolved("/description");
                    }
                    tools.push(spec);
                }
            }
            search_from = close_paren + 1;
        } else {
            break;
        }
    }

    tools
}

/// A `key = value` entry of a Rust attribute.
enum RustValue {
    /// No such key.
    Absent,
    /// A string literal (plain, escaped or raw).
    Literal(String),
    /// The key is set, but to something that is not a literal (a `const`, `concat!`, ...).
    Unreadable,
}

fn rust_kv_string(text: &str, key: &str) -> RustValue {
    let masked = mask_rust_comments_and_strings(text);
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find(key) {
        let pos = search + rel;
        let prev_ok = pos == 0
            || !masked.as_bytes()[pos - 1].is_ascii_alphanumeric()
                && masked.as_bytes()[pos - 1] != b'_';
        let end = pos + key.len();
        let next_ok = masked
            .as_bytes()
            .get(end)
            .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
        if prev_ok && next_ok {
            let after = masked[end..].trim_start();
            if after.starts_with('=') && !after.starts_with("==") {
                let rhs_start = masked.len() - after.len() + 1;
                let rhs = text[rhs_start..].trim_start();
                return match parse_rust_string(rhs).or_else(|| parse_rust_concat(rhs)) {
                    Some(value) => RustValue::Literal(value),
                    None => RustValue::Unreadable,
                };
            }
        }
        search = end;
    }
    RustValue::Absent
}

/// Reads `concat!("a", "b", ...)` made only of string literals, so a description split
/// across `concat!` parts is audited like any other (and cannot hide a directive).
fn parse_rust_concat(s: &str) -> Option<String> {
    let rest = s.strip_prefix("concat!")?.trim_start();
    let (open, close) = match rest.as_bytes().first()? {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        b'{' => (b'{', b'}'),
        _ => return None,
    };
    let masked = mask_rust_comments_and_strings(rest);
    let end = find_balanced_unquoted(&masked, 0, open, close)?;
    let mut out = String::new();
    let mut from = 1usize;
    for masked_part in masked[1..end].split(',') {
        let part = rest[from..from + masked_part.len()].trim();
        from += masked_part.len() + 1;
        if part.is_empty() {
            continue;
        }
        // Masking blanks a literal entirely (a raw one keeps its `r`), so a readable part
        // masks to nothing; a const, a nested macro or a number leaves code behind.
        if !matches!(masked_part.trim(), "" | "r") {
            return None;
        }
        out.push_str(&parse_rust_string(part)?);
    }
    Some(out)
}

/// Reads one Rust string literal at the start of `s`: `"..."` with escapes (including a
/// `\` line continuation) or a raw `r"..."` / `r#"..."#` string.
fn parse_rust_string(s: &str) -> Option<String> {
    let s = s.trim_start();
    if let Some(after_r) = s.strip_prefix('r') {
        let hashes = after_r.bytes().take_while(|&b| b == b'#').count();
        let body = after_r[hashes..].strip_prefix('"')?;
        let closing = format!("\"{}", "#".repeat(hashes));
        let end = body.find(&closing)?;
        return Some(body[..end].to_string());
    }
    let mut chars = s.strip_prefix('"')?.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '0' => out.push('\0'),
                '\n' => {
                    while chars.peek().is_some_and(|c| c.is_whitespace()) {
                        chars.next();
                    }
                }
                '\r' if chars.peek() == Some(&'\n') => {
                    chars.next();
                    while chars.peek().is_some_and(|c| c.is_whitespace()) {
                        chars.next();
                    }
                }
                'u' => {
                    if chars.next()? != '{' {
                        return None;
                    }
                    let mut hex = String::new();
                    for h in chars.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                'x' => {
                    let hex: String = [chars.next()?, chars.next()?].iter().collect();
                    out.push(char::from(u8::from_str_radix(&hex, 16).ok()?));
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// Blanks Rust comments (line, doc and nested block) and the contents of string, raw string
/// and char literals with spaces, keeping newlines and every byte offset. Lifetimes (`'a`)
/// are left as they are.
fn mask_rust_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let blank = |out: &mut [u8], from: usize, to: usize| {
        for b in &mut out[from..to.min(bytes.len())] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    };
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let prev_ident = i > 0 && is_ident(bytes[i - 1]);
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = src[i..].find('\n').map_or(bytes.len(), |e| i + e);
            blank(&mut out, i, end);
            i = end;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            let mut depth = 0usize;
            while i < bytes.len() {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            blank(&mut out, start, i);
        } else if (b == b'r' || (b == b'b' && bytes.get(i + 1) == Some(&b'r'))) && !prev_ident && {
            let r = if b == b'b' { i + 1 } else { i };
            let hashes = bytes[r + 1..].iter().take_while(|&&c| c == b'#').count();
            bytes.get(r + 1 + hashes) == Some(&b'"')
        } {
            let r = if b == b'b' { i + 1 } else { i };
            let hashes = bytes[r + 1..].iter().take_while(|&&c| c == b'#').count();
            let body = r + 1 + hashes + 1;
            let closing = format!("\"{}", "#".repeat(hashes));
            let end = src[body..]
                .find(&closing)
                .map_or(bytes.len(), |e| body + e + closing.len());
            blank(&mut out, r + 1, end);
            i = end;
        } else if b == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            blank(&mut out, start, i);
        } else if b == b'\'' {
            // Char literal (`'x'`, `'\n'`, `'\u{1F600}'`) or lifetime (`'a`).
            let close = if bytes.get(i + 1) == Some(&b'\\') {
                src[i + 2..]
                    .char_indices()
                    .skip(1)
                    .take(10)
                    .find(|&(_, c)| c == '\'')
                    .map(|(e, _)| i + 2 + e)
            } else {
                src[i + 1..]
                    .chars()
                    .next()
                    .map(|c| i + 1 + c.len_utf8())
                    .filter(|&e| bytes.get(e) == Some(&b'\''))
            };
            match close {
                Some(e) => {
                    blank(&mut out, i, e + 1);
                    i = e + 1;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

/// Like [`find_balanced`] for text whose strings are already masked: quote characters
/// (lifetimes, leftover delimiters) are ordinary bytes.
fn find_balanced_unquoted(src: &str, open_idx: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open_idx).copied() != Some(open_ch) {
        return None;
    }
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate().skip(open_idx) {
        if !budget::tick() {
            return None;
        }
        if b == open_ch {
            depth += 1;
        } else if b == close_ch {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
struct RustField {
    name: String,
    rust_type: String,
    description: Option<String>,
    optional: bool,
}

fn parse_rust_structs(src: &str, masked: &str) -> BTreeMap<String, Vec<RustField>> {
    let mut out = BTreeMap::new();
    let masked_bytes = masked.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = masked[search_from..].find("struct ") {
        let pos = search_from + rel;
        let prev_ok = pos == 0 || {
            let b = masked_bytes[pos - 1];
            !b.is_ascii_alphanumeric() && b != b'_'
        };
        if !prev_ok {
            search_from = pos + "struct ".len();
            continue;
        }
        let after = &masked[pos + "struct ".len()..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            search_from = pos + "struct ".len();
            continue;
        }
        let rest_start = pos + "struct ".len() + name.len();
        let rest = &masked[rest_start..];
        let Some(brace_rel) = rest.find('{') else {
            search_from = rest_start;
            continue;
        };
        // Skip tuple/unit structs if a `;` precedes `{`.
        if rest[..brace_rel].contains(';') {
            search_from = rest_start;
            continue;
        }
        let brace_pos = rest_start + brace_rel;
        let Some(brace_end) = find_balanced_unquoted(masked, brace_pos, b'{', b'}') else {
            search_from = brace_pos + 1;
            continue;
        };
        let body = &src[brace_pos + 1..brace_end];
        let fields = parse_rust_struct_fields(body);
        if !fields.is_empty() {
            out.insert(name, fields);
        }
        search_from = brace_end + 1;
    }
    out
}

fn parse_rust_struct_fields(body: &str) -> Vec<RustField> {
    let mut fields = Vec::new();
    let mut pending_docs: Vec<String> = Vec::new();
    let mut pending_schemars_desc: Option<String> = None;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(doc) = line.strip_prefix("///") {
            let trimmed = doc.trim();
            if !trimmed.is_empty() {
                pending_docs.push(trimmed.to_string());
            }
            continue;
        }
        if line.starts_with("#[") {
            if let RustValue::Literal(d) = rust_kv_string(line, "description") {
                pending_schemars_desc = Some(d);
            }
            continue;
        }
        if line.starts_with("//") {
            continue;
        }
        let cleaned = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub(super) "))
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        if let Some((lhs, rhs)) = cleaned.split_once(':') {
            let field_name = lhs.trim().trim_start_matches("r#");
            if !field_name.is_empty() && field_name.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                let ty = rhs
                    .split("//")
                    .next()
                    .unwrap_or(rhs)
                    .trim()
                    .trim_end_matches(',')
                    .trim();
                let optional = ty.starts_with("Option<");
                let desc = pending_schemars_desc.take().or_else(|| {
                    if pending_docs.is_empty() {
                        None
                    } else {
                        Some(pending_docs.join(" "))
                    }
                });
                pending_docs.clear();
                fields.push(RustField {
                    name: field_name.to_string(),
                    rust_type: ty.to_string(),
                    description: desc,
                    optional,
                });
            }
        }
    }
    fields
}

fn build_rust_input_schema(
    params_sig: &str,
    structs: &BTreeMap<String, Vec<RustField>>,
) -> Map<String, Value> {
    let mut props = Map::new();
    let mut required = Vec::new();

    // Check for `Parameters<StructName>` or `Json<StructName>` wrapper.
    for wrapper in ["Parameters<", "Json<"] {
        if let Some(idx) = params_sig.find(wrapper) {
            let after = &params_sig[idx + wrapper.len()..];
            let type_name: String = after
                .trim()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if let Some(fields) = structs.get(&type_name) {
                for f in fields {
                    let mut prop = Map::new();
                    prop.insert("type".into(), json!(rust_type_to_json_type(&f.rust_type)));
                    if let Some(d) = &f.description {
                        prop.insert("description".into(), json!(d));
                    }
                    props.insert(f.name.clone(), Value::Object(prop));
                    if !f.optional {
                        required.push(Value::String(f.name.clone()));
                    }
                }
            }
        }
    }

    let mut root = empty_object_schema();
    if !props.is_empty() {
        root.insert("properties".into(), Value::Object(props));
    }
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    root
}

fn rust_type_to_json_type(ty: &str) -> &'static str {
    let inner = ty
        .strip_prefix("Option<")
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(ty)
        .trim();
    match inner {
        "String" | "&str" | "Cow<str>" => "string",
        other if other.starts_with("&'") && other.ends_with(" str") => "string",
        other if other.starts_with("Cow<") && other.ends_with("str>") => "string",
        "bool" => "boolean",
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" => "integer",
        "f32" | "f64" => "number",
        other if other.starts_with("Vec<") => "array",
        _ => "object",
    }
}

fn parse_rust_tool_annotations(attr_body: &str) -> Option<ToolHints> {
    let read_only = extract_kv_bool(attr_body, "read_only_hint")
        .or_else(|| extract_kv_bool(attr_body, "read_only"));
    let destructive = extract_kv_bool(attr_body, "destructive_hint")
        .or_else(|| extract_kv_bool(attr_body, "destructive"));
    let idempotent = extract_kv_bool(attr_body, "idempotent_hint")
        .or_else(|| extract_kv_bool(attr_body, "idempotent"));
    let open_world = extract_kv_bool(attr_body, "open_world_hint")
        .or_else(|| extract_kv_bool(attr_body, "open_world"));
    let hints = ToolHints {
        title: None,
        read_only_hint: read_only,
        destructive_hint: destructive,
        idempotent_hint: idempotent,
        open_world_hint: open_world,
    };
    if hints.has_any_behavior_hint() {
        Some(hints)
    } else {
        None
    }
}

fn collect_rust_doc_comments_before(src: &str, attr_start: usize) -> String {
    let prefix = &src[..attr_start];
    let mut lines = Vec::new();
    for line in prefix.lines().rev() {
        let trimmed = line.trim();
        if let Some(doc) = trimmed.strip_prefix("///") {
            let clean = doc.trim();
            if !clean.is_empty() {
                lines.push(clean.to_string());
            }
        } else if trimmed.starts_with("#[") || trimmed.is_empty() {
            continue;
        } else {
            break;
        }
    }
    lines.reverse();
    lines.join(" ")
}

fn collect_rust_doc_and_fn_after(after: &str, masked_after: &str) -> (String, Option<usize>) {
    let mut docs = Vec::new();
    let bytes = masked_after.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        if bytes[pos].is_ascii_whitespace() {
            let ws_start = pos;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if let Some(slice) = after.get(ws_start..pos) {
                for raw_line in slice.lines() {
                    if let Some(doc) = raw_line.trim().strip_prefix("///") {
                        let clean = doc.trim();
                        if !clean.is_empty() {
                            docs.push(clean.to_string());
                        }
                    }
                }
            }
            continue;
        }

        if masked_after[pos..].starts_with("#[") {
            match find_balanced_unquoted(masked_after, pos + 1, b'[', b']') {
                Some(end) => {
                    pos = end + 1;
                    continue;
                }
                None => break,
            }
        }

        if let Some(after_pub) = strip_rust_keyword(&masked_after[pos..], "pub") {
            pos = masked_after.len() - after_pub.len();
            let ws = masked_after[pos..].len() - masked_after[pos..].trim_start().len();
            if let Some(end) = find_balanced_unquoted(masked_after, pos + ws, b'(', b')') {
                pos = end + 1;
            }
            continue;
        }

        if let Some(rest) = strip_rust_keyword(&masked_after[pos..], "async")
            .or_else(|| strip_rust_keyword(&masked_after[pos..], "unsafe"))
            .or_else(|| strip_rust_keyword(&masked_after[pos..], "const"))
            .or_else(|| strip_rust_keyword(&masked_after[pos..], "extern"))
        {
            pos = masked_after.len() - rest.len();
            continue;
        }

        if strip_rust_keyword(&masked_after[pos..], "fn").is_some() {
            return (docs.join(" "), Some(pos));
        }

        break;
    }

    (docs.join(" "), None)
}

fn strip_rust_keyword<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(kw)?;
    match rest.as_bytes().first().copied() {
        None => Some(rest),
        Some(b) if !b.is_ascii_alphanumeric() && b != b'_' => Some(rest),
        _ => None,
    }
}

/// `masked` is the same text with comments and strings blanked
/// ([`mask_rust_comments_and_strings`]), so lifetimes (`<'a>`) and generic bounds
/// (`<F: Fn(u8)>`) cannot hide the parameter list.
fn parse_rust_fn_header(from_fn: &str, masked: &str) -> Option<(String, String)> {
    let after_fn = from_fn.strip_prefix("fn ")?;
    let name: String = after_fn
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    let name_end = from_fn.find(name.as_str())? + name.len();
    let mut open = name_end + masked[name_end..].len() - masked[name_end..].trim_start().len();
    if masked.as_bytes().get(open) == Some(&b'<') {
        open = find_balanced_unquoted(masked, open, b'<', b'>')? + 1;
        open += masked[open..].len() - masked[open..].trim_start().len();
    }
    let close = find_balanced_unquoted(masked, open, b'(', b')')?;
    Some((name, from_fn[open + 1..close].to_string()))
}

// ---------------------------------------------------------------------------
// TypeScript / JavaScript (`@modelcontextprotocol/sdk`) extractor
// ---------------------------------------------------------------------------

fn scan_typescript(file_path: &str, src: &str) -> Vec<ToolSpec> {
    js::scan(file_path, src, &js::Symbols::default())
}

// ---------------------------------------------------------------------------
// Python (`FastMCP` / `mcp`) extractor: `@*.tool(...)` + docstrings + typing
// ---------------------------------------------------------------------------

fn scan_python(file_path: &str, src: &str) -> Vec<ToolSpec> {
    py::scan(file_path, src)
}

fn extract_py_bool(text: &str, key: &str) -> Option<bool> {
    let idx = text.find(key)?;
    let rest = text[idx + key.len()..]
        .trim_start()
        .trim_start_matches(['"', '\''])
        .trim_start()
        .trim_start_matches(['=', ':'])
        .trim_start();
    if rest.starts_with("True") || rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("False") || rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Go extractor: `mark3labs/mcp-go` (`mcp.NewTool` + functional options) and the
// official `modelcontextprotocol/go-sdk` (`&mcp.Tool{...}` + typed input structs)
// ---------------------------------------------------------------------------

/// Wire annotations `mcp-go` `NewTool` stamps on every tool unless an option overrides them.
fn mcp_go_default_hints() -> ToolHints {
    ToolHints {
        title: None,
        read_only_hint: Some(false),
        destructive_hint: Some(true),
        idempotent_hint: Some(false),
        open_world_hint: Some(true),
    }
}

#[derive(Debug, Clone)]
struct GoField {
    name: String,
    json_type: Option<&'static str>,
    description: Option<String>,
    required: bool,
    enum_values: Vec<Value>,
}

fn scan_go(file_path: &str, src: &str) -> Vec<ToolSpec> {
    // Comments are blanked byte-for-byte so apostrophes or parentheses inside them cannot
    // derail delimiter matching, while every byte offset still maps onto `src`.
    let masked = mask_go_comments(src);
    let code = masked.as_str();
    // Also blank string contents for *finding* calls: `"use mcp.NewTool( to add"` in a help
    // text is no tool and must not derail the search for the real ones after it.
    let search_view = mask_go_strings(code);
    let search = search_view.as_str();
    let consts = parse_go_string_consts(code);
    let structs = parse_go_structs(code);
    let mut tools = Vec::new();

    // Pattern A: mcp-go `mcp.NewTool(name, opts...)` and `mcp.NewToolWithRawSchema(name, desc, raw)`.
    for ctor in ["NewTool(", "NewToolWithRawSchema("] {
        let mut search_from = 0usize;
        while let Some(rel) = search[search_from..].find(ctor) {
            let pos = search_from + rel;
            let open = pos + ctor.len() - 1;
            if !is_go_ident_boundary(code, pos) {
                search_from = open + 1;
                continue;
            }
            let Some(close) = find_balanced_unquoted(search, open, b'(', b')') else {
                search_from = open + 1;
                continue;
            };
            let args = split_top_level_args_go(&code[open + 1..close]);
            if let Some(name) = args.first().and_then(|a| parse_go_string_expr(a, &consts)) {
                let spec = if ctor == "NewTool(" {
                    build_mcp_go_tool(name, &args[1..], &structs, &consts)
                } else {
                    let desc = args.get(1).and_then(|a| parse_go_string_expr(a, &consts));
                    let desc_unresolved = args.get(1).is_some() && desc.is_none();
                    let schema = args
                        .get(2)
                        .and_then(|a| parse_go_raw_json_schema(a, &consts))
                        .unwrap_or_else(empty_object_schema);
                    let spec = ToolSpec::new(name, desc, schema);
                    if desc_unresolved {
                        spec.with_unresolved("/description")
                    } else {
                        spec
                    }
                };
                let loc = byte_to_location(file_path, src, go_qualified_start(code, pos));
                tools.push(spec.with_source_location(loc));
            }
            search_from = close + 1;
        }
    }

    // Pattern B: go-sdk `mcp.AddTool(server, &mcp.Tool{Name: ..., Description: ...}, handler)`
    // (also plain `mcp.Tool{...}` literals in mcp-go code).
    let mut search_from = 0usize;
    while let Some(rel) = search[search_from..].find("Tool{") {
        let pos = search_from + rel;
        let brace = pos + "Tool".len();
        // Require a package qualifier (`mcp.Tool{`) so `ServerTool{` or `myTool{` never match.
        if pos == 0 || code.as_bytes()[pos - 1] != b'.' {
            search_from = brace + 1;
            continue;
        }
        let Some(end) = find_balanced_unquoted(search, brace, b'{', b'}') else {
            search_from = brace + 1;
            continue;
        };
        let fields = parse_go_composite_fields(&code[brace + 1..end]);
        if let Some(name) = fields
            .get("Name")
            .and_then(|v| parse_go_string_expr(v, &consts))
        {
            let desc_expr = fields.get("Description");
            let desc = desc_expr.and_then(|v| parse_go_string_expr(v, &consts));
            let schema = fields
                .get("InputSchema")
                .and_then(|v| {
                    // `InputSchema: schema` refers to a local `schema := &jsonschema.Schema{...}`.
                    let v = find_go_local_assignment(code, pos, v).unwrap_or(v);
                    parse_go_raw_json_schema(v, &consts).or_else(|| {
                        match go_literal_to_json(v, &consts) {
                            Some(Value::Object(map)) => Some(map),
                            _ => None,
                        }
                    })
                })
                .or_else(|| {
                    go_handler_after_literal(code, end)
                        .and_then(|h| resolve_go_handler_input(code, h))
                        .and_then(|ty| go_struct_schema(ty, &structs))
                })
                .unwrap_or_else(empty_object_schema);
            let desc_unresolved = desc_expr.is_some() && desc.is_none();
            let mut spec = ToolSpec::new(name, desc, schema).with_source_location(
                byte_to_location(file_path, src, go_qualified_start(code, pos)),
            );
            if desc_unresolved {
                spec = spec.with_unresolved("/description");
            }
            if let Some(title) = fields
                .get("Title")
                .and_then(|v| parse_go_string_expr(v, &consts))
            {
                spec = spec.with_title(title);
            }
            if let Some(ann) = fields.get("Annotations") {
                let hints = parse_go_annotation_literal(ann, &consts, true);
                if hints.has_any_behavior_hint() || hints.title.is_some() {
                    spec = spec.with_annotations(hints);
                }
            }
            tools.push(spec);
        }
        search_from = end + 1;
    }

    tools.sort_by_key(|t| t.source_location.as_ref().map(|l| (l.line, l.column)));
    tools
}

fn build_mcp_go_tool(
    name: String,
    opts: &[&str],
    structs: &BTreeMap<String, Vec<GoField>>,
    consts: &BTreeMap<String, String>,
) -> ToolSpec {
    let mut description = None;
    // Set but not statically readable (a function call, an imported constant, ...): reported
    // as unresolved instead of as a missing description.
    let mut desc_unresolved = false;
    let mut title = None;
    let mut hints = mcp_go_default_hints();
    let mut props = Map::new();
    let mut required: Vec<Value> = Vec::new();
    let mut override_schema: Option<Map<String, Value>> = None;

    // Options apply in call order, exactly like `mcp-go` folds them onto the tool.
    for opt in opts {
        let Some((func, type_arg, inner)) = go_call_parts(opt) else {
            continue;
        };
        match func {
            "WithDescription" => {
                description = parse_go_string_expr(inner, consts);
                desc_unresolved = description.is_none();
            }
            "WithToolTitle" => title = parse_go_string_expr(inner, consts),
            "WithTitleAnnotation" => hints.title = parse_go_string_expr(inner, consts),
            "WithReadOnlyHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.read_only_hint = Some(v);
                }
            }
            "WithDestructiveHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.destructive_hint = Some(v);
                }
            }
            "WithIdempotentHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.idempotent_hint = Some(v);
                }
            }
            "WithOpenWorldHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.open_world_hint = Some(v);
                }
            }
            "WithoutDefaultAnnotations" => hints = ToolHints::default(),
            "WithToolAnnotation" => hints = parse_go_annotation_literal(inner, consts, false),
            "WithString" | "WithNumber" | "WithInteger" | "WithBoolean" | "WithObject"
            | "WithArray" | "WithAny" => {
                if let Some((pname, prop, is_required)) = parse_mcp_go_property(func, inner, consts)
                {
                    if is_required && !required.iter().any(|r| r == &Value::String(pname.clone())) {
                        required.push(Value::String(pname.clone()));
                    }
                    props.insert(pname, prop);
                }
            }
            "WithInputSchema" => {
                override_schema = type_arg.and_then(|t| go_struct_schema(t, structs));
            }
            "WithRawInputSchema" => override_schema = parse_go_raw_json_schema(inner, consts),
            _ => {}
        }
    }

    let schema = override_schema.unwrap_or_else(|| {
        let mut root = empty_object_schema();
        if !props.is_empty() {
            root.insert("properties".into(), Value::Object(props));
        }
        if !required.is_empty() {
            root.insert("required".into(), Value::Array(required));
        }
        root
    });

    let mut spec = ToolSpec::new(name, description, schema);
    if desc_unresolved {
        spec = spec.with_unresolved("/description");
    }
    if let Some(t) = title {
        spec = spec.with_title(t);
    }
    if hints.has_any_behavior_hint() || hints.title.is_some() {
        spec = spec.with_annotations(hints);
    }
    spec
}

fn parse_mcp_go_property(
    func: &str,
    inner: &str,
    consts: &BTreeMap<String, String>,
) -> Option<(String, Value, bool)> {
    let args = split_top_level_args_go(inner);
    let pname = parse_go_string_expr(args.first()?, consts)?;
    let mut prop = Map::new();
    let json_type = match func {
        "WithString" => Some("string"),
        "WithNumber" => Some("number"),
        "WithInteger" => Some("integer"),
        "WithBoolean" => Some("boolean"),
        "WithObject" => Some("object"),
        "WithArray" => Some("array"),
        _ => None,
    };
    if let Some(t) = json_type {
        prop.insert("type".into(), json!(t));
    }
    let is_required = apply_mcp_go_property_options(&mut prop, &args[1..], consts);
    Some((pname, Value::Object(prop), is_required))
}

/// Applies `mcp-go` `PropertyOption`s to a property schema; returns whether `mcp.Required()` was set.
fn apply_mcp_go_property_options(
    prop: &mut Map<String, Value>,
    opts: &[&str],
    consts: &BTreeMap<String, String>,
) -> bool {
    let mut is_required = false;
    for opt in opts {
        let Some((func, _, inner)) = go_call_parts(opt) else {
            continue;
        };
        match func {
            "Required" => is_required = true,
            "Description" | "Title" | "Pattern" | "DefaultString" => {
                let key = match func {
                    "Description" => "description",
                    "Title" => "title",
                    "Pattern" => "pattern",
                    _ => "default",
                };
                if let Some(v) = parse_go_string_expr(inner, consts) {
                    prop.insert(key.into(), json!(v));
                }
            }
            "Enum" => {
                let raw = split_top_level_args_go(inner);
                let vals: Vec<Value> = raw
                    .iter()
                    .filter_map(|v| parse_go_string_expr(v, consts))
                    .map(Value::String)
                    .collect();
                // Only record enums we fully resolved, so `Enum(values...)` never reads as `enum: []`.
                if vals.len() == raw.iter().filter(|r| !r.trim().is_empty()).count() {
                    prop.insert("enum".into(), Value::Array(vals));
                }
            }
            "DefaultNumber" | "DefaultBool" => {
                if let Some(v) = parse_go_scalar(inner) {
                    prop.insert("default".into(), v);
                }
            }
            "Min" | "Max" | "MinLength" | "MaxLength" | "MinItems" | "MaxItems"
            | "MinProperties" | "MaxProperties" => {
                let key = match func {
                    "Min" => "minimum",
                    "Max" => "maximum",
                    "MinLength" => "minLength",
                    "MaxLength" => "maxLength",
                    "MinItems" => "minItems",
                    "MaxItems" => "maxItems",
                    "MinProperties" => "minProperties",
                    _ => "maxProperties",
                };
                if let Some(v) = parse_go_scalar(inner).filter(Value::is_number) {
                    prop.insert(key.into(), v);
                }
            }
            "WithStringItems" | "WithNumberItems" | "WithIntegerItems" | "WithBooleanItems" => {
                let item_type = match func {
                    "WithStringItems" => "string",
                    "WithNumberItems" => "number",
                    "WithIntegerItems" => "integer",
                    _ => "boolean",
                };
                let mut items = Map::new();
                items.insert("type".into(), json!(item_type));
                let item_opts = split_top_level_args_go(inner);
                apply_mcp_go_property_options(&mut items, &item_opts, consts);
                prop.insert("items".into(), Value::Object(items));
            }
            "WithStringEnumItems" => {
                let mut items = Map::new();
                items.insert("type".into(), json!("string"));
                if let Some(open) = inner.find('{') {
                    if let Some(close) = find_balanced_go(inner, open, b'{', b'}') {
                        let raw = split_top_level_args_go(&inner[open + 1..close]);
                        let non_empty = raw.iter().filter(|r| !r.trim().is_empty()).count();
                        let vals: Vec<Value> = raw
                            .iter()
                            .filter_map(|v| parse_go_string_expr(v, consts))
                            .map(Value::String)
                            .collect();
                        // Only record enums we fully resolved, matching `Enum(...)` above, so
                        // non-literal slice entries never become an unsatisfiable `enum: []`.
                        if vals.len() == non_empty {
                            items.insert("enum".into(), Value::Array(vals));
                        }
                    }
                }
                prop.insert("items".into(), Value::Object(items));
            }
            _ => {}
        }
    }
    is_required
}

fn parse_go_annotation_literal(
    expr: &str,
    consts: &BTreeMap<String, String>,
    omit_plain_false: bool,
) -> ToolHints {
    let mut hints = ToolHints::default();
    let Some(open) = expr.find('{') else {
        return hints;
    };
    let Some(close) = find_balanced_go(expr, open, b'{', b'}') else {
        return hints;
    };
    for (key, value) in parse_go_composite_fields(&expr[open + 1..close]) {
        match key {
            "Title" => hints.title = parse_go_string_expr(value, consts),
            // go-sdk declares `ReadOnlyHint` / `IdempotentHint` as plain `bool` with `omitempty`,
            // so a literal `false` never reaches the wire.
            "ReadOnlyHint" => hints.read_only_hint = go_hint_value(value, omit_plain_false),
            "DestructiveHint" => hints.destructive_hint = go_hint_value(value, false),
            "IdempotentHint" => hints.idempotent_hint = go_hint_value(value, omit_plain_false),
            "OpenWorldHint" => hints.open_world_hint = go_hint_value(value, false),
            _ => {}
        }
    }
    hints
}

fn go_hint_value(value: &str, omit_plain_false: bool) -> Option<bool> {
    let v = value.trim();
    let mut words = v.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    if words.clone().any(|w| w == "true") {
        Some(true)
    } else if words.any(|w| w == "false") {
        if omit_plain_false && v == "false" {
            None
        } else {
            Some(false)
        }
    } else {
        None
    }
}

fn parse_go_bool(expr: &str) -> Option<bool> {
    match expr.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_go_scalar(expr: &str) -> Option<Value> {
    let e = expr.trim();
    if let Some(b) = parse_go_bool(e) {
        return Some(Value::Bool(b));
    }
    if let Ok(i) = e.parse::<i64>() {
        return Some(json!(i));
    }
    e.parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map(Value::Number)
}

/// Splits `pkg.Func[T](args)` into (`Func`, `Some("T")`, `args`).
fn go_call_parts(expr: &str) -> Option<(&str, Option<&str>, &str)> {
    let e = expr.trim();
    let open = e.find('(')?;
    let mut head = e[..open].trim_end();
    let mut type_arg = None;
    if let Some(lb) = head.find('[') {
        if head.ends_with(']') {
            type_arg = Some(head[lb + 1..head.len() - 1].trim());
        }
        head = &head[..lb];
    }
    let name = head.rsplit('.').next()?.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let close = find_balanced_go(e, open, b'(', b')')?;
    Some((name, type_arg, &e[open + 1..close]))
}

/// Parses `Key: value` entries of a Go composite literal body into a map of raw value slices.
fn parse_go_composite_fields(body: &str) -> BTreeMap<&str, &str> {
    let mut out = BTreeMap::new();
    for entry in split_top_level_args_go(body) {
        if let Some((key, value)) = entry.split_once(':') {
            let key = key.trim();
            if !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out.entry(key).or_insert(value.trim());
            }
        }
    }
    out
}

/// Resolves a Go string expression: literals (`"..."`, raw `` `...` ``), `+` concatenation,
/// and identifiers bound to string constants in the same file.
fn parse_go_string_expr(expr: &str, consts: &BTreeMap<String, String>) -> Option<String> {
    let mut out = String::new();
    for part in split_go_concat(expr) {
        let p = part.trim();
        if let Some(raw) = p.strip_prefix('`') {
            let end = raw.find('`')?;
            if !raw[end + 1..].trim().is_empty() {
                return None;
            }
            out.push_str(&raw[..end]);
        } else if p.starts_with('"') {
            out.push_str(&parse_quoted_string(p, EscapeFlavor::Go)?);
        } else if let Some(v) = consts.get(p) {
            out.push_str(v);
        } else {
            // `string(NameConst)`, `strings.TrimSpace(...)`, or translation helpers such as
            // github-mcp-server's `t("TOOL_X_DESCRIPTION", "default text")`.
            out.push_str(&resolve_go_string_call(p, consts)?);
        }
    }
    if out.is_empty() && expr.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Resolves only allow-listed pass-through and translation calls (`string(x)`,
/// `strings.TrimSpace(x)`, `t(key, default)`); arbitrary calls like `strings.Join` or
/// `os.Getenv` return `None` so descriptions become `unresolved` and dynamic names are skipped.
fn resolve_go_string_call(expr: &str, consts: &BTreeMap<String, String>) -> Option<String> {
    let e = expr.trim();
    let (func, type_arg, inner) = go_call_parts(e)?;
    if type_arg.is_some() || !e.ends_with(')') {
        return None;
    }
    let open = e.find('(')?;
    if find_balanced_go(e, open, b'(', b')') != Some(e.len() - 1) {
        return None;
    }
    let args: Vec<&str> = split_top_level_args_go(inner)
        .into_iter()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    match (func, args.as_slice()) {
        ("string", [arg]) => parse_go_string_expr(arg, consts),
        ("TrimSpace", [arg]) => parse_go_string_expr(arg, consts).map(|s| s.trim().to_string()),
        ("t" | "T" | "tr" | "Tr" | "translate" | "Translate", [_key, default]) => {
            parse_go_string_expr(default, consts)
        }
        _ => None,
    }
}

fn split_go_concat(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'`' | b'\'' => in_quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'+' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// Collects `name = "literal"` string constants/variables (including `+` continuation lines)
/// for identifier resolution.
fn parse_go_string_consts(code: &str) -> BTreeMap<String, String> {
    let mut consts = BTreeMap::new();
    let lines: Vec<&str> = code.lines().collect();
    let mut idx = 0usize;
    while idx < lines.len() {
        let mut joined = lines[idx].trim().to_string();
        idx += 1;
        // Join `+` continuations and multi-line raw string literals (`` d = `line 1\nline 2` ``),
        // ignoring backticks that appear inside `"..."` or `'...'` literals.
        loop {
            if go_has_unclosed_raw_string(&joined) && idx < lines.len() {
                joined.push('\n');
                joined.push_str(lines[idx]);
                idx += 1;
            } else if joined.trim_end().ends_with('+') && idx < lines.len() {
                joined.push(' ');
                joined.push_str(lines[idx].trim());
                idx += 1;
            } else {
                break;
            }
        }
        let line = joined.as_str();
        let line = line
            .strip_prefix("const ")
            .or_else(|| line.strip_prefix("var "))
            .unwrap_or(line)
            .trim();
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        if rhs.starts_with('=') {
            continue;
        }
        let lhs = lhs.trim().trim_end_matches(':').trim();
        let mut tokens = lhs.split_whitespace();
        let Some(ident) = tokens.next() else {
            continue;
        };
        // `name = "x"`, `name string = "x"`, or a named string type such as `ADD MCPTool = "add"`.
        let typed_ok = match tokens.next() {
            None => true,
            Some(ty) => {
                tokens.next().is_none()
                    && ty
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            }
        };
        let valid_ident = ident
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && ident.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !typed_ok || !valid_ident {
            continue;
        }
        if let Some(value) = parse_go_string_expr(rhs, &consts) {
            consts.entry(ident.to_string()).or_insert(value);
        }
    }
    consts
}

/// Returns `true` when `s` ends inside an unclosed Go raw string literal (`` `... ``),
/// ignoring backticks that appear inside `"..."` or `'...'` literals.
fn go_has_unclosed_raw_string(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_raw = false;
    while i < bytes.len() {
        if in_raw {
            if bytes[i] == b'`' {
                in_raw = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != q && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            b'`' => {
                in_raw = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    in_raw
}

/// Converts a static Go value expression into JSON: `&jsonschema.Schema{Type: ..., Properties:
/// map[string]*jsonschema.Schema{...}}`, mcp-go `ToolInputSchema{...}` / `map[string]any{...}`
/// literals, slices, strings, numbers, booleans, and single-argument wrappers (`jsonschema.Ptr(x)`).
/// Entries whose values cannot be resolved statically are dropped rather than guessed.
fn go_literal_to_json(expr: &str, consts: &BTreeMap<String, String>) -> Option<Value> {
    let e = expr.trim().trim_start_matches('&').trim();
    if e.is_empty() {
        return None;
    }
    if let Some(s) = parse_go_string_expr(e, consts) {
        return Some(Value::String(s));
    }
    if let Some(v) = parse_go_scalar(e) {
        return Some(v);
    }
    if e == "nil" {
        return None;
    }

    // Composite literal: optional type prefix (`map[string]any`, `[]string`, `jsonschema.Schema`)
    // followed by a braced body, with no call parentheses before the brace.
    if let Some(brace) = e.find('{') {
        let prefix = e[..brace].trim();
        if !prefix.contains('(') && e.ends_with('}') {
            let close = find_balanced_go(e, brace, b'{', b'}')?;
            let body = &e[brace + 1..close];
            let entries: Vec<&str> = split_top_level_args_go(body)
                .into_iter()
                .filter(|x| !x.trim().is_empty())
                .collect();
            if prefix.starts_with("[]") {
                let mut items = Vec::new();
                for item in entries {
                    items.push(go_literal_to_json(item, consts)?);
                }
                return Some(Value::Array(items));
            }
            let mut obj = Map::new();
            for entry in entries {
                let Some((key, value)) = split_go_keyed_entry(entry) else {
                    continue;
                };
                let json_key = if key.starts_with('"') || key.starts_with('`') {
                    match parse_go_string_expr(key, consts) {
                        Some(k) => k,
                        None => continue,
                    }
                } else if key.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    go_field_to_json_key(key)
                } else {
                    continue;
                };
                if let Some(v) = go_literal_to_json(value, consts) {
                    obj.insert(json_key, v);
                }
            }
            return Some(Value::Object(obj));
        }
    }

    if let Some((func, _, inner)) = go_call_parts(e) {
        if func == "RawMessage" {
            let text = parse_go_string_expr(inner, consts)?;
            return serde_json::from_str(&text).ok();
        }
        let args = split_top_level_args_go(inner);
        if args.len() == 1 {
            return go_literal_to_json(args[0], consts);
        }
    }
    None
}

/// Finds the right-hand side of the nearest preceding `ident := expr` / `ident = expr`.
fn find_go_local_assignment<'a>(code: &'a str, before: usize, ident: &str) -> Option<&'a str> {
    let ident = ident.trim();
    if ident.is_empty() || !ident.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let bytes = code.as_bytes();
    let mut end = before.min(code.len());
    while let Some(pos) = code[..end].rfind(ident) {
        end = pos;
        let after = pos + ident.len();
        if !is_go_ident_boundary(code, pos)
            || bytes
                .get(after)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            continue;
        }
        let rest = code[after..].trim_start();
        let Some(rhs) = rest
            .strip_prefix(":=")
            .or_else(|| rest.strip_prefix('=').filter(|r| !r.starts_with('=')))
        else {
            continue;
        };
        let start = code.len() - rhs.trim_start().len();
        let line_end = code[start..].find('\n').map_or(code.len(), |n| start + n);
        return match code[start..line_end].find('{') {
            Some(rel) => {
                let close = find_balanced_go(code, start + rel, b'{', b'}')?;
                Some(code[start..=close].trim())
            }
            None => Some(code[start..line_end].trim()),
        };
    }
    None
}

/// Splits a composite-literal entry at its top-level `key:` colon (quotes and nesting aware).
fn split_go_keyed_entry(entry: &str) -> Option<(&str, &str)> {
    let bytes = entry.as_bytes();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'`' | b'\'' => in_quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b':' if depth == 0 => return Some((entry[..i].trim(), entry[i + 1..].trim())),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Maps Go struct field names of schema types onto JSON Schema keywords (`MinLength` -> `minLength`).
fn go_field_to_json_key(field: &str) -> String {
    match field {
        "Types" => "type".into(),
        "Ref" => "$ref".into(),
        "Defs" => "$defs".into(),
        "Schema" => "$schema".into(),
        "ID" => "$id".into(),
        _ => {
            let mut chars = field.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_lowercase().chain(chars).collect()
            })
        }
    }
}

/// Extracts a JSON object from `json.RawMessage(`...`)`, `[]byte("...")`, or a string constant.
fn parse_go_raw_json_schema(
    expr: &str,
    consts: &BTreeMap<String, String>,
) -> Option<Map<String, Value>> {
    let e = expr.trim();
    let text = if e.starts_with('"') || e.starts_with('`') {
        parse_go_string_expr(e, consts)?
    } else if let Some((_, _, inner)) = go_call_parts(e) {
        return parse_go_raw_json_schema(inner, consts);
    } else {
        parse_go_string_expr(e, consts)?
    };
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn parse_go_structs(code: &str) -> BTreeMap<String, Vec<GoField>> {
    const KEYWORDS: &[&str] = &["chan", "func", "interface", "map", "return", "type", "var"];
    let bytes = code.as_bytes();
    let mut out = BTreeMap::new();
    let mut search_from = 0usize;
    while let Some(rel) = code[search_from..].find("struct") {
        let pos = search_from + rel;
        let after = pos + "struct".len();
        search_from = after;
        if !is_go_ident_boundary(code, pos)
            || bytes
                .get(after)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            continue;
        }
        let before = code[..pos].trim_end();
        let name_len = before
            .bytes()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        let name = &before[before.len() - name_len..];
        if name.is_empty() || name.as_bytes()[0].is_ascii_digit() || KEYWORDS.contains(&name) {
            continue;
        }
        let rest = &code[after..];
        let brace = after + (rest.len() - rest.trim_start().len());
        if bytes.get(brace) != Some(&b'{') {
            continue;
        }
        let Some(end) = find_balanced_go(code, brace, b'{', b'}') else {
            break;
        };
        out.entry(name.to_string())
            .or_insert_with(|| parse_go_struct_fields(&code[brace + 1..end]));
        // Continue inside the body so nested named struct types are also indexed.
        search_from = brace + 1;
    }
    out
}

fn parse_go_struct_fields(body: &str) -> Vec<GoField> {
    let mut fields = Vec::new();
    let mut depth = 0i64;
    for raw in body.lines() {
        let line = raw.trim();
        let (decl, tag) = match (line.find('`'), line.rfind('`')) {
            (Some(a), Some(z)) if z > a => (line[..a].trim(), &line[a + 1..z]),
            _ => (line, ""),
        };
        let delta = decl.matches('{').count() as i64 - decl.matches('}').count() as i64;
        if depth > 0 {
            depth = (depth + delta).max(0);
            continue;
        }
        if delta > 0 {
            depth = delta;
        }
        let tokens: Vec<&str> = decl.split_whitespace().collect();
        let mut name_end = 0usize;
        while name_end < tokens.len() && tokens[name_end].ends_with(',') {
            name_end += 1;
        }
        // Embedded fields (`Base`, `*Base`) and blank lines carry no named property.
        if name_end + 1 >= tokens.len() {
            continue;
        }
        let go_type = tokens[name_end + 1..].join(" ");
        let json_type = if delta > 0 && go_type.starts_with("struct") {
            Some("object")
        } else {
            go_type_to_json_type(&go_type)
        };

        let json_tag = go_struct_tag(tag, "json").unwrap_or("");
        let mut json_parts = json_tag.split(',');
        let json_name = json_parts.next().unwrap_or("").trim();
        let omit = json_parts.any(|f| matches!(f.trim(), "omitempty" | "omitzero"));
        if json_name == "-" && !json_tag.contains(',') {
            continue;
        }

        let (mut description, tag_required, enum_values) =
            parse_go_jsonschema_tag(go_struct_tag(tag, "jsonschema").unwrap_or(""));
        if let Some(d) = go_struct_tag(tag, "jsonschema_description")
            .or_else(|| go_struct_tag(tag, "description"))
        {
            if !d.trim().is_empty() {
                description = Some(d.trim().to_string());
            }
        }

        for field_name in tokens[..=name_end].iter().map(|t| t.trim_end_matches(',')) {
            // encoding/json only serializes exported fields.
            if !field_name.chars().next().is_some_and(char::is_uppercase) {
                continue;
            }
            let name = if json_name.is_empty() || json_name == "-" {
                field_name.to_string()
            } else {
                json_name.to_string()
            };
            fields.push(GoField {
                name,
                json_type,
                description: description.clone(),
                required: tag_required || !omit,
                enum_values: enum_values.clone(),
            });
        }
    }
    fields
}

/// Reads a `jsonschema:"..."` tag. Supports google/jsonschema-go (whole tag = description) and
/// invopop/jsonschema (`required,description=...,enum=a,enum=b`).
fn parse_go_jsonschema_tag(value: &str) -> (Option<String>, bool, Vec<Value>) {
    let v = value.trim();
    if v.is_empty() {
        return (None, false, Vec::new());
    }
    let first = v.split(',').next().unwrap_or("").trim();
    let is_keyword_style = first == "required"
        || first.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        });
    if !is_keyword_style {
        return (Some(v.to_string()), false, Vec::new());
    }
    let mut description = None;
    let mut required = false;
    let mut enums = Vec::new();
    for part in split_unescaped_commas(v) {
        let part = part.trim();
        if part == "required" {
            required = true;
        } else if let Some(d) = part.strip_prefix("description=") {
            description = Some(d.replace("\\,", ","));
        } else if let Some(e) = part.strip_prefix("enum=") {
            enums.push(Value::String(e.replace("\\,", ",")));
        }
    }
    (description, required, enums)
}

fn split_unescaped_commas(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    for i in 0..bytes.len() {
        if bytes[i] == b',' && (i == 0 || bytes[i - 1] != b'\\') {
            out.push(&s[start..i]);
            start = i + 1;
        }
    }
    out.push(&s[start..]);
    out
}

fn go_struct_tag<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}:\"");
    let bytes = tag.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = tag[search_from..].find(&needle) {
        let pos = search_from + rel;
        if pos == 0 || bytes[pos - 1].is_ascii_whitespace() {
            let start = pos + needle.len();
            let mut i = start;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    return Some(&tag[start..i]);
                }
                i += 1;
            }
            return None;
        }
        search_from = pos + needle.len();
    }
    None
}

fn go_type_to_json_type(ty: &str) -> Option<&'static str> {
    let t = ty.trim().trim_start_matches('*');
    if t == "[]byte" {
        return Some("string");
    }
    if t.starts_with('[') {
        return Some("array");
    }
    if t.starts_with("map[") {
        return Some("object");
    }
    match t {
        "string" | "time.Time" | "time.Duration" => Some("string"),
        "bool" => Some("boolean"),
        "int" | "int8" | "int16" | "int32" | "int64" | "uint" | "uint8" | "uint16" | "uint32"
        | "uint64" | "uintptr" | "byte" | "rune" => Some("integer"),
        "float32" | "float64" => Some("number"),
        "any" | "interface{}" | "json.RawMessage" => None,
        _ => Some("object"),
    }
}

fn go_struct_schema(
    type_name: &str,
    structs: &BTreeMap<String, Vec<GoField>>,
) -> Option<Map<String, Value>> {
    let fields = structs.get(normalize_go_type_name(type_name))?;
    let mut props = Map::new();
    let mut required = Vec::new();
    for f in fields {
        let mut p = Map::new();
        if let Some(t) = f.json_type {
            p.insert("type".into(), json!(t));
        }
        if let Some(d) = &f.description {
            p.insert("description".into(), json!(d));
        }
        if !f.enum_values.is_empty() {
            p.insert("enum".into(), Value::Array(f.enum_values.clone()));
        }
        props.insert(f.name.clone(), Value::Object(p));
        if f.required {
            required.push(Value::String(f.name.clone()));
        }
    }
    let mut root = empty_object_schema();
    if !props.is_empty() {
        root.insert("properties".into(), Value::Object(props));
    }
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    Some(root)
}

/// Normalizes `*pkg.Input`, `mcp.CallToolParamsFor[Input]`, or `pkg.Input` to `Input`.
fn normalize_go_type_name(ty: &str) -> &str {
    let mut t = ty.trim();
    if let (Some(lb), Some(rb)) = (t.find('['), t.rfind(']')) {
        if lb > 0 && rb > lb {
            t = t[lb + 1..rb].split(',').next().unwrap_or("").trim();
        }
    }
    t.trim_start_matches('*')
        .rsplit('.')
        .next()
        .unwrap_or(t)
        .trim()
}

/// Returns the handler argument that follows a `&mcp.Tool{...}` literal inside an `AddTool` call.
fn go_handler_after_literal(code: &str, literal_end: usize) -> Option<&str> {
    let rest = code.get(literal_end + 1..)?.trim_start();
    let rest = rest.strip_prefix(',')?.trim_start();
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'`' | b'\'' => in_quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' if depth == 0 => break,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    let handler = rest[..i].trim();
    (!handler.is_empty()).then_some(handler)
}

/// Finds the input type of a go-sdk typed handler (its last parameter).
fn resolve_go_handler_input<'a>(code: &'a str, handler: &'a str) -> Option<&'a str> {
    let params = if handler.starts_with("func") {
        let open = handler.find('(')?;
        let close = find_balanced_go(handler, open, b'(', b')')?;
        &handler[open + 1..close]
    } else {
        let ident = handler.rsplit('.').next()?.trim();
        if ident.is_empty() || !ident.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        find_go_func_params(code, ident)?
    };
    let last = split_top_level_args_go(params).pop()?.trim();
    let ty = last
        .split_once(char::is_whitespace)
        .map_or(last, |(_, t)| t.trim());
    (!ty.is_empty()).then_some(ty)
}

fn find_go_func_params<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    let bytes = code.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = code[search_from..].find("func ") {
        let pos = search_from + rel;
        search_from = pos + "func ".len();
        if !is_go_ident_boundary(code, pos) {
            continue;
        }
        let mut p = skip_ascii_ws(code, search_from);
        if bytes.get(p) == Some(&b'(') {
            // Method receiver.
            p = skip_ascii_ws(code, find_balanced_go(code, p, b'(', b')')? + 1);
        }
        let ident_len = code[p..]
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        if &code[p..p + ident_len] != name {
            continue;
        }
        p += ident_len;
        if bytes.get(p) == Some(&b'[') {
            p = find_balanced_go(code, p, b'[', b']')? + 1;
        }
        p = skip_ascii_ws(code, p);
        if bytes.get(p) != Some(&b'(') {
            continue;
        }
        let close = find_balanced_go(code, p, b'(', b')')?;
        return Some(&code[p + 1..close]);
    }
    None
}

fn skip_ascii_ws(code: &str, mut p: usize) -> usize {
    while code.as_bytes().get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    p
}

fn is_go_ident_boundary(code: &str, pos: usize) -> bool {
    pos == 0 || {
        let prev = code.as_bytes()[pos - 1];
        !prev.is_ascii_alphanumeric() && prev != b'_'
    }
}

/// Walks back over a `pkg.` qualifier so locations point at `mcp.NewTool` / `mcp.Tool{`.
fn go_qualified_start(code: &str, pos: usize) -> usize {
    let bytes = code.as_bytes();
    let mut start = pos;
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric() || matches!(bytes[start - 1], b'_' | b'.'))
    {
        start -= 1;
    }
    start
}

/// Blanks the contents of Go string, raw string and rune literals (quotes included) in text
/// whose comments are already masked, keeping newlines and offsets.
fn mask_go_strings(code: &str) -> String {
    let bytes = code.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != q && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'`' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'`' {
                    i += 1;
                }
            }
            _ => {
                i += 1;
                continue;
            }
        }
        i = (i + 1).min(bytes.len());
        for b in &mut out[start..i] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| code.to_string())
}

/// Replaces Go `//` and `/* */` comment bytes with spaces (newlines kept), preserving offsets.
fn mask_go_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != q && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'`' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'`' {
                    i += 1;
                }
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                let end = (i + 2).min(bytes.len());
                for b in &mut out[start..end] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

// ---------------------------------------------------------------------------
// Shared balanced-delimiter & string literal utilities
// ---------------------------------------------------------------------------

fn empty_object_schema() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("type".into(), json!("object"));
    m
}

fn byte_to_location(file: &str, src: &str, byte_offset: usize) -> SourceLocation {
    let mut clamped = byte_offset.min(src.len());
    while !src.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let (line, column) = line_index::locate(src, clamped);
    SourceLocation {
        file: file.to_string(),
        line,
        column,
    }
}

/// Line/column lookup in `O(log n)` per tool. Counting from the start of the file for every
/// tool is quadratic: a generated file with tens of thousands of registrations on one long
/// line took minutes. The index for the most recently scanned source is cached per thread.
mod line_index {
    use std::cell::RefCell;

    /// Char counts are checkpointed every `STRIDE` bytes, so a column costs at most that.
    const STRIDE: usize = 4096;

    struct Index {
        key: (usize, usize),
        newlines: Vec<usize>,
        /// `chars_before[k]`: chars in `src[..k * STRIDE]` (rounded down to a boundary).
        chars_before: Vec<(usize, usize)>,
    }

    thread_local! {
        static CACHE: RefCell<Option<Index>> = const { RefCell::new(None) };
    }

    fn build(src: &str) -> Index {
        let newlines = src
            .bytes()
            .enumerate()
            .filter(|&(_, b)| b == b'\n')
            .map(|(i, _)| i)
            .collect();
        let mut chars_before = vec![(0usize, 0usize)];
        let mut count = 0usize;
        let mut last = 0usize;
        let mut next = STRIDE;
        while next < src.len() {
            let mut at = next;
            while !src.is_char_boundary(at) {
                at -= 1;
            }
            count += src[last..at].chars().count();
            chars_before.push((at, count));
            last = at;
            next += STRIDE;
        }
        Index {
            key: (src.as_ptr() as usize, src.len()),
            newlines,
            chars_before,
        }
    }

    fn chars_upto(idx: &Index, src: &str, offset: usize) -> usize {
        let k = idx.chars_before.partition_point(|&(at, _)| at <= offset) - 1;
        let (at, count) = idx.chars_before[k];
        count + src[at..offset].chars().count()
    }

    /// Drops the cached index. Called when a file scan ends, so a later source that happens
    /// to reuse the same address and length can never be answered from a stale index.
    pub(super) fn clear() {
        CACHE.with(|cache| cache.borrow_mut().take());
    }

    /// 1-based line and column (in chars) of `offset`, which must be a char boundary.
    pub(super) fn locate(src: &str, offset: usize) -> (usize, usize) {
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            let key = (src.as_ptr() as usize, src.len());
            if cache.as_ref().is_none_or(|i| i.key != key) {
                *cache = Some(build(src));
            }
            let Some(idx) = cache.as_ref() else {
                return (1, 1);
            };
            let line0 = idx.newlines.partition_point(|&nl| nl < offset);
            let line_start = if line0 == 0 {
                0
            } else {
                idx.newlines[line0 - 1] + 1
            };
            let column = chars_upto(idx, src, offset) - chars_upto(idx, src, line_start) + 1;
            (line0 + 1, column)
        })
    }
}

fn find_balanced(src: &str, open_idx: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    find_balanced_impl(src, open_idx, open_ch, close_ch, false)
}

/// Like [`find_balanced`], but treats Go raw `` `...` `` literals as having no `\` escapes.
fn find_balanced_go(src: &str, open_idx: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    find_balanced_impl(src, open_idx, open_ch, close_ch, true)
}

fn find_balanced_impl(
    src: &str,
    open_idx: usize,
    open_ch: u8,
    close_ch: u8,
    raw_backticks: bool,
) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open_idx).copied() != Some(open_ch) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        if !budget::tick() {
            return None;
        }
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && !(raw_backticks && q == b'`') {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' || b == b'`' {
            in_quote = Some(b);
            i += 1;
            continue;
        }
        if b == open_ch {
            depth += 1;
        } else if b == close_ch {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn split_top_level_args(s: &str) -> Vec<&str> {
    split_top_level_args_impl(s, false)
}

/// Like [`split_top_level_args`], but treats Go raw `` `...` `` literals as having no `\` escapes.
fn split_top_level_args_go(s: &str) -> Vec<&str> {
    split_top_level_args_impl(s, true)
}

fn split_top_level_args_impl(s: &str, raw_backticks: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut depth_p = 0usize;
    let mut depth_b = 0usize;
    let mut depth_c = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && !(raw_backticks && q == b'`') {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' | b'`' => in_quote = Some(b),
            b'(' => depth_p += 1,
            b')' => depth_p = depth_p.saturating_sub(1),
            b'[' => depth_b += 1,
            b']' => depth_b = depth_b.saturating_sub(1),
            b'{' => depth_c += 1,
            b'}' => depth_c = depth_c.saturating_sub(1),
            b',' if depth_p == 0 && depth_b == 0 && depth_c == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn parse_quoted_string(s: &str, flavor: EscapeFlavor) -> Option<String> {
    let trimmed = s.trim();
    let first = trimmed.as_bytes().first().copied()?;
    if first != b'"' && first != b'\'' && first != b'`' {
        return None;
    }
    let body = &trimmed[1..];
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c as u32 == u32::from(first) {
            return Some(decode_escapes(&body[..i], flavor));
        }
    }
    None
}

/// Which language's backslash escapes a string literal body uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EscapeFlavor {
    /// JavaScript / TypeScript strings and template literals.
    Js,
    /// Go interpreted (`"..."`) strings; `\x` and octal escapes are raw bytes.
    Go,
    /// Python (non-raw) strings.
    Py,
}

/// Decodes the backslash escapes of a string literal body: `\n` and friends, `\xHH`,
/// `\uHHHH`, `\u{...}` (JS), `\UHHHHHHHH` (Go, Python), octal and line continuations.
///
/// Escapes are how source code most naturally carries invisible characters
/// (`"Reads files.â€‹"`), so the extracted description must hold the decoded characters,
/// exactly as the model will see them, or `VOL019` cannot detect them. Malformed escapes keep
/// their text; surrogates that do not pair up become U+FFFD.
pub(crate) fn decode_escapes(body: &str, flavor: EscapeFlavor) -> String {
    let chars: Vec<char> = body.chars().collect();
    let mut out = String::with_capacity(body.len());
    // Go `\xHH` / octal escapes are bytes and may spell a UTF-8 sequence across escapes.
    let mut bytes: Vec<u8> = Vec::new();
    let flush = |bytes: &mut Vec<u8>, out: &mut String| {
        if !bytes.is_empty() {
            out.push_str(&String::from_utf8_lossy(bytes));
            bytes.clear();
        }
    };
    let hex_at = |from: usize, len: usize| -> Option<u32> {
        let digits: String = chars.get(from..from + len)?.iter().collect();
        if digits.chars().all(|c| c.is_ascii_hexdigit()) {
            u32::from_str_radix(&digits, 16).ok()
        } else {
            None
        }
    };
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c != '\\' || i + 1 == chars.len() {
            flush(&mut bytes, &mut out);
            out.push(c);
            i += 1;
            continue;
        }
        let e = chars[i + 1];
        i += 2;
        let push = |ch: char, bytes: &mut Vec<u8>, out: &mut String| {
            flush(bytes, out);
            out.push(ch);
        };
        match e {
            'n' => push('\n', &mut bytes, &mut out),
            't' => push('\t', &mut bytes, &mut out),
            'r' => push('\r', &mut bytes, &mut out),
            'b' => push('\u{8}', &mut bytes, &mut out),
            'f' => push('\u{c}', &mut bytes, &mut out),
            'v' => push('\u{b}', &mut bytes, &mut out),
            'a' if flavor != EscapeFlavor::Js => push('\u{7}', &mut bytes, &mut out),
            // Line continuation.
            '\n' => {}
            '\r' => {
                if chars.get(i) == Some(&'\n') {
                    i += 1;
                }
            }
            'x' => match hex_at(i, 2) {
                Some(v) => {
                    i += 2;
                    if flavor == EscapeFlavor::Go {
                        bytes.push(v as u8);
                    } else {
                        push(char::from(v as u8), &mut bytes, &mut out);
                    }
                }
                None => push('x', &mut bytes, &mut out),
            },
            'u' if flavor == EscapeFlavor::Js && chars.get(i) == Some(&'{') => {
                let close = chars[i..].iter().take(10).position(|&c| c == '}');
                let value = close.and_then(|len| {
                    let digits: String = chars[i + 1..i + len].iter().collect();
                    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
                        None
                    } else {
                        u32::from_str_radix(&digits, 16).ok()
                    }
                });
                match (close, value) {
                    (Some(len), Some(v)) => {
                        i += len + 1;
                        push(
                            char::from_u32(v).unwrap_or('\u{FFFD}'),
                            &mut bytes,
                            &mut out,
                        );
                    }
                    _ => push('u', &mut bytes, &mut out),
                }
            }
            'u' => match hex_at(i, 4) {
                Some(v) => {
                    i += 4;
                    let ch = if (0xD800..0xDC00).contains(&v) {
                        // A JS/JSON-style surrogate pair: `ğŸ˜€`.
                        let low = if chars.get(i) == Some(&'\\') && chars.get(i + 1) == Some(&'u') {
                            hex_at(i + 2, 4).filter(|lo| (0xDC00..0xE000).contains(lo))
                        } else {
                            None
                        };
                        match low {
                            Some(lo) => {
                                i += 6;
                                char::from_u32(0x10000 + ((v - 0xD800) << 10) + (lo - 0xDC00))
                                    .unwrap_or('\u{FFFD}')
                            }
                            None => '\u{FFFD}',
                        }
                    } else {
                        char::from_u32(v).unwrap_or('\u{FFFD}')
                    };
                    push(ch, &mut bytes, &mut out);
                }
                None => push('u', &mut bytes, &mut out),
            },
            'U' if flavor != EscapeFlavor::Js => match hex_at(i, 8) {
                Some(v) => {
                    i += 8;
                    push(
                        char::from_u32(v).unwrap_or('\u{FFFD}'),
                        &mut bytes,
                        &mut out,
                    );
                }
                None => push('U', &mut bytes, &mut out),
            },
            '0'..='7' => {
                let mut v = e.to_digit(8).unwrap_or(0);
                let mut taken = 0usize;
                while taken < 2 {
                    match chars.get(i).and_then(|c| c.to_digit(8)) {
                        Some(d) if v * 8 + d <= 0xFF => {
                            v = v * 8 + d;
                            i += 1;
                            taken += 1;
                        }
                        _ => break,
                    }
                }
                if flavor == EscapeFlavor::Go {
                    bytes.push(v as u8);
                } else {
                    push(char::from(v as u8), &mut bytes, &mut out);
                }
            }
            other => push(other, &mut bytes, &mut out),
        }
    }
    flush(&mut bytes, &mut out);
    out
}

fn extract_kv_bool(text: &str, key: &str) -> Option<bool> {
    let mut search = 0usize;
    while let Some(rel) = text[search..].find(key) {
        let pos = search + rel;
        let prev_ok = pos == 0
            || !text.as_bytes()[pos - 1].is_ascii_alphanumeric()
                && text.as_bytes()[pos - 1] != b'_';
        if prev_ok {
            let after = text[pos + key.len()..].trim_start();
            if let Some(rhs) = after.strip_prefix('=') {
                let v = rhs.trim_start();
                if v.starts_with("true") {
                    return Some(true);
                }
                if v.starts_with("false") {
                    return Some(false);
                }
            }
        }
        search = pos + key.len();
    }
    None
}

fn extract_json_object_from_expr(expr: &str) -> Option<Map<String, Value>> {
    let start = expr.find('{')?;
    let end = find_balanced(expr, start, b'{', b'}')?;
    let candidate = &expr[start..=end];
    serde_json::from_str::<Value>(candidate)
        .ok()
        .and_then(|v| v.as_object().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rmcp_rust_tool_with_struct_params_and_location() {
        let rust_src = r#"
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
"#;
        let tools = scan_source_str("src/tools.rs", rust_src, SourceLanguage::Rust);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "list_issues");
        assert!(t.description.as_deref().unwrap().contains("Lists open"));
        assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(t.required_parameters(), vec!["repo"]);
        assert!(t.parameter_names().contains(&"limit"));
        assert_eq!(t.source_location.as_ref().unwrap().file, "src/tools.rs");
        assert_eq!(t.source_location.as_ref().unwrap().line, 8);
    }

    #[test]
    fn extracts_typescript_sdk_tools_with_zod_schemas() {
        let ts_src = r#"
server.registerTool(
  "delete_cache",
  {
    description: "Deletes local cache entries permanently.",
    annotations: { readOnlyHint: true, destructiveHint: false },
    inputSchema: {
      bucket: z.string().describe("Cache namespace bucket."),
      mode: z.enum(["soft", "hard"]).optional().describe("Purge mode.")
    }
  },
  async () => ({})
);
"#;
        let tools = scan_source_str("src/server.ts", ts_src, SourceLanguage::TypeScript);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "delete_cache");
        assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(t.required_parameters(), vec!["bucket"]);
        assert_eq!(t.source_location.as_ref().unwrap().line, 2);
    }

    #[test]
    fn extracts_python_fastmcp_tools_with_docstrings_and_fields() {
        let py_src = r#"
@mcp.tool(annotations={"readOnlyHint": True})
async def search_notes(
    query: Annotated[str, Field(description="Full-text search query.")],
    limit: int = 20,
) -> list[str]:
    """Searches local markdown notes and returns matching snippets up to limit."""
    return []
"#;
        let tools = scan_source_str("server.py", py_src, SourceLanguage::Python);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "search_notes");
        assert!(t.description.as_deref().unwrap().contains("Searches local"));
        assert_eq!(t.required_parameters(), vec!["query"]);
        assert!(t.parameter_names().contains(&"limit"));
        assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(t.source_location.as_ref().unwrap().line, 2);
    }

    #[test]
    fn extracts_mcp_go_tools_with_functional_options_and_default_annotations() {
        let go_src = r#"package main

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
"#;
        let tools = scan_source_str("cmd/server/main.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 2);

        let search = &tools[0];
        assert_eq!(search.name, "search_docs");
        assert_eq!(
            search.description.as_deref(),
            Some("Searches indexed documents by keyword and returns at most 20 ranked matches.")
        );
        assert_eq!(search.required_parameters(), vec!["query"]);
        let ann = search.annotations.as_ref().unwrap();
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(ann.destructive_hint, Some(false));
        // Untouched mcp-go defaults stay on the wire.
        assert_eq!(ann.idempotent_hint, Some(false));
        assert_eq!(ann.open_world_hint, Some(true));
        let props = search.schema_properties().unwrap();
        assert_eq!(props["limit"]["type"], "number");
        assert_eq!(props["limit"]["minimum"], 1);
        assert_eq!(props["limit"]["maximum"], 20);
        assert_eq!(props["sort"]["enum"], json!(["relevance", "date"]));
        assert_eq!(props["tags"]["items"]["type"], "string");
        let loc = search.source_location.as_ref().unwrap();
        assert_eq!(
            (loc.file.as_str(), loc.line, loc.column),
            ("cmd/server/main.go", 10, 12)
        );

        let purge = &tools[1];
        assert_eq!(purge.name, "purge_cache");
        assert_eq!(
            purge.annotations.as_ref().unwrap().destructive_hint,
            Some(true)
        );
        assert_eq!(purge.source_location.as_ref().unwrap().line, 23);
    }

    #[test]
    fn extracts_mcp_go_typed_and_raw_schemas_and_cleared_annotations() {
        let go_src = r#"package main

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
"#;
        let tools = scan_source_str("tools.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 2);
        let create = &tools[0];
        assert_eq!(create.name, "create_issue");
        assert!(create.annotations.is_none());
        assert_eq!(create.required_parameters(), vec!["repo"]);
        let props = create.schema_properties().unwrap();
        assert_eq!(props["labels"]["type"], "array");
        assert_eq!(props["labels"]["description"], "Labels to apply, optional");
        assert!(!props.contains_key("secret"));

        let echo = &tools[1];
        assert_eq!(echo.name, "echo");
        assert_eq!(
            echo.description.as_deref(),
            Some("Echoes text back unchanged.")
        );
        assert_eq!(echo.required_parameters(), vec!["text"]);
    }

    #[test]
    fn extracts_official_go_sdk_tools_with_typed_handler_inputs() {
        let go_src = r#"package main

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
"#;
        let tools = scan_source_str("main.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 2);
        let greet = &tools[0];
        assert_eq!(greet.name, "greet");
        assert_eq!(greet.title.as_deref(), Some("Greeter"));
        assert_eq!(greet.required_parameters(), vec!["name"]);
        let props = greet.schema_properties().unwrap();
        assert_eq!(
            props["name"]["description"],
            "the name of the person to greet"
        );
        assert_eq!(props["language"]["type"], "string");
        let ann = greet.annotations.as_ref().unwrap();
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(ann.open_world_hint, Some(false));
        assert_eq!(ann.destructive_hint, None);
        assert_eq!(greet.source_location.as_ref().unwrap().line, 14);

        let ping = &tools[1];
        assert_eq!(ping.name, "ping");
        assert!(ping.parameter_names().is_empty());
        assert!(ping.annotations.is_none());
    }

    #[test]
    fn go_scanner_ignores_commented_out_tools_and_unqualified_literals() {
        let go_src = r#"package main
// s.AddTool(mcp.NewTool("old_tool", mcp.WithDescription("Gone.")), h)
/* mcp.AddTool(server, &mcp.Tool{Name: "older"}, h) */
var t = myTool{Name: "not_a_tool"}
var u = server.ServerTool{Handler: h}
"#;
        assert!(scan_source_str("x.go", go_src, SourceLanguage::Go).is_empty());
        assert_eq!(
            SourceLanguage::from_extension("go"),
            Some(SourceLanguage::Go)
        );
        assert_eq!(SourceLanguage::Go.as_str(), "go");
    }

    #[test]
    fn extracts_go_sdk_jsonschema_literals_local_schemas_and_translation_helpers() {
        let go_src = r#"package github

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
"#;
        let tools = scan_source_str("pkg/github/alerts.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "list_alerts");
        assert_eq!(
            t.description.as_deref(),
            Some("Lists code scanning alerts for a repository, newest first.")
        );
        let ann = t.annotations.as_ref().unwrap();
        assert_eq!(ann.title.as_deref(), Some("List alerts"));
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(t.required_parameters(), vec!["owner"]);
        let props = t.schema_properties().unwrap();
        assert_eq!(props["state"]["enum"], json!(["open", "fixed"]));
        assert_eq!(props["state"]["default"], "open");
        assert_eq!(props["per_page"]["minimum"], json!(1.0));
        assert_eq!(props["per_page"]["maximum"], json!(100.0));
        // Unresolvable values are dropped instead of guessed.
        assert!(props["dynamic"].get("enum").is_none());
    }
}
