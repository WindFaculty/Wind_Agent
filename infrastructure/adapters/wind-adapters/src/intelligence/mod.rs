//! Code Intelligence adapters (P17.2): workspace scan, Tree-sitter parsing,
//! incremental indexing and the local `.wind/intelligence/` persistence. The
//! core capability `wind-code-intelligence` never touches the filesystem or a
//! database; every mechanic lives here. P18.4 adds the L3 architecture facts
//! mapping consumed by the Context Planner.

pub mod architecture;
pub mod index;
pub mod parser;
pub mod persistence;
pub mod workspace;

pub use wind_code_intelligence::IntelligenceError;

use parser::{CallMention, ImplMention, ModuleDecl, ReferenceMention};
use wind_code_intelligence::{
    ConfigRecord, DocumentationRecord, FileRecord, ImportRecord, PackageRecord, SymbolRecord,
    TestRecord,
};

/// All raw facts for one file, exactly as persistence stores them. Cross-file
/// relations are resolved in memory when the snapshot loads.
#[derive(Debug, Clone)]
pub struct FileFacts {
    pub file: FileRecord,
    pub symbols: Vec<SymbolRecord>,
    pub imports: Vec<ImportRecord>,
    pub tests: Vec<TestRecord>,
    pub module_decls: Vec<ModuleDecl>,
    pub calls: Vec<CallMention>,
    pub references: Vec<ReferenceMention>,
    pub impls: Vec<ImplMention>,
    pub config: Option<ConfigRecord>,
    pub documentation: Option<DocumentationRecord>,
    pub package: Option<PackageRecord>,
}
