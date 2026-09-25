//! Tree-sitter Rust parser (P17.4). Deterministic: same bytes, same facts.

use super::{CallMention, ImplMention, ModuleDecl, ParsedFile, ReferenceMention};
use tree_sitter::{Node, Parser};
use wind_code_intelligence::{
    language, ByteRange, FactOrigin, ImportRecord, LineRange, ParseStatus, SymbolId, SymbolKind,
    SymbolRecord, TestKind, TestRecord, Visibility,
};

const MAX_SIGNATURE_LEN: usize = 512;

/// Parse one Rust source file into L1 facts and unresolved mentions.
pub fn parse_rust(path: &str, content: &str) -> ParsedFile {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .is_err()
    {
        return ParsedFile {
            parse_status: ParseStatus::Failed,
            ..ParsedFile::default()
        };
    }
    let Some(tree) = parser.parse(content, None) else {
        return ParsedFile {
            parse_status: ParseStatus::Failed,
            ..ParsedFile::default()
        };
    };
    let root = tree.root_node();
    let bytes = content.as_bytes();
    let mut collector = Collector::new(path, bytes);
    collector.walk_container(root, None, "", &[]);
    collector.collect_mentions(root);
    let mut parsed = collector.into_parsed();
    parsed.parse_status = if root.has_error() {
        ParseStatus::Partial
    } else {
        ParseStatus::Parsed
    };
    parsed
}

struct Collector<'a> {
    path: &'a str,
    bytes: &'a [u8],
    symbols: Vec<SymbolRecord>,
    imports: Vec<ImportRecord>,
    tests: Vec<TestRecord>,
    module_decls: Vec<ModuleDecl>,
    impls: Vec<ImplMention>,
    calls: Vec<CallMention>,
    references: Vec<ReferenceMention>,
}

impl<'a> Collector<'a> {
    fn new(path: &'a str, bytes: &'a [u8]) -> Self {
        Self {
            path,
            bytes,
            symbols: Vec::new(),
            imports: Vec::new(),
            tests: Vec::new(),
            module_decls: Vec::new(),
            impls: Vec::new(),
            calls: Vec::new(),
            references: Vec::new(),
        }
    }

    fn into_parsed(self) -> ParsedFile {
        ParsedFile {
            symbols: self.symbols,
            imports: self.imports,
            tests: self.tests,
            module_decls: self.module_decls,
            calls: self.calls,
            references: self.references,
            impls: self.impls,
            parse_status: ParseStatus::Parsed,
        }
    }

    /// Walk one container (file, `mod {}`, `impl {}`, `trait {}`) collecting
    /// item symbols, imports, tests and impl declarations.
    fn walk_container(
        &mut self,
        container: Node<'_>,
        parent: Option<SymbolId>,
        qualified_prefix: &str,
        module_prefix: &[String],
    ) {
        let mut pending_attrs: Vec<String> = Vec::new();
        let mut cursor = container.walk();
        for child in container.named_children(&mut cursor) {
            match child.kind() {
                "attribute_item" => {
                    if let Some(name) = attribute_name(child, self.bytes) {
                        pending_attrs.push(name);
                    }
                    continue;
                }
                "use_declaration" => {
                    self.add_import(child);
                    pending_attrs.clear();
                }
                "mod_item" => {
                    let name = self.field_text(child, "name").unwrap_or_default();
                    if name.is_empty() {
                        pending_attrs.clear();
                        continue;
                    }
                    let qualified = join_prefix(qualified_prefix, &name);
                    let symbol = self.make_symbol(
                        child,
                        SymbolKind::Module,
                        name.clone(),
                        parent.clone(),
                        qualified_prefix,
                    );
                    let mut module = module_prefix.to_vec();
                    module.push(name.clone());
                    if let Some(body) = child.child_by_field_name("body") {
                        self.walk_container(
                            body,
                            Some(symbol.symbol_id.clone()),
                            &qualified,
                            &module,
                        );
                    } else {
                        self.module_decls.push(ModuleDecl {
                            name,
                            line: line_of(child),
                        });
                    }
                    pending_attrs.clear();
                }
                "struct_item" | "enum_item" | "const_item" | "static_item" | "type_item"
                | "macro_definition" => {
                    let kind = match child.kind() {
                        "struct_item" => SymbolKind::Struct,
                        "enum_item" => SymbolKind::Enum,
                        "const_item" => SymbolKind::Const,
                        "static_item" => SymbolKind::Static,
                        "type_item" => SymbolKind::TypeAlias,
                        _ => SymbolKind::Macro,
                    };
                    let name = self.field_text(child, "name").unwrap_or_default();
                    if !name.is_empty() {
                        self.make_symbol(child, kind, name, parent.clone(), qualified_prefix);
                    }
                    pending_attrs.clear();
                }
                "trait_item" => {
                    let name = self.field_text(child, "name").unwrap_or_default();
                    if name.is_empty() {
                        pending_attrs.clear();
                        continue;
                    }
                    let qualified = join_prefix(qualified_prefix, &name);
                    let symbol = self.make_symbol(
                        child,
                        SymbolKind::Trait,
                        name,
                        parent.clone(),
                        qualified_prefix,
                    );
                    if let Some(body) = child.child_by_field_name("body") {
                        self.walk_container(
                            body,
                            Some(symbol.symbol_id),
                            &qualified,
                            module_prefix,
                        );
                    }
                    pending_attrs.clear();
                }
                "function_item" | "function_signature_item" => {
                    let name = self.field_text(child, "name").unwrap_or_default();
                    if !name.is_empty() {
                        let symbol = self.make_symbol(
                            child,
                            SymbolKind::Function,
                            name,
                            parent.clone(),
                            qualified_prefix,
                        );
                        if child.kind() == "function_item"
                            && pending_attrs.iter().any(|attr| attr == "test")
                        {
                            let kind = if language::is_test_path(self.path) {
                                TestKind::Integration
                            } else {
                                TestKind::Unit
                            };
                            self.tests.push(TestRecord {
                                path: self.path.to_string(),
                                name: symbol.name.clone(),
                                qualified_name: symbol.qualified_name.clone(),
                                line: symbol.line_range.start,
                                kind,
                            });
                        }
                    }
                    pending_attrs.clear();
                }
                "impl_item" => {
                    let type_name =
                        normalize_type_name(self.field_text(child, "type").unwrap_or_default());
                    let trait_name = self
                        .field_text(child, "trait")
                        .map(normalize_type_name)
                        .filter(|name| !name.is_empty());
                    if !type_name.is_empty() {
                        let qualified = join_prefix(qualified_prefix, &type_name);
                        let symbol = self.make_symbol(
                            child,
                            SymbolKind::Impl,
                            type_name.clone(),
                            parent.clone(),
                            qualified_prefix,
                        );
                        self.impls.push(ImplMention {
                            type_name,
                            trait_name,
                        });
                        if let Some(body) = child.child_by_field_name("body") {
                            self.walk_container(
                                body,
                                Some(symbol.symbol_id),
                                &qualified,
                                module_prefix,
                            );
                        }
                    }
                    pending_attrs.clear();
                }
                _ => {}
            }
        }
    }

    fn collect_mentions(&mut self, root: Node<'_>) {
        visit_mentions(
            root,
            self.bytes,
            &self.symbols,
            &mut self.calls,
            &mut self.references,
        );
    }

    fn add_import(&mut self, node: Node<'_>) {
        let Some(argument) = node.child_by_field_name("argument") else {
            return;
        };
        let Ok(target) = argument.utf8_text(self.bytes) else {
            return;
        };
        let target = target.split_whitespace().collect::<Vec<_>>().join(" ");
        if target.is_empty() {
            return;
        }
        self.imports.push(ImportRecord {
            path: self.path.to_string(),
            target,
            resolved: None,
            line: line_of(node),
        });
    }

    fn make_symbol(
        &mut self,
        node: Node<'_>,
        kind: SymbolKind,
        name: String,
        parent: Option<SymbolId>,
        qualified_prefix: &str,
    ) -> SymbolRecord {
        let qualified_name = join_prefix(qualified_prefix, &name);
        let symbol = SymbolRecord {
            symbol_id: SymbolId::derive(self.path, &qualified_name, kind),
            kind,
            name,
            qualified_name,
            path: self.path.to_string(),
            byte_range: ByteRange::new(node.start_byte() as u64, node.end_byte() as u64)
                .unwrap_or(ByteRange { start: 0, end: 0 }),
            line_range: LineRange::new(
                node.start_position().row as u32 + 1,
                node.end_position().row as u32 + 1,
            )
            .unwrap_or(LineRange { start: 0, end: 0 }),
            signature: signature_of(node, self.bytes),
            parent,
            visibility: visibility_of(node, self.bytes),
            origin: FactOrigin::Source,
        };
        self.symbols.push(symbol.clone());
        symbol
    }

    fn field_text(&self, node: Node<'_>, field: &str) -> Option<String> {
        node.child_by_field_name(field)
            .and_then(|child| child.utf8_text(self.bytes).ok())
            .map(str::to_string)
    }
}

fn visit_mentions(
    node: Node<'_>,
    bytes: &[u8],
    symbols: &[SymbolRecord],
    calls: &mut Vec<CallMention>,
    references: &mut Vec<ReferenceMention>,
) {
    match node.kind() {
        "call_expression" => {
            if let Some(callee) = callee_name(node, bytes) {
                if let Some(scope) = innermost_symbol(symbols, node) {
                    calls.push(CallMention {
                        caller: scope.symbol_id.clone(),
                        callee,
                    });
                }
            }
        }
        "type_identifier" if !is_declaration_name(node) && !inside_use(node) => {
            if let (Some(scope), Ok(target)) =
                (innermost_symbol(symbols, node), node.utf8_text(bytes))
            {
                references.push(ReferenceMention {
                    from: scope.symbol_id.clone(),
                    target: target.to_string(),
                });
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        visit_mentions(child, bytes, symbols, calls, references);
    }
}

fn innermost_symbol<'a>(symbols: &'a [SymbolRecord], node: Node<'_>) -> Option<&'a SymbolRecord> {
    symbols
        .iter()
        .filter(|symbol| {
            symbol.byte_range.start <= node.start_byte() as u64
                && (node.end_byte() as u64) <= symbol.byte_range.end
        })
        .max_by_key(|symbol| symbol.byte_range.start)
}

fn is_declaration_name(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    matches!(
        parent.kind(),
        "struct_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "function_item"
            | "const_item"
            | "static_item"
            | "mod_item"
            | "macro_definition"
            | "field_declaration"
            | "parameter"
    ) && parent.child_by_field_name("name") == Some(node)
}

fn inside_use(node: Node<'_>) -> bool {
    let mut current = Some(node);
    while let Some(node) = current {
        if node.kind() == "use_declaration" {
            return true;
        }
        current = node.parent();
    }
    false
}

fn callee_name(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    let function = node.child_by_field_name("function")?;
    callee_function_name(function, bytes)
}

fn callee_function_name(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" | "field_identifier" => node.utf8_text(bytes).ok().map(str::to_string),
        "scoped_identifier" => node
            .child_by_field_name("name")
            .and_then(|name| name.utf8_text(bytes).ok())
            .map(str::to_string),
        "field_expression" => node
            .child_by_field_name("field")
            .and_then(|field| field.utf8_text(bytes).ok())
            .map(str::to_string),
        "generic_function" => node
            .child_by_field_name("function")
            .and_then(|inner| callee_function_name(inner, bytes)),
        _ => None,
    }
}

fn attribute_name(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    let text = node.utf8_text(bytes).ok()?;
    let body = text.trim().strip_prefix("#[")?.strip_suffix(']')?;
    Some(body.trim().to_string())
}

fn signature_of(node: Node<'_>, bytes: &[u8]) -> String {
    let end = match node.kind() {
        "function_item" | "struct_item" | "enum_item" | "trait_item" | "impl_item" | "mod_item"
        | "const_item" | "static_item" => node
            .child_by_field_name("body")
            .or_else(|| node.child_by_field_name("value"))
            .map(|boundary| boundary.start_byte())
            .unwrap_or_else(|| node.end_byte()),
        "macro_definition" => macro_body_start(node).unwrap_or_else(|| node.end_byte()),
        _ => node.end_byte(),
    };
    let slice = &bytes[node.start_byte()..end];
    let text = String::from_utf8_lossy(slice);
    let mut normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.len() > MAX_SIGNATURE_LEN {
        let mut cut = MAX_SIGNATURE_LEN;
        while !normalized.is_char_boundary(cut) {
            cut -= 1;
        }
        normalized.truncate(cut);
        normalized.push('…');
    }
    normalized
}

fn macro_body_start(node: Node<'_>) -> Option<usize> {
    let mut cursor = node.walk();
    let child = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "macro_rule")?;
    let body = child.child_by_field_name("body")?;
    Some(body.start_byte())
}

fn visibility_of(node: Node<'_>, bytes: &[u8]) -> Visibility {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "visibility_modifier" {
            return Visibility::parse(child.utf8_text(bytes).ok());
        }
    }
    Visibility::Private
}

fn line_of(node: Node<'_>) -> u32 {
    node.start_position().row as u32 + 1
}

fn join_prefix(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

fn normalize_type_name(text: String) -> String {
    let text = text.trim();
    let without_generics = text.split('<').next().unwrap_or("").trim();
    let text = without_generics.trim_start_matches('&').trim();
    let text = text.trim_start_matches("mut ").trim();
    text.rsplit("::").next().unwrap_or(text).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
use crate::b::Widget;

pub struct Holder {
    widget: Widget,
}

impl Holder {
    pub fn handle(&self) -> Widget {
        build(self)
    }
}

trait Build {
    fn build(&self) -> Widget;
}

pub fn build(holder: &Holder) -> Widget {
    holder.widget.clone()
}

mod inner {
    pub fn nested() {}
}

mod external_file;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds() {
        build(&Holder { widget: Widget::new() });
        let _ = inner::nested();
    }
}
"#;

    #[test]
    fn extracts_symbols_with_kinds_and_visibility() {
        let parsed = parse_rust("src/lib.rs", SAMPLE);
        let names: Vec<(&str, SymbolKind)> = parsed
            .symbols
            .iter()
            .map(|symbol| (symbol.name.as_str(), symbol.kind))
            .collect();
        assert!(names.contains(&("Holder", SymbolKind::Struct)));
        assert!(names.contains(&("Holder", SymbolKind::Impl)));
        assert!(names.contains(&("handle", SymbolKind::Function)));
        assert!(names.contains(&("Build", SymbolKind::Trait)));
        assert!(names.contains(&("build", SymbolKind::Function)));
        assert!(names.contains(&("inner", SymbolKind::Module)));
        assert!(names.contains(&("tests", SymbolKind::Module)));

        let handle = parsed
            .symbols
            .iter()
            .find(|symbol| symbol.qualified_name == "Holder::handle")
            .expect("method qualified by the impl type");
        assert_eq!(handle.visibility, Visibility::Public);
        assert!(handle
            .signature
            .starts_with("pub fn handle(&self) -> Widget"));

        let holder = parsed
            .symbols
            .iter()
            .find(|symbol| symbol.kind == SymbolKind::Struct)
            .unwrap();
        assert_eq!(holder.visibility, Visibility::Public);
    }

    #[test]
    fn extracts_imports_tests_and_module_declarations() {
        let parsed = parse_rust("src/lib.rs", SAMPLE);
        assert_eq!(parsed.imports.len(), 2);
        assert!(parsed.imports[0].target.contains("crate::b::Widget"));
        assert_eq!(parsed.tests.len(), 1);
        assert_eq!(parsed.tests[0].name, "builds");
        assert_eq!(parsed.tests[0].kind, TestKind::Unit);
        assert!(parsed
            .module_decls
            .iter()
            .any(|declaration| declaration.name == "external_file"));
    }

    #[test]
    fn extracts_calls_references_and_impls() {
        let parsed = parse_rust("src/lib.rs", SAMPLE);
        assert!(parsed.calls.iter().any(|call| call.callee == "build"));
        assert!(parsed.calls.iter().any(|call| call.callee == "nested"));
        assert!(parsed
            .references
            .iter()
            .any(|reference| reference.target == "Widget"));
        assert!(parsed
            .impls
            .iter()
            .any(|mention| mention.type_name == "Holder" && mention.trait_name.is_none()));
    }
}
