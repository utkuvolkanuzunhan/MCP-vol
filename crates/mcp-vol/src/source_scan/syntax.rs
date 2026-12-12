//! Lightweight syntax sanity check for scanned source files.
//!
//! The static extractors are deliberately forgiving: they look for tool registrations and read
//! the literals around them, so a file with a deleted `)`, `}` or quote often still yields the
//! same tools and the same score. A broken file cannot run, so that score would be misleading.
//! This pass tokenizes just enough of each language (strings, comments, raw strings, template
//! literals, regex literals) to check that brackets pair up and literals are closed. It is not
//! a parser: it reports the first structural problem it is sure about and stays silent
//! otherwise, so a valid file never gets a warning.

use serde::{Deserialize, Serialize};

use super::SourceLanguage;

/// A structural problem in a scanned source file (unbalanced bracket, unclosed string or
/// comment, Python `def`/`class` header without `:`). When a file has one, the tools extracted
/// from it may be incomplete or wrong and the file would not compile or run as written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxIssue {
    /// File the problem was found in, as reported in `source_location.file`.
    pub file: String,
    /// 1-based line of the problem.
    pub line: usize,
    /// 1-based column (in characters) of the problem.
    pub column: usize,
    /// Human-readable description.
    pub message: String,
}

/// Checks `content` for unbalanced brackets, unclosed string, template, regex or comment
/// literals and (Python) `def`/`class` headers without a `:`. Returns at most one issue: the
/// first problem found, because one deleted bracket makes everything after it ambiguous.
///
/// ```
/// use mcp_vol::{check_source_syntax, SourceLanguage};
///
/// let ok = "server.tool(\"ping\", \"Checks liveness.\", {}, async () => ({ content: [] }));";
/// assert!(check_source_syntax("server.ts", ok, SourceLanguage::TypeScript).is_empty());
///
/// let broken = "server.tool(\"ping\", \"Checks liveness.\", {}, async () => ({ content: [] });";
/// let issues = check_source_syntax("server.ts", broken, SourceLanguage::TypeScript);
/// assert_eq!(issues.len(), 1);
/// ```
#[must_use]
pub fn check_source_syntax(
    file_path: &str,
    content: &str,
    language: SourceLanguage,
) -> Vec<SyntaxIssue> {
    let chars: Vec<char> = content.chars().collect();
    let mut lexer = Lexer {
        s: &chars,
        i: 0,
        line: 1,
        col: 1,
        lang: language,
        stack: Vec::new(),
        py_def: None,
        py_line_has_token: false,
    };
    match lexer.run() {
        Ok(()) => Vec::new(),
        Err((line, column, message)) => vec![SyntaxIssue {
            file: file_path.to_string(),
            line,
            column,
            message,
        }],
    }
}

type Issue = (usize, usize, String);

/// An open bracket; `template` holds the start of the enclosing template literal when the
/// bracket is a `${` substitution, so the literal resumes after the matching `}`.
struct Open {
    ch: char,
    line: usize,
    col: usize,
    template: Option<(usize, usize)>,
}

struct Lexer<'a> {
    s: &'a [char],
    i: usize,
    line: usize,
    col: usize,
    lang: SourceLanguage,
    stack: Vec<Open>,
    /// Python: position of a `def`/`class` header at bracket depth 0 still waiting for its `:`.
    py_def: Option<(usize, usize, &'static str)>,
    /// Python: whether the current logical line already has a token.
    py_line_has_token: bool,
}

const fn partner(close: char) -> char {
    match close {
        ')' => '(',
        ']' => '[',
        _ => '{',
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl Lexer<'_> {
    fn peek(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = *self.s.get(self.i)?;
        self.i += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn bump_n(&mut self, n: usize) {
        for _ in 0..n {
            if self.bump().is_none() {
                break;
            }
        }
    }

    fn run(&mut self) -> Result<(), Issue> {
        while let Some(c) = self.peek(0) {
            let (line, col) = (self.line, self.col);
            match c {
                '(' | '[' | '{' => {
                    self.bump();
                    self.token();
                    self.stack.push(Open {
                        ch: c,
                        line,
                        col,
                        template: None,
                    });
                }
                ')' | ']' | '}' => {
                    self.bump();
                    self.token();
                    let open = self.stack.pop().ok_or_else(|| {
                        (
                            line,
                            col,
                            format!(
                                "unexpected '{c}' with no matching '{}' before it",
                                partner(c)
                            ),
                        )
                    })?;
                    if open.ch != partner(c) {
                        return Err((
                            line,
                            col,
                            format!(
                                "'{c}' does not close the '{}' opened at line {}, column {}",
                                open.ch, open.line, open.col
                            ),
                        ));
                    }
                    if let Some(start) = open.template {
                        self.template_body(start)?;
                    }
                }
                '"' | '\'' => {
                    self.token();
                    self.quote(c)?;
                }
                '`' => {
                    self.token();
                    self.bump();
                    match self.lang {
                        SourceLanguage::TypeScript => self.template_body((line, col))?,
                        SourceLanguage::Go => self.until_char('`', (line, col), "raw string")?,
                        _ => {}
                    }
                }
                '/' if self.lang != SourceLanguage::Python => self.slash()?,
                '#' if self.lang == SourceLanguage::Python => self.skip_line(),
                // Python explicit line joining: the logical line continues.
                '\\' if self.lang == SourceLanguage::Python && self.peek(1) == Some('\n') => {
                    self.bump_n(2);
                }
                '\\' if self.lang == SourceLanguage::Python
                    && self.peek(1) == Some('\r')
                    && self.peek(2) == Some('\n') =>
                {
                    self.bump_n(3);
                }
                '\n' => {
                    self.bump();
                    self.end_python_line()?;
                }
                ':' => {
                    self.bump();
                    self.token();
                    if self.stack.is_empty() {
                        self.py_def = None;
                    }
                }
                c if is_ident(c) => self.word()?,
                c if c.is_whitespace() => {
                    self.bump();
                }
                _ => {
                    self.bump();
                    self.token();
                }
            }
        }
        self.end_python_line()?;
        if let Some(open) = self.stack.last() {
            return Err((
                open.line,
                open.col,
                match open.template {
                    Some(_) => "'${' in this template literal is never closed".to_string(),
                    None => format!("'{}' is never closed", open.ch),
                },
            ));
        }
        Ok(())
    }

    /// Marks that the current (Python) logical line has a token.
    fn token(&mut self) {
        self.py_line_has_token = true;
    }

    /// Python: at the end of a logical line outside brackets, a pending `def`/`class` header
    /// that never reached its `:` is an error.
    fn end_python_line(&mut self) -> Result<(), Issue> {
        if self.lang != SourceLanguage::Python || !self.stack.is_empty() {
            return Ok(());
        }
        self.py_line_has_token = false;
        match self.py_def.take() {
            Some((line, col, kw)) => Err((line, col, format!("'{kw}' header is missing its ':'"))),
            None => Ok(()),
        }
    }

    fn skip_line(&mut self) {
        while let Some(c) = self.peek(0) {
            if c == '\n' {
                break;
            }
            self.bump();
        }
    }

    fn word(&mut self) -> Result<(), Issue> {
        let (line, col) = (self.line, self.col);
        let first_on_line = !self.py_line_has_token;
        let start = self.i;
        while self.peek(0).is_some_and(is_ident) {
            self.bump();
        }
        self.token();
        let word: String = self.s[start..self.i].iter().collect();
        match self.lang {
            SourceLanguage::Rust if word == "r" || word == "br" => {
                let mut hashes = 0;
                while self.peek(hashes) == Some('#') {
                    hashes += 1;
                }
                if self.peek(hashes) == Some('"') {
                    self.bump_n(hashes + 1);
                    return self.rust_raw_string(hashes, (line, col));
                }
            }
            SourceLanguage::Python if self.stack.is_empty() => {
                if first_on_line && (word == "def" || word == "class") {
                    self.py_def = Some((line, col, if word == "def" { "def" } else { "class" }));
                } else if word == "def" && self.py_def.is_none() {
                    // `async def`: the header starts at `def`, which is not first on the line.
                    let prev: String = self.s[..start]
                        .iter()
                        .rev()
                        .skip_while(|c| c.is_whitespace())
                        .take(5)
                        .collect();
                    if prev == "cnysa" {
                        self.py_def = Some((line, col, "def"));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn rust_raw_string(&mut self, hashes: usize, start: (usize, usize)) -> Result<(), Issue> {
        while let Some(c) = self.bump() {
            if c == '"' && (0..hashes).all(|k| self.peek(k) == Some('#')) {
                self.bump_n(hashes);
                return Ok(());
            }
        }
        Err((start.0, start.1, "raw string is never closed".to_string()))
    }

    /// Handles a `"` or `'` at the cursor.
    fn quote(&mut self, q: char) -> Result<(), Issue> {
        let start = (self.line, self.col);
        if q == '\'' && self.lang == SourceLanguage::Rust {
            return self.rust_char_or_lifetime(start);
        }
        if self.lang == SourceLanguage::Python && self.peek(1) == Some(q) && self.peek(2) == Some(q)
        {
            self.bump_n(3);
            while let Some(c) = self.bump() {
                if c == '\\' {
                    self.bump();
                } else if c == q && self.peek(0) == Some(q) && self.peek(1) == Some(q) {
                    self.bump_n(2);
                    return Ok(());
                }
            }
            return Err((
                start.0,
                start.1,
                "triple-quoted string is never closed".to_string(),
            ));
        }
        self.bump();
        // Rust strings may span lines; every other language ends a quoted literal at the newline.
        let multiline = self.lang == SourceLanguage::Rust;
        while let Some(c) = self.peek(0) {
            if c == '\n' && !multiline {
                break;
            }
            self.bump();
            if c == '\\' {
                self.bump();
            } else if c == q {
                return Ok(());
            }
        }
        Err((start.0, start.1, "string is never closed".to_string()))
    }

    /// Rust `'`: a char literal (`'a'`, `'\n'`, `'\u{1F600}'`) or a lifetime/label (`'a`).
    fn rust_char_or_lifetime(&mut self, start: (usize, usize)) -> Result<(), Issue> {
        if self.peek(1) == Some('\\') {
            self.bump_n(3);
            for _ in 0..10 {
                match self.bump() {
                    Some('\'') => return Ok(()),
                    Some('\n') | None => break,
                    Some(_) => {}
                }
            }
            return Err((
                start.0,
                start.1,
                "character literal is never closed".to_string(),
            ));
        }
        if self.peek(2) == Some('\'') && self.peek(1).is_some_and(|c| c != '\n') {
            self.bump_n(3);
            return Ok(());
        }
        // Lifetime or loop label: the identifier after it is read as a word.
        self.bump();
        Ok(())
    }

    /// Reads to the closing `end` (no escapes), for Go raw strings.
    fn until_char(&mut self, end: char, start: (usize, usize), what: &str) -> Result<(), Issue> {
        while let Some(c) = self.bump() {
            if c == end {
                return Ok(());
            }
        }
        Err((start.0, start.1, format!("{what} is never closed")))
    }

    /// Reads the body of a JS/TS template literal up to its closing backtick, or up to a `${`
    /// substitution, which is pushed as an open bracket and resumes the literal when closed.
    fn template_body(&mut self, start: (usize, usize)) -> Result<(), Issue> {
        while let Some(c) = self.peek(0) {
            let (line, col) = (self.line, self.col);
            self.bump();
            match c {
                '\\' => {
                    self.bump();
                }
                '`' => return Ok(()),
                '$' if self.peek(0) == Some('{') => {
                    self.bump();
                    self.stack.push(Open {
                        ch: '{',
                        line,
                        col,
                        template: Some(start),
                    });
                    return Ok(());
                }
                _ => {}
            }
        }
        Err((
            start.0,
            start.1,
            "template literal is never closed".to_string(),
        ))
    }

    /// `/`: a line comment, a block comment, a regex literal (TypeScript) or division.
    fn slash(&mut self) -> Result<(), Issue> {
        let start = (self.line, self.col);
        match self.peek(1) {
            Some('/') => {
                self.skip_line();
                Ok(())
            }
            Some('*') => {
                self.bump_n(2);
                let nested = self.lang == SourceLanguage::Rust;
                let mut depth = 1usize;
                while let Some(c) = self.bump() {
                    if c == '*' && self.peek(0) == Some('/') {
                        self.bump();
                        depth -= 1;
                        if depth == 0 {
                            return Ok(());
                        }
                    } else if nested && c == '/' && self.peek(0) == Some('*') {
                        self.bump();
                        depth += 1;
                    }
                }
                Err((
                    start.0,
                    start.1,
                    "block comment is never closed".to_string(),
                ))
            }
            _ => {
                if self.lang == SourceLanguage::TypeScript && self.regex_allowed() {
                    if let Some(len) = self.regex_len() {
                        self.bump_n(len);
                        self.token();
                        return Ok(());
                    }
                }
                self.bump();
                self.token();
                Ok(())
            }
        }
    }

    /// Whether a `/` at the cursor starts a regex literal rather than a division, judged by
    /// the previous significant character or keyword.
    fn regex_allowed(&self) -> bool {
        let before = &self.s[..self.i];
        let Some(pos) = before.iter().rposition(|c| !c.is_whitespace()) else {
            return true;
        };
        let prev = before[pos];
        if is_ident(prev) {
            let start = before[..=pos]
                .iter()
                .rposition(|c| !is_ident(*c))
                .map_or(0, |p| p + 1);
            let word: String = before[start..=pos].iter().collect();
            return matches!(
                word.as_str(),
                "return"
                    | "typeof"
                    | "case"
                    | "do"
                    | "else"
                    | "in"
                    | "of"
                    | "new"
                    | "delete"
                    | "void"
                    | "throw"
                    | "yield"
                    | "await"
            );
        }
        !matches!(prev, ')' | ']' | '"' | '\'' | '`' | '.')
    }

    /// Length of the regex literal at the cursor (`/…/flags`), or `None` when it does not end
    /// on this line, in which case the `/` is treated as a division. The look-ahead is capped
    /// so a crafted line full of `/` cannot make the check quadratic.
    fn regex_len(&self) -> Option<usize> {
        const MAX_REGEX_CHARS: usize = 4096;
        let mut j = self.i + 1;
        let mut in_class = false;
        loop {
            if j - self.i > MAX_REGEX_CHARS {
                return None;
            }
            match *self.s.get(j)? {
                '\n' => return None,
                '\\' => j += 1,
                '[' => in_class = true,
                ']' => in_class = false,
                '/' if !in_class => break,
                _ => {}
            }
            j += 1;
        }
        j += 1;
        while self.s.get(j).is_some_and(|c| c.is_ascii_alphabetic()) {
            j += 1;
        }
        Some(j - self.i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(src: &str, lang: SourceLanguage) -> Option<SyntaxIssue> {
        check_source_syntax("f", src, lang).into_iter().next()
    }

    #[test]
    fn valid_sources_have_no_issue() {
        let ts = "const re = /[)(]\\//g; const t = `a ${b({ c: '}' })} d`; // ) \n/* ( */ x = a / b / c;";
        assert_eq!(issue(ts, SourceLanguage::TypeScript), None);
        let rs = "fn f<'a>(x: &'a str) -> char { let c = '}'; let e = '\\''; let r = r#\"(\"#; 'outer: loop { break 'outer; } /* /* ( */ */ c }";
        assert_eq!(issue(rs, SourceLanguage::Rust), None);
        let py = "@mcp.tool()\nasync def f(x: int = 1,\n      y: str = \")\") -> dict[str, int]:\n    \"\"\"Doc (with\n    paren.\"\"\"\n    return {}  # )\nclass A(B): pass\n";
        assert_eq!(issue(py, SourceLanguage::Python), None);
        let go = "s := `raw ( text` + \"q\" + string('}') // (\n";
        assert_eq!(issue(go, SourceLanguage::Go), None);
    }

    #[test]
    fn deleted_bracket_is_reported() {
        let found = issue("f(a, {b: 1);", SourceLanguage::TypeScript).unwrap();
        assert_eq!((found.line, found.column), (1, 11));
        assert!(found.message.contains("does not close"), "{found:?}");
        let found = issue("f(a, g(b);\n", SourceLanguage::Go).unwrap();
        assert!(found.message.contains("never closed"), "{found:?}");
        let found = issue("x)", SourceLanguage::Rust).unwrap();
        assert!(found.message.contains("unexpected"), "{found:?}");
    }

    #[test]
    fn unclosed_literals_are_reported() {
        assert!(issue("let s = \"abc;\nf();", SourceLanguage::TypeScript).is_some());
        assert!(issue("x = `abc ${y}", SourceLanguage::TypeScript).is_some());
        assert!(issue("/* never", SourceLanguage::Go).is_some());
        assert!(issue("let s = r#\"abc\";", SourceLanguage::Rust).is_some());
        assert!(issue("def f():\n    \"\"\"doc\n", SourceLanguage::Python).is_some());
    }

    #[test]
    fn python_header_without_colon_is_reported() {
        let found = issue("def f(x)\n    return x\n", SourceLanguage::Python).unwrap();
        assert_eq!(found.line, 1);
        assert!(found.message.contains("def"), "{found:?}");
        assert_eq!(issue("def f(x): return x\n", SourceLanguage::Python), None);
    }
}
