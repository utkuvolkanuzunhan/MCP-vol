use std::collections::BTreeSet;

/// Common English stopwords filtered out during semantic overlap and BM25 indexing.
const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "being", "by", "can", "could", "do", "does",
    "for", "from", "has", "have", "in", "into", "is", "it", "its", "may", "might", "of", "on",
    "or", "should", "such", "that", "the", "their", "them", "there", "these", "they", "this",
    "those", "to", "via", "was", "were", "will", "with", "would", "you", "your",
];

/// Splits identifiers (`snake_case`, `camelCase`, `kebab-case`, dots, slashes) and prose
/// into lowercase alphanumeric tokens.
pub(crate) fn tokenize_raw(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();

    for (i, &ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }

        // Split camelCase / PascalCase boundaries (e.g. `getUserID` -> `get`, `user`, `id`)
        if ch.is_uppercase() && !current.is_empty() {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            if prev.is_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_uppercase() && next_is_lower)
            {
                tokens.push(std::mem::take(&mut current));
            }
        }

        for lower in ch.to_lowercase() {
            current.push(lower);
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

/// Applies lightweight, deterministic English suffix stemming sufficient for tool metadata.
pub(crate) fn stem_token(token: &str) -> String {
    if token.len() <= 3 {
        return token.to_string();
    }
    if let Some(base) = token.strip_suffix("ies") {
        if base.len() >= 2 {
            return format!("{base}y");
        }
    }
    if let Some(base) = token.strip_suffix("ing") {
        if base.len() >= 3 {
            return base.to_string();
        }
    }
    if let Some(base) = token.strip_suffix("ed") {
        if base.len() >= 3 {
            return base.to_string();
        }
    }
    if let Some(base) = token.strip_suffix("es") {
        if base.len() >= 3
            && (base.ends_with("ch")
                || base.ends_with("sh")
                || base.ends_with('s')
                || base.ends_with('x')
                || base.ends_with('z'))
        {
            return base.to_string();
        }
    }
    if let Some(base) = token.strip_suffix('s') {
        if base.len() >= 3 && !base.ends_with('s') && !base.ends_with('u') {
            return base.to_string();
        }
    }
    token.to_string()
}

/// Maps high-frequency MCP action verbs and common abbreviations onto canonical roots
/// so pairs like `search_docs` and `find_documents` are caught deterministically.
pub(crate) fn canonicalize_term(term: &str) -> String {
    let stemmed = stem_token(term);
    match stemmed.as_str() {
        "find" | "search" | "lookup" | "query" | "locate" | "grep" | "discover" => {
            "search".to_string()
        }
        "get" | "fetch" | "retriev" | "retrieve" | "read" | "load" | "obtain" | "inspect" => {
            "get".to_string()
        }
        "list" | "ls" | "enumerat" | "enumerate" | "browse" => "list".to_string(),
        "delet" | "delete" | "remov" | "remove" | "drop" | "eras" | "erase" | "destroy"
        | "purg" | "purge" | "rm" => "delete".to_string(),
        "creat" | "create" | "add" | "new" | "mak" | "make" | "insert" | "generat" | "generate" => {
            "create".to_string()
        }
        "updat" | "update" | "edit" | "modify" | "modifi" | "patch" | "chang" | "change"
        | "set" | "mutat" | "mutate" => "update".to_string(),
        "doc" | "document" | "documentation" => "doc".to_string(),
        "repo" | "repository" => "repo".to_string(),
        "msg" | "message" => "message".to_string(),
        "dir" | "directory" | "folder" => "dir".to_string(),
        "cfg" | "config" | "configuration" => "config".to_string(),
        "usr" | "user" => "user".to_string(),
        "auth" | "authentication" | "authorization" => "auth".to_string(),
        "multipl" | "multiple" | "several" | "batch" | "bulk" | "many" => "multiple".to_string(),
        "snippet" | "excerpt" => "snippet".to_string(),
        _ => stemmed,
    }
}

/// Tokenizes text, removes stopwords and single-char noise, and canonicalizes terms.
pub(crate) fn tokenize_semantic(text: &str) -> Vec<String> {
    tokenize_raw(text)
        .into_iter()
        .filter(|t| t.len() >= 2 && !STOPWORDS.contains(&t.as_str()))
        .map(|t| canonicalize_term(&t))
        .collect()
}

/// Tokenizes text with stemming only (preserving surface verbs for exact BM25 / tautology checks).
pub(crate) fn tokenize_stemmed(text: &str) -> Vec<String> {
    tokenize_raw(text)
        .into_iter()
        .filter(|t| t.len() >= 2 && !STOPWORDS.contains(&t.as_str()))
        .map(|t| stem_token(&t))
        .collect()
}

/// Fast deterministic token count estimator (~BPE-calibrated within ~10% without external files).
pub(crate) fn estimate_tokens(text: &str) -> usize {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let char_est = (trimmed.chars().count() as f32 / 4.0).ceil() as usize;
    let word_est = (trimmed.split_whitespace().count() as f32 * 1.3).ceil() as usize;
    char_est.max(word_est)
}

/// Computes Jaccard similarity over two token sets in `0.0..=1.0`.
pub(crate) fn jaccard_sets(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    let union = a.union(b).count();
    if union == 0 {
        0.0
    } else {
        inter as f32 / union as f32
    }
}

/// Extracts character 3-grams from a normalized string for fuzzy name similarity.
pub(crate) fn char_trigrams(text: &str) -> BTreeSet<String> {
    let normalized: String = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let chars: Vec<char> = normalized.chars().collect();
    let mut grams = BTreeSet::new();
    if chars.len() < 3 {
        if !normalized.is_empty() {
            grams.insert(normalized);
        }
        return grams;
    }
    for window in chars.windows(3) {
        grams.insert(window.iter().collect());
    }
    grams
}

/// `true` when `needle` occurs in `haystack` at the start of a word, i.e. not preceded by a
/// letter (`rate` matches "rate-limited" but not "generates"; digits may precede, as in
/// "500ms"). With `whole_word`, the match must not be followed by a letter either, which keeps
/// short cues like `ms` or `iso` from matching inside "msg" or "isolated".
pub(crate) fn contains_at_word_start(haystack: &str, needle: &str, whole_word: bool) -> bool {
    haystack.match_indices(needle).any(|(i, _)| {
        let starts_word = haystack[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphabetic());
        let ends_word = !whole_word
            || haystack[i + needle.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphabetic());
        starts_word && ends_word
    })
}

/// Detects whether a keyword appears in `haystack_lower` WITHOUT an immediately preceding negation.
pub(crate) fn contains_non_negated_term(haystack_lower: &str, term: &str) -> bool {
    // A negation never reaches past the end of its sentence or clause.
    haystack_lower
        .split(['.', ';', '!', '?', '\n'])
        .any(|clause| clause_has_non_negated_term(clause, term))
}

fn clause_has_non_negated_term(clause: &str, term: &str) -> bool {
    let words: Vec<&str> = clause
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();

    const NEGATIONS: &[&str] = &[
        "not",
        "no",
        "never",
        "without",
        "cannot",
        "can't",
        "won't",
        "doesn't",
        "don't",
        "non",
        "read-only",
        "readonly",
        "non-destructive",
    ];

    // Words that end a negation's scope ("does not read it, but deletes it").
    const SCOPE_BREAKERS: &[&str] = &[
        "but", "however", "yet", "although", "though", "except", "unless", "whereas", "instead",
        "then",
    ];
    // A negation covers a coordinated list of verbs ("does not close, link, comment on,
    // or otherwise modify any issue"): with `or`/`nor` between, the scope reaches further.
    const LIST_WINDOW: usize = 10;

    for (idx, &word) in words.iter().enumerate() {
        let matched = word == term
            || (term.len() >= 4 && word.starts_with(term))
            || stem_token(word) == stem_token(term);
        if !matched {
            continue;
        }
        let negated = (1..=LIST_WINDOW.min(idx)).any(|back| {
            let neg_idx = idx - back;
            if !NEGATIONS.contains(&words[neg_idx]) {
                return false;
            }
            let between = &words[neg_idx + 1..idx];
            if between.iter().any(|w| SCOPE_BREAKERS.contains(w)) {
                return false;
            }
            back <= 3 || between.iter().any(|w| *w == "or" || *w == "nor")
        });
        if !negated {
            return true;
        }
    }
    false
}

/// Action polarity of a tool (used to prevent false collisions between e.g. `get_issue` and `delete_issue`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionPolarity {
    Read,
    Write,
    Neutral,
}

/// Infers whether a tool is read-oriented or write/mutating from annotations and action verb
/// (checking both the first token and second token to support server-prefixed names like `slack_post_message`).
pub(crate) fn infer_polarity(name: &str, read_only_hint: Option<bool>) -> ActionPolarity {
    if let Some(ro) = read_only_hint {
        return if ro {
            ActionPolarity::Read
        } else {
            ActionPolarity::Write
        };
    }
    let tokens = tokenize_raw(name);
    for tok in tokens.iter().take(2) {
        match tok.as_str() {
            "get" | "list" | "read" | "fetch" | "find" | "search" | "query" | "describe"
            | "inspect" | "show" | "view" | "lookup" | "check" | "analyze" | "audit"
            | "evaluate" | "count" | "status" | "diff" | "log" => return ActionPolarity::Read,
            "create" | "delete" | "remove" | "drop" | "destroy" | "update" | "edit" | "modify"
            | "patch" | "write" | "set" | "put" | "post" | "add" | "insert" | "upsert" | "send"
            | "publish" | "purge" | "reset" | "revoke" | "archive" | "reply" | "append"
            | "move" | "copy" | "merge" | "commit" | "checkout" | "click" | "fill" | "navigate" => {
                return ActionPolarity::Write
            }
            _ => {}
        }
    }
    ActionPolarity::Neutral
}

/// Checks whether either of the leading two name tokens (to accommodate `<service>_<verb>_<noun>`)
/// matches any verb in `verbs`.
pub(crate) fn leading_name_verb(name: &str, verbs: &[&str]) -> Option<String> {
    let tokens = tokenize_raw(name);
    tokens
        .into_iter()
        .take(2)
        .find(|t| verbs.contains(&t.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_camel_and_snake_case() {
        assert_eq!(
            tokenize_raw("getUserHTTPResponse_v2"),
            vec!["get", "user", "http", "response", "v2"]
        );
    }

    #[test]
    fn canonicalizes_verb_synonyms() {
        assert_eq!(canonicalize_term("find"), canonicalize_term("search"));
        assert_eq!(canonicalize_term("documents"), canonicalize_term("docs"));
        assert_eq!(canonicalize_term("remove"), canonicalize_term("delete"));
    }

    #[test]
    fn word_start_matching() {
        assert!(contains_at_word_start("rate-limited to 10", "rate", false));
        assert!(!contains_at_word_start("generates a report", "rate", false));
        assert!(contains_at_word_start("unix time in 500ms", "ms", true));
        assert!(!contains_at_word_start("only items", "ms", true));
        assert!(!contains_at_word_start("send a msg", "ms", true));
        assert!(contains_at_word_start("iso-8601 date", "iso", true));
        assert!(!contains_at_word_start("for the comparison", "iso", true));
    }

    #[test]
    fn respects_negation_window() {
        assert!(!contains_non_negated_term(
            "read-only lookup; does not delete or modify files",
            "delete"
        ));
        assert!(contains_non_negated_term(
            "permanently deletes the selected repository",
            "delete"
        ));
    }

    #[test]
    fn negation_covers_a_coordinated_verb_list() {
        // github-mcp-server `find_duplicate` (2026-11): read-only, and says so.
        let desc = "this is a read-only search scoped to the source issue's repository: it returns ranked candidate issues with a similarity score and confidence, and does not close, link, comment on, or otherwise modify any issue.";
        assert!(!contains_non_negated_term(desc, "modify"));
        // The list scope ends at a contrast word or at the end of the sentence.
        assert!(contains_non_negated_term(
            "does not read, list, or export rows, but modifies the table",
            "modify"
        ));
        assert!(contains_non_negated_term(
            "nothing is cached and no retry happens. modifies the record in place",
            "modify"
        ));
        // Without a coordinated list the old three-word window still applies.
        assert!(contains_non_negated_term(
            "no confirmation prompt is shown before it will modify the file",
            "modify"
        ));
    }
}
