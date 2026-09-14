//! P17.4 deterministic parsers. Tree-sitter produces language facts; LLMs
//! never create L1.

pub mod manifest;
pub mod markdown;
mod python;
mod rust;

use wind_code_intelligence::{
    DocumentationRecord, ImportRecord, Language, ParseStatus, SymbolId, SymbolRecord, TestRecord,
};

/// A call site whose callee could not be resolved inside the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallMention {
    pub caller: SymbolId,
    pub callee: String,
}

/// A type/name usage whose target could not be resolved inside the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceMention {
    pub from: SymbolId,
    pub target: String,
}

/// A `mod foo;` declaration that points at another file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDecl {
    pub name: String,
    pub line: u32,
}

/// An `impl ... for ...` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplMention {
    pub type_name: String,
    pub trait_name: Option<String>,
}

/// Everything one parsed source file yields.
#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub symbols: Vec<SymbolRecord>,
    pub imports: Vec<ImportRecord>,
    pub tests: Vec<TestRecord>,
    pub module_decls: Vec<ModuleDecl>,
    pub calls: Vec<CallMention>,
    pub references: Vec<ReferenceMention>,
    pub impls: Vec<ImplMention>,
    pub parse_status: ParseStatus,
}

impl Default for ParsedFile {
    fn default() -> Self {
        Self {
            symbols: Vec::new(),
            imports: Vec::new(),
            tests: Vec::new(),
            module_decls: Vec::new(),
            calls: Vec::new(),
            references: Vec::new(),
            impls: Vec::new(),
            parse_status: ParseStatus::Parsed,
        }
    }
}

/// Parse one source file, or `None` when the language has no parser yet.
pub fn parse_source(path: &str, language: Language, content: &str) -> Option<ParsedFile> {
    match language {
        Language::Rust => Some(rust::parse_rust(path, content)),
        Language::Python => Some(python::parse_python(path, content)),
    }
}

/// Detect documentation and extract its headings plus routing targets.
pub fn parse_documentation(path: &str, content: &str) -> DocumentationRecord {
    markdown::parse_documentation(path, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_parser_reports_symbols_and_imports() {
        let parsed = parse_source(
            "src/lib.rs",
            Language::Rust,
            "use crate::b::Widget;\npub struct Thing { widget: Widget }\n",
        )
        .expect("rust parser");
        assert_eq!(parsed.symbols.len(), 1);
        assert_eq!(parsed.symbols[0].name, "Thing");
        assert_eq!(parsed.imports.len(), 1);
        assert!(parsed.imports[0].target.contains("crate::b::Widget"));
    }

    #[test]
    fn python_parser_is_wired() {
        let parsed =
            parse_source("a.py", Language::Python, "def f(): pass\n").expect("python parser");
        assert_eq!(parsed.symbols.len(), 1);
        assert_eq!(parsed.symbols[0].name, "f");
    }
}
