//! Tree-sitter extraction, one module per language family.

mod python;
mod rust;
mod web;

use std::collections::HashMap;

use sha2::{Digest, Sha256};
use tree_sitter::{Language, Node, Parser};
use windagent_protocol::v3::GraphLanguage;

use crate::facts::{
    CallFacts, Callee, ControlFacts, FileFacts, Receiver, SIGNATURE_MAX_CHARS, SNIPPET_MAX_CHARS,
    TEXT_MAX_CHARS,
};

/// Files larger than this are not extracted: empty facts with `partial = true`.
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

/// Language of a path by extension, or `None` when it is not indexed.
#[must_use]
pub fn language_of(path: &str) -> Option<GraphLanguage> {
    let extension = path.rsplit_once('.')?.1;
    Some(match extension {
        "rs" => GraphLanguage::Rust,
        "ts" | "mts" | "cts" => GraphLanguage::Typescript,
        "tsx" => GraphLanguage::Tsx,
        "js" | "jsx" | "mjs" | "cjs" => GraphLanguage::Javascript,
        "py" | "pyi" => GraphLanguage::Python,
        _ => return None,
    })
}

/// Extracts the facts of one file. Never fails: a syntax error sets
/// [`FileFacts::partial`] and keeps what could be read.
#[must_use]
pub fn extract(path: &str, language: GraphLanguage, text: &str) -> FileFacts {
    let path = path.replace('\\', "/");
    let content_hash = sha256_hex(text.as_bytes());
    let lines = u32::try_from(text.lines().count()).unwrap_or(u32::MAX);
    let empty = |path: String, partial: bool| FileFacts {
        path,
        language,
        content_hash: content_hash.clone(),
        lines,
        partial,
        symbols: Vec::new(),
        calls: Vec::new(),
        imports: Vec::new(),
        fields: Vec::new(),
        channels: Vec::new(),
    };
    if text.len() > MAX_FILE_BYTES {
        return empty(path, true);
    }
    let Some(grammar) = grammar(language) else {
        return empty(path, true);
    };
    let mut parser = Parser::new();
    if parser.set_language(&grammar).is_err() {
        return empty(path, true);
    }
    let Some(tree) = parser.parse(text, None) else {
        return empty(path, true);
    };
    let root = tree.root_node();
    let mut facts = empty(path, root.has_error());
    match language {
        GraphLanguage::Rust => rust::extract(root, text, &mut facts),
        GraphLanguage::Typescript | GraphLanguage::Tsx | GraphLanguage::Javascript => {
            let test_file = is_web_test_file(&facts.path);
            web::extract(root, text, &mut facts, test_file);
        }
        GraphLanguage::Python => python::extract(root, text, &mut facts),
    }
    facts
}

fn is_web_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    [".test.", ".spec."]
        .iter()
        .any(|marker| name.contains(marker))
}

fn grammar(language: GraphLanguage) -> Option<Language> {
    Some(match language {
        GraphLanguage::Rust => tree_sitter_rust::LANGUAGE.into(),
        GraphLanguage::Typescript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        GraphLanguage::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        GraphLanguage::Javascript => tree_sitter_javascript::LANGUAGE.into(),
        GraphLanguage::Python => tree_sitter_python::LANGUAGE.into(),
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// Depth-first walk with an explicit cursor: `visit(node, true)` runs before
/// a node's children and `visit(node, false)` after them. No recursion, so
/// generated files with very deep trees cannot overflow the stack.
pub(crate) fn walk_tree<'t>(root: Node<'t>, mut visit: impl FnMut(Node<'t>, bool)) {
    let mut cursor = root.walk();
    let mut entering = true;
    loop {
        let node = cursor.node();
        if entering {
            visit(node, true);
            if cursor.goto_first_child() {
                continue;
            }
        }
        visit(node, false);
        if cursor.goto_next_sibling() {
            entering = true;
            continue;
        }
        if cursor.goto_parent() {
            entering = false;
            continue;
        }
        break;
    }
}

pub(crate) fn text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    src.get(node.byte_range()).unwrap_or("")
}

pub(crate) fn slice(src: &str, start: usize, end: usize) -> &str {
    if start <= end {
        src.get(start..end).unwrap_or("")
    } else {
        ""
    }
}

pub(crate) fn line_of(node: Node<'_>) -> u32 {
    u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX)
}

pub(crate) fn line_col(node: Node<'_>) -> (u32, u32) {
    let pos = node.start_position();
    (
        u32::try_from(pos.row + 1).unwrap_or(u32::MAX),
        u32::try_from(pos.column + 1).unwrap_or(u32::MAX),
    )
}

/// Truncates to `max` chars without splitting a UTF-8 sequence.
pub(crate) fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

/// Collapses every whitespace run into one space and trims.
pub(crate) fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            pending = !out.is_empty();
        } else {
            if pending {
                out.push(' ');
                pending = false;
            }
            out.push(ch);
        }
    }
    out
}

/// Single-line, redacted text clipped to `max` chars.
pub(crate) fn clean(s: &str, max: usize) -> String {
    clip_chars(&redact_secrets(&collapse_ws(s)), max)
}

pub(crate) fn clean_snippet(s: &str) -> String {
    clean(s, SNIPPET_MAX_CHARS)
}

pub(crate) fn clean_signature(s: &str) -> String {
    clean(s, SIGNATURE_MAX_CHARS)
}

pub(crate) fn clean_arg(s: &str) -> String {
    clean(s, TEXT_MAX_CHARS)
}

fn is_secret_key(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    const WORDS: [&str; 5] = ["password", "token", "secret", "api_key", "apikey"];
    WORDS.iter().any(|w| lower == *w || lower.ends_with(w))
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_annotation_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b' '
                | b'\t'
                | b'.'
                | b':'
                | b'<'
                | b'>'
                | b'['
                | b']'
                | b'|'
                | b'&'
                | b'\''
                | b'?'
                | b'!'
        )
}

/// Replaces string literals assigned to or paired with secret-looking keys by
/// `"…"`, so credentials never reach snippets, arguments or signatures.
pub(crate) fn redact_secrets(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if !is_ident_byte(b) || (i > 0 && is_ident_byte(bytes[i - 1])) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_ident_byte(bytes[i]) {
            i += 1;
        }
        let key = &input[start..i];
        if !is_secret_key(key) {
            continue;
        }
        // A quoted key (`"password": "x"`) closes its quote before the separator.
        let mut k = i;
        if start > 0 && matches!(bytes[start - 1], b'"' | b'\'' | b'`') {
            let q = bytes[start - 1];
            if k < bytes.len() && bytes[k] == q {
                k += 1;
            }
        }
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if k >= bytes.len() || (bytes[k] != b':' && bytes[k] != b'=') {
            continue;
        }
        if bytes[k] == b'=' && k + 1 < bytes.len() && bytes[k + 1] == b'>' {
            continue;
        }
        let separator = bytes[k];
        k += 1;
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if separator == b':' && !matches!(bytes.get(k), Some(b'"' | b'\'' | b'`')) {
            // Annotated assignment such as `password: str = "x"` or
            // `password: string = "x"`: skip the type up to `=`.
            let mut t = k;
            let limit = bytes.len().min(k + 96);
            while t < limit && is_annotation_byte(bytes[t]) {
                if bytes[t] == b'='
                    && bytes.get(t + 1) != Some(&b'>')
                    && bytes.get(t + 1) != Some(&b'=')
                {
                    break;
                }
                t += 1;
            }
            if t < limit
                && bytes[t] == b'='
                && bytes.get(t + 1) != Some(&b'>')
                && bytes.get(t + 1) != Some(&b'=')
            {
                k = t + 1;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
            }
        }
        let Some(&quote) = bytes.get(k) else {
            continue;
        };
        if !matches!(quote, b'"' | b'\'' | b'`') {
            continue;
        }
        let lit_start = k;
        let mut j = k + 1;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j += 2;
                continue;
            }
            if bytes[j] == quote {
                j += 1;
                break;
            }
            j += 1;
        }
        j = j.min(bytes.len());
        out.push_str(&input[copied..lit_start]);
        out.push_str("\"…\"");
        copied = j;
        i = j;
    }
    out.push_str(&input[copied..]);
    out
}

/// Removes Rust references and lifetimes: `&'a mut Vec<u8>` becomes `Vec<u8>`.
pub(crate) fn strip_references(type_text: &str) -> String {
    let mut out = String::with_capacity(type_text.len());
    let chars: Vec<char> = type_text.chars().collect();
    let mut i = 0;
    let mut after_amp = false;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '&' {
            after_amp = true;
            i += 1;
            continue;
        }
        if ch == '\'' {
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            continue;
        }
        if after_amp && ch.is_whitespace() {
            i += 1;
            continue;
        }
        if after_amp && ch == 'm' {
            let rest: String = chars[i..chars.len().min(i + 3)].iter().collect();
            if rest == "mut"
                && chars
                    .get(i + 3)
                    .is_none_or(|c| !c.is_alphanumeric() && *c != '_')
            {
                i += 3;
                while i < chars.len() && chars[i].is_whitespace() {
                    i += 1;
                }
                after_amp = false;
                continue;
            }
        }
        after_amp = false;
        out.push(ch);
        i += 1;
    }
    collapse_ws(&out)
}

pub(crate) struct Binding {
    pub name: String,
    pub type_text: Option<String>,
    pub visible_from: usize,
    /// The binding name is itself an extracted symbol (nested function/class).
    pub symbol: bool,
}

/// True when the nearest binding for `name` before `pos` is a plain local,
/// parameter or destructuring target rather than an extracted symbol.
pub(crate) fn is_shadowed(scopes: &[Vec<Binding>], name: &str, pos: usize) -> bool {
    for scope in scopes.iter().rev() {
        for binding in scope.iter().rev() {
            if binding.name == name && binding.visible_from <= pos {
                return !binding.symbol;
            }
        }
    }
    false
}

pub(crate) fn lookup_type(scopes: &[Vec<Binding>], name: &str, pos: usize) -> Option<String> {
    for scope in scopes.iter().rev() {
        for binding in scope.iter().rev() {
            if binding.name == name && binding.visible_from <= pos {
                return binding.type_text.clone();
            }
        }
    }
    None
}

pub(crate) enum RawReceiver {
    SelfValue,
    SelfField(Vec<String>),
    Local {
        name: String,
        type_text: Option<String>,
        fields: Vec<String>,
    },
    CallResultNode(usize),
    Other,
}

pub(crate) enum RawCallee {
    Bare,
    Path(String),
    Method(RawReceiver),
    Jsx,
}

pub(crate) struct RawCall {
    /// `Node::id()` for calls read from a call node; `None` for calls found
    /// inside macro token trees.
    pub key: Option<usize>,
    pub name: String,
    pub callee: RawCallee,
    pub line: u32,
    pub column: u32,
    pub start_byte: usize,
    pub enclosing: Option<u32>,
    pub snippet: String,
    pub control: Vec<ControlFacts>,
    pub awaited: bool,
    pub args: Vec<String>,
    pub bound_to: Option<String>,
    pub shadowed: bool,
}

pub(crate) fn finish_calls(mut raw: Vec<RawCall>) -> Vec<CallFacts> {
    raw.sort_by_key(|call| (call.line, call.column, call.start_byte));
    let mut index_by_node: HashMap<usize, u32> = HashMap::new();
    for (index, call) in raw.iter().enumerate() {
        if let Some(key) = call.key {
            index_by_node.insert(key, u32::try_from(index).unwrap_or(u32::MAX));
        }
    }
    raw.into_iter()
        .map(|call| CallFacts {
            enclosing: call.enclosing,
            name: call.name,
            callee: match call.callee {
                RawCallee::Bare => Callee::Bare,
                RawCallee::Path(path) => Callee::Path(path),
                RawCallee::Jsx => Callee::Jsx,
                RawCallee::Method(receiver) => Callee::Method(match receiver {
                    RawReceiver::SelfValue => Receiver::SelfValue,
                    RawReceiver::SelfField(fields) => Receiver::SelfField(fields),
                    RawReceiver::Local {
                        name,
                        type_text,
                        fields,
                    } => Receiver::Local {
                        name,
                        type_text,
                        fields,
                    },
                    RawReceiver::CallResultNode(key) => index_by_node
                        .get(&key)
                        .copied()
                        .map_or(Receiver::Other, Receiver::CallResult),
                    RawReceiver::Other => Receiver::Other,
                }),
            },
            line: call.line,
            column: call.column,
            snippet: call.snippet,
            control: call.control,
            awaited: call.awaited,
            args: call.args,
            bound_to: call.bound_to,
            shadowed: call.shadowed,
        })
        .collect()
}

/// Content of a simple string literal (quotes stripped), or `None` when the
/// node is not a plain, non-interpolated literal.
pub(crate) fn string_literal_content(src: &str, node: Node<'_>) -> Option<String> {
    let raw = text(node, src).trim();
    let inner = if let Some(rest) = raw.strip_prefix('"') {
        rest.strip_suffix('"')?
    } else if let Some(rest) = raw.strip_prefix('\'') {
        rest.strip_suffix('\'')?
    } else if let Some(rest) = raw.strip_prefix('`') {
        let inner = rest.strip_suffix('`')?;
        if inner.contains("${") {
            return None;
        }
        inner
    } else {
        let rest = raw
            .strip_prefix("r#\"")
            .or_else(|| raw.strip_prefix("r\""))?;
        rest.rsplit_once('"').map(|(before, _)| before)?
    };
    if inner.is_empty() || inner.contains('\n') || inner.contains('\r') {
        return None;
    }
    Some(inner.to_string())
}
