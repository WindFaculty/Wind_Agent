//! What one file says about itself, before anything is resolved.

use serde::{Deserialize, Serialize};
use windagent_protocol::v3::{GraphControlKind, GraphLanguage, GraphSymbolKind};

/// Longest call-site snippet kept, in chars.
pub const SNIPPET_MAX_CHARS: usize = 120;
/// Longest signature kept, in chars.
pub const SIGNATURE_MAX_CHARS: usize = 200;
/// Longest argument or condition text kept, in chars.
pub const TEXT_MAX_CHARS: usize = 80;

/// Syntax facts of one file. Pure function of `(path, text)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFacts {
    /// Workspace-relative path with `/` separators.
    pub path: String,
    pub language: GraphLanguage,
    /// Lowercase hex SHA-256 of the file bytes.
    pub content_hash: String,
    pub lines: u32,
    /// The parser had to recover from a syntax error.
    pub partial: bool,
    pub symbols: Vec<SymbolFacts>,
    pub calls: Vec<CallFacts>,
    pub imports: Vec<ImportFacts>,
    /// Struct/class fields and their declared types, for receiver typing.
    pub fields: Vec<FieldFacts>,
    /// JSON-RPC method names and event names found as literals.
    pub channels: Vec<ChannelFacts>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolFacts {
    pub name: String,
    /// `impl` type, trait or class that contains a method.
    pub owner: Option<String>,
    /// Trait of a Rust `impl Trait for Type` block.
    pub trait_name: Option<String>,
    pub kind: GraphSymbolKind,
    /// 1-based, inclusive.
    pub start_line: u32,
    pub end_line: u32,
    pub signature: String,
    pub exported: bool,
    /// Test function, or any symbol inside a `#[cfg(test)]` module.
    pub is_test: bool,
    /// Parameters in order, without `self`.
    pub params: Vec<ParamFacts>,
    /// Declared return type with references removed, e.g. `Result<Graph, E>`.
    pub return_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamFacts {
    pub name: String,
    pub type_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldFacts {
    pub owner: String,
    pub name: String,
    pub type_text: String,
}

/// How the callee was written at the call site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Callee {
    /// `name(..)`.
    Bare,
    /// `a::b::name(..)`; the qualifier as written, e.g. `Self`, `crate::x`.
    Path(String),
    /// `receiver.name(..)`.
    Method(Receiver),
    /// `<Name .../>`.
    Jsx,
}

/// What syntax alone tells about a method receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Receiver {
    /// `self` / `this`.
    SelfValue,
    /// `self.a.b` gives `["a", "b"]`.
    SelfField(Vec<String>),
    /// Local or parameter. `type_text` when declared or initialised by a
    /// constructor (`T::new(..)`, `T { .. }`, `new T()`), nearest binding
    /// before the call wins; `fields` for `x.a.b`.
    Local {
        name: String,
        type_text: Option<String>,
        fields: Vec<String>,
    },
    /// Result of another call: index into [`FileFacts::calls`].
    CallResult(u32),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallFacts {
    /// Index into [`FileFacts::symbols`]; `None` at module level. The
    /// innermost named function wins; closures belong to their function.
    pub enclosing: Option<u32>,
    pub name: String,
    pub callee: Callee,
    /// 1-based position of the callee *name* token; `column` counts UTF-8
    /// bytes (used to match type information from a language server).
    pub line: u32,
    pub column: u32,
    pub snippet: String,
    /// Enclosing control constructs inside the function, outermost first.
    pub control: Vec<ControlFacts>,
    pub awaited: bool,
    pub args: Vec<String>,
    /// `let x = call()`, `x = call()`, `const {a} = call()`; `return` when
    /// the value is returned.
    pub bound_to: Option<String>,
    /// The bare/Jsx callee name is shadowed by a local binding that is not
    /// itself an extracted symbol.
    #[serde(default)]
    pub shadowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlFacts {
    pub kind: GraphControlKind,
    pub label: String,
    pub line: u32,
}

/// One imported or re-exported name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportFacts {
    /// Module path as written: `crate::graph`, `../ipc/client`, `.pkg.mod`.
    pub module: String,
    /// Name in the module; `*` for a glob or namespace import, `default` for
    /// a default import.
    pub imported: String,
    /// Name in this file (after `as`).
    pub local: String,
    pub reexport: bool,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelRole {
    /// UI side: `host.call("x/y", ..)`, `invoke("name")`.
    Request,
    /// `pub const X: &str = "x/y"`; `symbol` is the constant's name.
    Name,
    /// `router.register(X, .., |ctx, p| handler(ctx, p))` or
    /// `#[tauri::command]`; `symbol` is the handler's name.
    Handler,
    Emit,
    Subscribe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelFacts {
    pub role: ChannelRole,
    /// The literal, or the constant's identifier when a constant is used.
    pub channel: String,
    pub symbol: Option<String>,
    pub enclosing: Option<u32>,
    pub line: u32,
    pub snippet: String,
}
