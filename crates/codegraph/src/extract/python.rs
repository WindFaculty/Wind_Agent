//! Python facts.

use tree_sitter::Node;
use windagent_protocol::v3::{GraphControlKind, GraphSymbolKind};

use super::{
    Binding, RawCall, RawCallee, RawReceiver, TEXT_MAX_CHARS, clean, clean_arg, clean_signature,
    clean_snippet, finish_calls, is_shadowed, line_col, line_of, lookup_type, slice, text,
    walk_tree,
};
use crate::facts::{
    ControlFacts, FieldFacts, FileFacts, ImportFacts, ParamFacts, SIGNATURE_MAX_CHARS, SymbolFacts,
};

struct FnFrame {
    owner: Option<String>,
    class_ctx: Option<String>,
    enclosing: Option<u32>,
}

struct State<'a> {
    src: &'a str,
    symbols: Vec<SymbolFacts>,
    raw_calls: Vec<RawCall>,
    imports: Vec<ImportFacts>,
    fields: Vec<FieldFacts>,
    owner: Option<String>,
    class_ctx: Option<String>,
    class_frames: Vec<(Option<String>, Option<String>)>,
    fn_frames: Vec<FnFrame>,
    enclosing: Option<u32>,
    controls: Vec<ControlFacts>,
    control_conds: Vec<Option<(usize, usize)>>,
    scopes: Vec<Vec<Binding>>,
}

pub(super) fn extract(root: Node<'_>, src: &str, facts: &mut FileFacts) {
    let mut state = State {
        src,
        symbols: Vec::new(),
        raw_calls: Vec::new(),
        imports: Vec::new(),
        fields: Vec::new(),
        owner: None,
        class_ctx: None,
        class_frames: Vec::new(),
        fn_frames: Vec::new(),
        enclosing: None,
        controls: Vec::new(),
        control_conds: Vec::new(),
        scopes: Vec::new(),
    };
    walk_tree(root, |node, entering| {
        if entering {
            state.enter(node);
        } else {
            state.leave(node);
        }
    });
    facts.symbols = state.symbols;
    facts.calls = finish_calls(state.raw_calls);
    facts.imports = state.imports;
    facts.fields = state.fields;
}

fn named_children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.is_named() && !child.is_extra() && child.kind() != "comment" {
            out.push(child);
        }
    }
    out
}

fn params_of(node: Node<'_>, src: &str) -> Vec<ParamFacts> {
    let mut params = Vec::new();
    let Some(list) = node.child_by_field_name("parameters") else {
        return params;
    };
    for child in named_children(list) {
        let (name, type_text) = match child.kind() {
            "identifier" => (text(child, src).to_string(), None),
            "typed_parameter" => {
                let children = named_children(child);
                let pattern = children.first().copied();
                let type_node = child
                    .child_by_field_name("type")
                    .or_else(|| children.get(1).copied());
                let name = pattern.map(|p| pattern_name(p, src)).unwrap_or_default();
                let type_text = type_node.map(|t| clean(text(t, src), SIGNATURE_MAX_CHARS));
                (name, type_text)
            }
            "default_parameter" => (
                child
                    .child_by_field_name("name")
                    .map(|n| text(n, src).to_string())
                    .unwrap_or_default(),
                None,
            ),
            "typed_default_parameter" => (
                child
                    .child_by_field_name("name")
                    .map(|n| text(n, src).to_string())
                    .unwrap_or_default(),
                child
                    .child_by_field_name("type")
                    .map(|t| clean(text(t, src), SIGNATURE_MAX_CHARS)),
            ),
            "list_splat_pattern" | "dictionary_splat_pattern" => {
                let prefix = if child.kind() == "list_splat_pattern" {
                    "*"
                } else {
                    "**"
                };
                let inner = named_children(child)
                    .first()
                    .map(|n| text(*n, src))
                    .unwrap_or("");
                (format!("{prefix}{inner}"), None)
            }
            _ => continue,
        };
        if name.is_empty() || name == "self" {
            continue;
        }
        params.push(ParamFacts { name, type_text });
    }
    params
}

fn pattern_name(pattern: Node<'_>, src: &str) -> String {
    match pattern.kind() {
        "identifier" => text(pattern, src).to_string(),
        "list_splat_pattern" => named_children(pattern)
            .first()
            .map(|n| format!("*{}", text(*n, src)))
            .unwrap_or_default(),
        "dictionary_splat_pattern" => named_children(pattern)
            .first()
            .map(|n| format!("**{}", text(*n, src)))
            .unwrap_or_default(),
        _ => clean(text(pattern, src), TEXT_MAX_CHARS),
    }
}

fn sig_to_body(node: Node<'_>, src: &str) -> String {
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |b| b.start_byte());
    clean_signature(slice(src, node.start_byte(), end))
}

fn unwrap_py(mut node: Node<'_>) -> Node<'_> {
    loop {
        match node.kind() {
            "parenthesized_expression" | "await" => match node.named_child(0) {
                Some(inner) => node = inner,
                None => return node,
            },
            _ => return node,
        }
    }
}

fn infer_ctor_type(value: Node<'_>, src: &str) -> Option<String> {
    let current = unwrap_py(value);
    if current.kind() != "call" {
        return None;
    }
    let function = current.child_by_field_name("function")?;
    if function.kind() != "identifier" {
        return None;
    }
    let name = text(function, src);
    if name.chars().next().is_some_and(|c| c.is_uppercase()) {
        Some(name.to_string())
    } else {
        None
    }
}

fn pattern_names(node: Node<'_>, src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        match current.kind() {
            "identifier" => {
                let name = text(current, src);
                if name != "_" {
                    names.push(name.to_string());
                }
            }
            "attribute" | "subscript" | "call" => {}
            _ => {
                let children = named_children(current);
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

impl<'a> State<'a> {
    fn enter(&mut self, node: Node<'_>) {
        let src = self.src;
        match node.kind() {
            "function_definition" => self.enter_function(node),
            "class_definition" => self.enter_class(node),
            "import_statement" => self.collect_import(node),
            "import_from_statement" => self.collect_import_from(node),
            "call" => self.handle_call(node),
            "block" => {
                if let Some(frame) = block_control(node, src) {
                    self.push_control(frame, None);
                }
                self.scopes.push(Vec::new());
            }
            "for_statement" => {
                if let Some(left) = node.child_by_field_name("left") {
                    let names = pattern_names(left, src);
                    if let Some(scope) = self.scopes.last_mut() {
                        for name in names {
                            scope.push(Binding {
                                name,
                                type_text: None,
                                visible_from: left.end_byte(),
                                symbol: false,
                            });
                        }
                    }
                }
            }
            "if_statement" | "elif_clause" => {
                let condition = node.child_by_field_name("condition");
                let label = condition
                    .map(|c| clean(text(c, src), TEXT_MAX_CHARS))
                    .unwrap_or_default();
                let range = condition.map(|c| (c.start_byte(), c.end_byte()));
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::If,
                        label,
                        line: line_of(node),
                    },
                    range,
                );
            }
            "else_clause" => {
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::Else,
                        label: String::new(),
                        line: line_of(node),
                    },
                    None,
                );
            }
            "except_clause" => {
                let raw = text(node, src);
                let head = raw.split(':').next().unwrap_or(raw);
                let label = head.trim().strip_prefix("except").unwrap_or(head).trim();
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::Catch,
                        label: clean(label, TEXT_MAX_CHARS),
                        line: line_of(node),
                    },
                    None,
                );
            }
            "case_clause" => {
                let label = named_children(node)
                    .first()
                    .map(|p| clean(text(*p, src), TEXT_MAX_CHARS))
                    .unwrap_or_default();
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::MatchArm,
                        label,
                        line: line_of(node),
                    },
                    None,
                );
            }
            "lambda" => {
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::Closure,
                        label: "lambda".to_string(),
                        line: line_of(node),
                    },
                    None,
                );
                let bindings = params_of(node, src)
                    .into_iter()
                    .map(|p| Binding {
                        name: p.name,
                        type_text: p.type_text,
                        visible_from: 0,
                        symbol: false,
                    })
                    .collect();
                self.scopes.push(bindings);
            }
            _ => {}
        }
    }

    fn leave(&mut self, node: Node<'_>) {
        let src = self.src;
        match node.kind() {
            "function_definition" => {
                self.scopes.pop();
                if let Some(frame) = self.fn_frames.pop() {
                    self.owner = frame.owner;
                    self.class_ctx = frame.class_ctx;
                    self.enclosing = frame.enclosing;
                }
            }
            "class_definition" => {
                if let Some((owner, class_ctx)) = self.class_frames.pop() {
                    self.owner = owner;
                    self.class_ctx = class_ctx;
                }
            }
            "block" => {
                if block_control(node, src).is_some() {
                    self.pop_control();
                }
                self.scopes.pop();
            }
            "if_statement" | "elif_clause" | "else_clause" | "except_clause" | "case_clause" => {
                self.pop_control();
            }
            "lambda" => {
                self.pop_control();
                self.scopes.pop();
            }
            "assignment" => {
                self.record_assignment(node);
            }
            _ => {}
        }
    }

    fn push_control(&mut self, frame: ControlFacts, cond: Option<(usize, usize)>) {
        self.controls.push(frame);
        self.control_conds.push(cond);
    }

    fn pop_control(&mut self) {
        self.controls.pop();
        self.control_conds.pop();
    }

    fn controls_for(&self, node: Node<'_>) -> Vec<ControlFacts> {
        self.controls
            .iter()
            .zip(&self.control_conds)
            .filter(|(frame, cond)| {
                !(frame.kind == GraphControlKind::If
                    && cond.is_some_and(|(start, end)| {
                        node.start_byte() >= start && node.end_byte() <= end
                    }))
            })
            .map(|(frame, _)| frame.clone())
            .collect()
    }

    fn add_symbol_binding(&mut self, name: String) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Binding {
                name,
                type_text: None,
                visible_from: 0,
                symbol: true,
            });
        }
    }

    fn enter_function(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, src).to_string();
        self.add_symbol_binding(name.clone());
        let params = params_of(node, src);
        let is_method = self.owner.is_some();
        let index = u32::try_from(self.symbols.len()).unwrap_or(u32::MAX);
        let exported = !name.starts_with('_');
        let is_test = name.starts_with("test_");
        self.symbols.push(SymbolFacts {
            name,
            owner: self.owner.clone(),
            trait_name: None,
            kind: if is_method {
                GraphSymbolKind::Method
            } else {
                GraphSymbolKind::Function
            },
            start_line: line_of(node),
            end_line: u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX),
            signature: sig_to_body(node, src),
            exported,
            is_test,
            params: params.clone(),
            return_type: node
                .child_by_field_name("return_type")
                .map(|t| clean(text(t, src), SIGNATURE_MAX_CHARS)),
        });
        let frame = FnFrame {
            owner: self.owner.take(),
            class_ctx: self.class_ctx.clone(),
            enclosing: self.enclosing.replace(index),
        };
        self.fn_frames.push(frame);
        let bindings = params
            .into_iter()
            .map(|p| Binding {
                name: p.name,
                type_text: p.type_text,
                visible_from: 0,
                symbol: false,
            })
            .collect();
        self.scopes.push(bindings);
    }

    fn enter_class(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, src).to_string();
        self.add_symbol_binding(name.clone());
        self.symbols.push(SymbolFacts {
            name: name.clone(),
            owner: None,
            trait_name: None,
            kind: GraphSymbolKind::Class,
            start_line: line_of(node),
            end_line: u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX),
            signature: sig_to_body(node, src),
            exported: !name.starts_with('_'),
            is_test: false,
            params: Vec::new(),
            return_type: None,
        });
        self.class_frames
            .push((self.owner.take(), self.class_ctx.take()));
        self.owner = Some(name.clone());
        self.class_ctx = Some(name);
    }

    fn collect_import(&mut self, node: Node<'_>) {
        let src = self.src;
        for child in named_children(node) {
            match child.kind() {
                "aliased_import" => {
                    let Some(name) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let Some(alias) = child.child_by_field_name("alias") else {
                        continue;
                    };
                    self.imports.push(ImportFacts {
                        module: text(name, src).to_string(),
                        imported: "*".to_string(),
                        local: text(alias, src).to_string(),
                        reexport: false,
                        line: line_of(child),
                    });
                }
                "dotted_name" => {
                    let module = text(child, src).to_string();
                    let local = module.split('.').next().unwrap_or(&module).to_string();
                    self.imports.push(ImportFacts {
                        module,
                        imported: "*".to_string(),
                        local,
                        reexport: false,
                        line: line_of(child),
                    });
                }
                _ => {}
            }
        }
    }

    fn collect_import_from(&mut self, node: Node<'_>) {
        let src = self.src;
        let module_node = node.child_by_field_name("module_name");
        let module = module_node
            .map(|m| text(m, src).to_string())
            .unwrap_or_else(|| ".".to_string());
        for child in named_children(node) {
            if Some(child) == module_node || child.kind() == "relative_import" {
                continue;
            }
            match child.kind() {
                "wildcard_import" => {
                    self.imports.push(ImportFacts {
                        module: module.clone(),
                        imported: "*".to_string(),
                        local: "*".to_string(),
                        reexport: false,
                        line: line_of(child),
                    });
                }
                "aliased_import" => {
                    let Some(name) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let Some(alias) = child.child_by_field_name("alias") else {
                        continue;
                    };
                    self.imports.push(ImportFacts {
                        module: module.clone(),
                        imported: text(name, src).to_string(),
                        local: text(alias, src).to_string(),
                        reexport: false,
                        line: line_of(child),
                    });
                }
                "dotted_name" | "identifier" => {
                    let name = text(child, src).to_string();
                    self.imports.push(ImportFacts {
                        module: module.clone(),
                        imported: name.clone(),
                        local: name,
                        reexport: false,
                        line: line_of(child),
                    });
                }
                _ => {}
            }
        }
    }

    fn handle_call(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        let (name, callee, name_node) = match function.kind() {
            "identifier" => (text(function, src).to_string(), RawCallee::Bare, function),
            "attribute" => {
                let Some(attribute) = function.child_by_field_name("attribute") else {
                    return;
                };
                let Some(object) = function.child_by_field_name("object") else {
                    return;
                };
                let receiver = self.receiver_of(object);
                (
                    text(attribute, src).to_string(),
                    RawCallee::Method(receiver),
                    attribute,
                )
            }
            _ => return,
        };
        let args_node = node.child_by_field_name("arguments");
        let args = args_node
            .map(|a| {
                named_children(a)
                    .into_iter()
                    .map(|c| clean_arg(text(c, src)))
                    .collect()
            })
            .unwrap_or_default();
        let (line, column) = line_col(name_node);
        let is_bare = matches!(callee, RawCallee::Bare);
        let shadowed = is_bare && is_shadowed(&self.scopes, &name, name_node.start_byte());
        self.raw_calls.push(RawCall {
            key: Some(node.id()),
            name,
            callee,
            line,
            column,
            start_byte: name_node.start_byte(),
            enclosing: self.enclosing,
            snippet: clean_snippet(slice(src, node.start_byte(), node.end_byte())),
            control: self.controls_for(node),
            awaited: node.parent().is_some_and(|p| p.kind() == "await"),
            args,
            bound_to: self.bound_to(node),
            shadowed,
        });
    }

    fn receiver_of(&self, expr: Node<'_>) -> RawReceiver {
        let src = self.src;
        let mut fields: Vec<String> = Vec::new();
        let mut current = unwrap_py(expr);
        while current.kind() == "attribute" {
            let Some(attribute) = current.child_by_field_name("attribute") else {
                return RawReceiver::Other;
            };
            fields.push(text(attribute, src).to_string());
            let Some(object) = current.child_by_field_name("object") else {
                return RawReceiver::Other;
            };
            current = unwrap_py(object);
        }
        fields.reverse();
        match current.kind() {
            "identifier" => {
                let name = text(current, src);
                if name == "self" {
                    if fields.is_empty() {
                        RawReceiver::SelfValue
                    } else {
                        RawReceiver::SelfField(fields)
                    }
                } else {
                    let type_text = lookup_type(&self.scopes, name, current.start_byte());
                    RawReceiver::Local {
                        name: name.to_string(),
                        type_text,
                        fields,
                    }
                }
            }
            "call" => RawReceiver::CallResultNode(current.id()),
            _ => RawReceiver::Other,
        }
    }

    fn bound_to(&self, call: Node<'_>) -> Option<String> {
        let src = self.src;
        let mut current = call;
        loop {
            let parent = current.parent()?;
            match parent.kind() {
                "parenthesized_expression" | "await" => {
                    if parent.named_child(0) == Some(current) {
                        current = parent;
                        continue;
                    }
                    return None;
                }
                "assignment" if parent.child_by_field_name("right") == Some(current) => {
                    let left = parent.child_by_field_name("left")?;
                    return Some(clean(text(left, src), TEXT_MAX_CHARS));
                }
                "return_statement" => return Some("return".to_string()),
                _ => return None,
            }
        }
    }

    fn record_assignment(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let type_text = node
            .child_by_field_name("type")
            .map(|t| clean(text(t, src), SIGNATURE_MAX_CHARS))
            .or_else(|| {
                node.child_by_field_name("right")
                    .and_then(|r| infer_ctor_type(r, src))
            });
        match left.kind() {
            "identifier" => {
                let name = text(left, src).to_string();
                if let Some(owner) = self.owner.clone() {
                    if let Some(type_text) = type_text {
                        self.push_field(owner, name, type_text);
                    }
                    return;
                }
                if let Some(scope) = self.scopes.last_mut() {
                    scope.push(Binding {
                        name,
                        type_text,
                        visible_from: node.end_byte(),
                        symbol: false,
                    });
                }
            }
            "attribute" => {
                let (Some(object), Some(attribute)) = (
                    left.child_by_field_name("object"),
                    left.child_by_field_name("attribute"),
                ) else {
                    return;
                };
                if object.kind() != "identifier" || text(object, src) != "self" {
                    return;
                }
                let Some(owner) = self.class_ctx.clone() else {
                    return;
                };
                let Some(type_text) = type_text else {
                    return;
                };
                let name = text(attribute, src).to_string();
                self.push_field(owner, name, type_text);
            }
            "pattern_list" | "tuple_pattern" | "list_pattern" | "list_splat_pattern" => {
                if self.owner.is_some() {
                    return;
                }
                let names = pattern_names(left, src);
                if let Some(scope) = self.scopes.last_mut() {
                    for name in names {
                        scope.push(Binding {
                            name,
                            type_text: None,
                            visible_from: node.end_byte(),
                            symbol: false,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn push_field(&mut self, owner: String, name: String, type_text: String) {
        if self
            .fields
            .iter()
            .any(|f| f.owner == owner && f.name == name)
        {
            return;
        }
        self.fields.push(FieldFacts {
            owner,
            name,
            type_text,
        });
    }
}

fn block_control(node: Node<'_>, src: &str) -> Option<ControlFacts> {
    let parent = node.parent()?;
    match parent.kind() {
        "for_statement" if parent.child_by_field_name("body") == Some(node) => {
            let label = parent
                .child_by_field_name("right")
                .map(|c| clean(text(c, src), TEXT_MAX_CHARS))
                .unwrap_or_default();
            Some(ControlFacts {
                kind: GraphControlKind::Loop,
                label,
                line: line_of(parent),
            })
        }
        "while_statement" if parent.child_by_field_name("body") == Some(node) => {
            let label = parent
                .child_by_field_name("condition")
                .map(|c| clean(text(c, src), TEXT_MAX_CHARS))
                .unwrap_or_default();
            Some(ControlFacts {
                kind: GraphControlKind::Loop,
                label,
                line: line_of(parent),
            })
        }
        "try_statement" if parent.child_by_field_name("body") == Some(node) => Some(ControlFacts {
            kind: GraphControlKind::Try,
            label: String::new(),
            line: line_of(parent),
        }),
        _ => None,
    }
}
