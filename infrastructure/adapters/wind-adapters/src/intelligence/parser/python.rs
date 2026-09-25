//! Tree-sitter Python parsing (P20.6): the second language pack proving the
//! L1/L2 schema is language-agnostic. A Python class indexes as a type symbol
//! (`Struct`, the schema's record/type kind), a method/function as a
//! `Function`, a module-level `UPPER_CASE` assignment as a `Const`. Imports,
//! calls and type references feed the same resolver as Rust; pytest test
//! functions (name and path conventions) become `TestRecord`s so `tested_by`
//! mapping works exactly like `#[test]`.

use super::{CallMention, ParsedFile, ReferenceMention};
use tree_sitter::{Node, Parser};
use wind_code_intelligence::{
    language, ByteRange, FactOrigin, ImportRecord, LineRange, ParseStatus, SymbolId, SymbolKind,
    SymbolRecord, TestKind, TestRecord, Visibility,
};

const MAX_SIGNATURE_LEN: usize = 512;

pub fn parse_python(path: &str, content: &str) -> ParsedFile {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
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
    collector.walk_container(root, None, "");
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
            calls: Vec::new(),
            references: Vec::new(),
        }
    }

    fn into_parsed(self) -> ParsedFile {
        ParsedFile {
            symbols: self.symbols,
            imports: self.imports,
            tests: self.tests,
            calls: self.calls,
            references: self.references,
            parse_status: ParseStatus::Parsed,
            ..ParsedFile::default()
        }
    }

    /// Walk the module body and every class body. Function bodies are not
    /// walked: nested definitions are local, not module symbols.
    fn walk_container(&mut self, container: Node<'_>, parent: Option<SymbolId>, prefix: &str) {
        let mut cursor = container.walk();
        for child in container.named_children(&mut cursor) {
            match child.kind() {
                "decorated_definition" => {
                    let decorators = decorator_names(child, self.bytes);
                    for index in 0..child.named_child_count() {
                        let Some(definition) = child.named_child(index) else {
                            continue;
                        };
                        if matches!(
                            definition.kind(),
                            "class_definition" | "function_definition"
                        ) {
                            self.add_definition(definition, &decorators, parent.clone(), prefix);
                        }
                    }
                }
                "class_definition" | "function_definition" => {
                    self.add_definition(child, &[], parent.clone(), prefix);
                }
                "import_statement" | "import_from_statement" => self.add_import(child),
                "expression_statement" => self.add_constant(child, parent.clone(), prefix),
                _ => {}
            }
        }
    }

    fn add_definition(
        &mut self,
        node: Node<'_>,
        decorators: &[String],
        parent: Option<SymbolId>,
        prefix: &str,
    ) {
        match node.kind() {
            "class_definition" => {
                let Some(name) = self.field_text(node, "name") else {
                    return;
                };
                let symbol = self.make_symbol(node, SymbolKind::Struct, name, parent, prefix);
                let child_prefix = join_prefix(prefix, &symbol.name);
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk_container(body, Some(symbol.symbol_id.clone()), &child_prefix);
                }
            }
            "function_definition" => {
                let Some(name) = self.field_text(node, "name") else {
                    return;
                };
                let is_test = is_pytest_name(&name) && self.in_test_context(decorators);
                let symbol = self.make_symbol(node, SymbolKind::Function, name, parent, prefix);
                if is_test {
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
            _ => {}
        }
    }

    /// pytest discovers `test_*`/`test` functions in `test_*.py`, `*_test.py`
    /// or a `tests/` directory; a `@test`-style decorator marks one anywhere.
    fn in_test_context(&self, decorators: &[String]) -> bool {
        if language::is_test_path(self.path) {
            return true;
        }
        let file = self
            .path
            .rsplit('/')
            .next()
            .unwrap_or(self.path)
            .to_ascii_lowercase();
        let stem = file.strip_suffix(".py").unwrap_or(file.as_str());
        if stem.starts_with("test_") || stem.ends_with("_test") {
            return true;
        }
        decorators
            .iter()
            .any(|decorator| decorator == "test" || decorator == "pytest.test")
    }

    /// Module/class level `NAME = ...` with an all-caps name is a constant
    /// fact; anything else is not guessed.
    fn add_constant(&mut self, statement: Node<'_>, parent: Option<SymbolId>, prefix: &str) {
        let mut cursor = statement.walk();
        let Some(assignment) = statement
            .named_children(&mut cursor)
            .find(|child| child.kind() == "assignment")
        else {
            return;
        };
        let Some(left) = assignment.child_by_field_name("left") else {
            return;
        };
        if left.kind() != "identifier" {
            return;
        }
        let Ok(name) = left.utf8_text(self.bytes) else {
            return;
        };
        if !is_constant_name(name) {
            return;
        }
        self.make_symbol(
            statement,
            SymbolKind::Const,
            name.to_string(),
            parent,
            prefix,
        );
    }

    fn add_import(&mut self, node: Node<'_>) {
        let target = match node.kind() {
            "import_statement" => first_import_target(node, self.bytes),
            "import_from_statement" => node
                .child_by_field_name("module_name")
                .and_then(|module| module.utf8_text(self.bytes).ok())
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join("")),
            _ => None,
        };
        let Some(target) = target else {
            return;
        };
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

    /// Calls plus type references (annotations, base classes).
    fn collect_mentions(&mut self, root: Node<'_>) {
        visit_mentions(
            root,
            self.bytes,
            &self.symbols,
            &mut self.calls,
            &mut self.references,
        );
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
        let visibility = if name.starts_with('_') {
            Visibility::Private
        } else {
            Visibility::Public
        };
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
            visibility,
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

/// First target of `import a.b, c.d as e` (the first dotted name or alias).
fn first_import_target(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "dotted_name" => return child.utf8_text(bytes).ok().map(str::to_string),
            "aliased_import" => {
                if let Some(name) = child.child_by_field_name("name") {
                    return name.utf8_text(bytes).ok().map(str::to_string);
                }
            }
            _ => {}
        }
    }
    None
}

/// Decorator names without the `@` and any argument list (`@pytest.mark.x(1)`
/// becomes `pytest.mark.x`).
fn decorator_names(node: Node<'_>, bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() != "decorator" {
            continue;
        }
        let Ok(text) = child.utf8_text(bytes) else {
            continue;
        };
        let text = text.trim().trim_start_matches('@');
        let name = text.split('(').next().unwrap_or(text).trim();
        if !name.is_empty() {
            names.push(name.to_string());
        }
    }
    names
}

fn visit_mentions(
    node: Node<'_>,
    bytes: &[u8],
    symbols: &[SymbolRecord],
    calls: &mut Vec<CallMention>,
    references: &mut Vec<ReferenceMention>,
) {
    match node.kind() {
        "call" => {
            if let Some(callee) = callee_name(node, bytes) {
                if let Some(scope) = innermost_symbol(symbols, node) {
                    calls.push(CallMention {
                        caller: scope.symbol_id.clone(),
                        callee,
                    });
                }
            }
        }
        "identifier" if is_type_position(node) => {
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
                && node.end_byte() as u64 <= symbol.byte_range.end
        })
        .max_by_key(|symbol| symbol.byte_range.start)
}

/// True for identifiers in an annotation (`type` node, typed parameters) or a
/// class base list. Runtime expressions are not references.
fn is_type_position(node: Node<'_>) -> bool {
    let mut current = node.parent();
    while let Some(parent) = current {
        match parent.kind() {
            "type" => return true,
            "superclasses" => return true,
            "typed_parameter" | "typed_default_parameter" => {
                return parent
                    .child_by_field_name("type")
                    .is_some_and(|annotation| contains(annotation, node));
            }
            "argument_list" => {
                let is_base_list = parent
                    .parent()
                    .is_some_and(|owner| owner.kind() == "class_definition");
                return is_base_list;
            }
            "function_definition" | "class_definition" | "module" => return false,
            _ => current = parent.parent(),
        }
    }
    false
}

fn contains(outer: Node<'_>, inner: Node<'_>) -> bool {
    outer.start_byte() <= inner.start_byte() && inner.end_byte() <= outer.end_byte()
}

fn callee_name(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    let function = node.child_by_field_name("function")?;
    callee_function_name(function, bytes)
}

fn callee_function_name(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => node.utf8_text(bytes).ok().map(str::to_string),
        "attribute" => node
            .child_by_field_name("attribute")
            .and_then(|attribute| attribute.utf8_text(bytes).ok())
            .map(str::to_string),
        _ => None,
    }
}

fn signature_of(node: Node<'_>, bytes: &[u8]) -> String {
    let end = node
        .child_by_field_name("body")
        .map(|body| body.start_byte())
        .unwrap_or(node.end_byte());
    let end = end.max(node.start_byte()).min(bytes.len());
    let text = String::from_utf8_lossy(&bytes[node.start_byte()..end]);
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= MAX_SIGNATURE_LEN {
        return normalized;
    }
    let truncated: String = normalized.chars().take(MAX_SIGNATURE_LEN).collect();
    format!("{truncated}…")
}

fn line_of(node: Node<'_>) -> u32 {
    node.start_position().row as u32 + 1
}

fn join_prefix(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

fn is_pytest_name(name: &str) -> bool {
    name == "test" || name.starts_with("test_")
}

fn is_constant_name(name: &str) -> bool {
    let mut has_letter = false;
    for character in name.chars() {
        if character.is_ascii_uppercase() {
            has_letter = true;
        } else if !character.is_ascii_digit() && character != '_' {
            return false;
        }
    }
    has_letter
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_and_methods_become_qualified_symbols() {
        let parsed = parse_python(
            "pkg/calc.py",
            "class Calculator:\n    def add(self, a: int) -> int:\n        return a\n\n    def sub(self, a):\n        return a\n",
        );
        assert_eq!(parsed.parse_status, ParseStatus::Parsed);
        let names: Vec<&str> = parsed
            .symbols
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["Calculator", "Calculator.add", "Calculator.sub"]
        );
        assert_eq!(parsed.symbols[0].kind, SymbolKind::Struct);
        assert_eq!(
            parsed.symbols[1].parent.as_ref().unwrap().as_str(),
            "pkg/calc.py#Calculator#struct"
        );
    }

    #[test]
    fn imports_are_recorded_with_relative_targets() {
        let parsed = parse_python(
            "pkg/ops.py",
            "import os\nimport calc.core as core\nfrom .core import add\nfrom ..pkg import util\n",
        );
        let targets: Vec<&str> = parsed
            .imports
            .iter()
            .map(|import| import.target.as_str())
            .collect();
        assert_eq!(targets, vec!["os", "calc.core", ".core", "..pkg"]);
    }

    #[test]
    fn pytest_tests_are_mapped_by_name_and_path() {
        let parsed = parse_python(
            "tests/test_calc.py",
            "def test_add():\n    add(1, 2)\n\nclass TestCalc:\n    def test_sub(self):\n        sub(3, 1)\n\n    def not_a_test(self):\n        pass\n",
        );
        let names: Vec<&str> = parsed
            .tests
            .iter()
            .map(|test| test.qualified_name.as_str())
            .collect();
        assert_eq!(names, vec!["test_add", "TestCalc.test_sub"]);
        assert_eq!(parsed.tests[0].kind, TestKind::Integration);
    }

    #[test]
    fn calls_capture_the_last_callee_segment() {
        let parsed = parse_python("src/app.py", "def run():\n    core.add(1)\n    helper()\n");
        let callees: Vec<&str> = parsed
            .calls
            .iter()
            .map(|call| call.callee.as_str())
            .collect();
        assert_eq!(callees, vec!["add", "helper"]);
        assert_eq!(parsed.calls[0].caller.as_str(), "src/app.py#run#function");
    }

    #[test]
    fn annotations_and_base_classes_are_references() {
        let parsed = parse_python(
            "src/app.py",
            "class Service(Base):\n    pass\n\ndef handle(item: Payload) -> Result:\n    return item\n",
        );
        let targets: Vec<&str> = parsed
            .references
            .iter()
            .map(|reference| reference.target.as_str())
            .collect();
        assert!(targets.contains(&"Base"));
        assert!(targets.contains(&"Payload"));
        assert!(targets.contains(&"Result"));
        assert!(!targets.contains(&"item"));
    }

    #[test]
    fn module_constants_are_facts() {
        let parsed = parse_python("src/config.py", "MAX_RETRIES = 3\nlower = 1\n");
        let names: Vec<&str> = parsed
            .symbols
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect();
        assert_eq!(names, vec!["MAX_RETRIES"]);
        assert_eq!(parsed.symbols[0].kind, SymbolKind::Const);
    }
}
