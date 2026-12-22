//! TypeScript, TSX and JavaScript facts.

use tree_sitter::Node;
use windagent_protocol::v3::{GraphControlKind, GraphSymbolKind};

use super::{
    Binding, RawCall, RawCallee, RawReceiver, TEXT_MAX_CHARS, clean, clean_arg, clean_signature,
    clean_snippet, finish_calls, is_shadowed, line_col, line_of, lookup_type, slice,
    string_literal_content, text, walk_tree,
};
use crate::facts::{
    ChannelFacts, ChannelRole, ControlFacts, FieldFacts, FileFacts, ImportFacts, ParamFacts,
    SIGNATURE_MAX_CHARS, SymbolFacts,
};

struct FnFrame {
    class_owner: Option<String>,
    enclosing: Option<u32>,
}

struct State<'a> {
    src: &'a str,
    symbols: Vec<SymbolFacts>,
    raw_calls: Vec<RawCall>,
    imports: Vec<ImportFacts>,
    fields: Vec<FieldFacts>,
    channels: Vec<ChannelFacts>,
    class_owner: Option<String>,
    fn_frames: Vec<FnFrame>,
    enclosing: Option<u32>,
    controls: Vec<ControlFacts>,
    control_conds: Vec<Option<(usize, usize)>>,
    scopes: Vec<Vec<Binding>>,
    local_exports: Vec<String>,
    test_file: bool,
}

pub(super) fn extract(root: Node<'_>, src: &str, facts: &mut FileFacts, test_file: bool) {
    let mut state = State {
        src,
        symbols: Vec::new(),
        raw_calls: Vec::new(),
        imports: Vec::new(),
        fields: Vec::new(),
        channels: Vec::new(),
        class_owner: None,
        fn_frames: Vec::new(),
        enclosing: None,
        controls: Vec::new(),
        control_conds: Vec::new(),
        scopes: Vec::new(),
        local_exports: Vec::new(),
        test_file,
    };
    walk_tree(root, |node, entering| {
        if entering {
            state.enter(node);
        } else {
            state.leave(node);
        }
    });
    State::finish_exports(&mut state.symbols, &state.local_exports);
    facts.symbols = state.symbols;
    facts.calls = finish_calls(state.raw_calls);
    facts.imports = state.imports;
    facts.fields = state.fields;
    facts.channels = state.channels;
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

fn starts_upper(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_uppercase())
}

fn strip_annotation(raw: &str) -> String {
    raw.trim().trim_start_matches(':').trim().to_string()
}

fn type_annotation_text(node: Node<'_>, src: &str) -> Option<String> {
    let raw = clean(text(node, src), SIGNATURE_MAX_CHARS);
    let stripped = strip_annotation(&raw);
    if stripped.is_empty() {
        None
    } else {
        Some(stripped)
    }
}

fn strip_generics(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn is_exported_decl(node: Node<'_>) -> bool {
    node.parent()
        .is_some_and(|p| p.kind() == "export_statement")
}

fn is_module_level(node: Node<'_>) -> bool {
    let Some(decl) = node.parent() else {
        return false;
    };
    if !matches!(decl.kind(), "lexical_declaration" | "variable_declaration") {
        return false;
    }
    decl.parent()
        .is_some_and(|p| matches!(p.kind(), "program" | "export_statement"))
}

fn contains_jsx(node: Node<'_>) -> bool {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if matches!(
            current.kind(),
            "jsx_element" | "jsx_self_closing_element" | "jsx_fragment"
        ) {
            return true;
        }
        let mut cursor = current.walk();
        for child in current.children(&mut cursor) {
            if child.is_named() {
                stack.push(child);
            }
        }
    }
    false
}

fn has_private_modifier(node: Node<'_>, src: &str) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "accessibility_modifier" {
            let t = text(child, src).trim();
            if t == "private" || t == "protected" {
                return true;
            }
        }
    }
    false
}

fn return_type_of(node: Node<'_>, src: &str) -> Option<String> {
    let rt = node.child_by_field_name("return_type")?;
    if rt.kind() == "type_annotation" || text(rt, src).trim_start().starts_with(':') {
        type_annotation_text(rt, src)
    } else {
        let raw = clean(text(rt, src), SIGNATURE_MAX_CHARS);
        (!raw.is_empty()).then_some(raw)
    }
}

fn params_of(node: Node<'_>, src: &str) -> Vec<ParamFacts> {
    let mut params = Vec::new();
    let Some(list) = node.child_by_field_name("parameters") else {
        return params;
    };
    for child in named_children(list) {
        extract_param(child, src, &mut params);
    }
    params
}

fn extract_param(node: Node<'_>, src: &str, out: &mut Vec<ParamFacts>) {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            let name = text(node, src);
            if name == "this" {
                return;
            }
            out.push(ParamFacts {
                name: name.to_string(),
                type_text: None,
            });
        }
        "required_parameter" | "optional_parameter" => {
            let Some(pattern) = node.child_by_field_name("pattern") else {
                return;
            };
            let name = match pattern.kind() {
                "identifier" => text(pattern, src).to_string(),
                _ => clean(text(pattern, src), TEXT_MAX_CHARS),
            };
            if name == "this" {
                return;
            }
            let type_text = node
                .child_by_field_name("type")
                .and_then(|t| type_annotation_text(t, src));
            out.push(ParamFacts { name, type_text });
        }
        "assignment_pattern" | "object_assignment_pattern" => {
            if let Some(left) = node.child_by_field_name("left") {
                extract_param(left, src, out);
            }
        }
        "rest_pattern" => {
            if let Some(inner) = node.named_child(0) {
                let name = clean(format!("...{}", text(inner, src)).as_str(), TEXT_MAX_CHARS);
                out.push(ParamFacts {
                    name,
                    type_text: None,
                });
            }
        }
        _ => {}
    }
}

fn pattern_names(node: Node<'_>, src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        match current.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                names.push(text(current, src).to_string());
            }
            "rest_pattern" => {
                let children = named_children(current);
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
            "pair_pattern" => {
                if let Some(value) = current.child_by_field_name("value") {
                    stack.push(value);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(left) = current.child_by_field_name("left") {
                    stack.push(left);
                }
            }
            "object_pattern" | "array_pattern" => {
                let children = named_children(current);
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
            _ => {}
        }
    }
    names.sort();
    names.dedup();
    names
}

fn param_bindings(node: Node<'_>, src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Some(list) = node.child_by_field_name("parameters") else {
        return names;
    };
    for child in named_children(list) {
        let pattern = match child.kind() {
            "required_parameter" | "optional_parameter" => child.child_by_field_name("pattern"),
            _ => Some(child),
        };
        if let Some(pattern) = pattern {
            let target = match pattern.kind() {
                "assignment_pattern" | "object_assignment_pattern" => {
                    pattern.child_by_field_name("left").unwrap_or(pattern)
                }
                _ => pattern,
            };
            names.extend(pattern_names(target, src));
        }
    }
    names.retain(|name| name != "this");
    names.sort();
    names.dedup();
    names
}

/// Bindings whose initializer loads a module dynamically keep resolving
/// through the dynamic import fact instead of shadowing it.
fn is_dynamic_import_value(value: Node<'_>, src: &str) -> bool {
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        if node.kind() == "import" {
            return true;
        }
        if node.kind() == "call_expression"
            && let Some(function) = node.child_by_field_name("function")
        {
            let name = match function.kind() {
                "identifier" => text(function, src),
                "member_expression" => member_property(function, src).unwrap_or(""),
                _ => "",
            };
            if name == "lazy" {
                return true;
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.is_named() {
                stack.push(child);
            }
        }
    }
    false
}

fn member_property<'a>(node: Node<'_>, src: &'a str) -> Option<&'a str> {
    let property = node.child_by_field_name("property")?;
    match property.kind() {
        "property_identifier" | "private_property_identifier" => Some(text(property, src)),
        _ => None,
    }
}

fn arg_texts(arguments: Node<'_>, src: &str) -> Vec<String> {
    named_children(arguments)
        .into_iter()
        .map(|child| clean_arg(text(child, src)))
        .collect()
}

fn sig_to_body(node: Node<'_>, src: &str, start: usize) -> String {
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |b| b.start_byte());
    clean_signature(slice(src, start, end))
}

fn unwrap_ts(mut node: Node<'_>) -> Node<'_> {
    loop {
        let next = match node.kind() {
            "parenthesized_expression"
            | "await_expression"
            | "non_null_expression"
            | "as_expression"
            | "satisfies_expression" => node
                .child_by_field_name("expression")
                .or_else(|| node.named_child(0)),
            _ => None,
        };
        match next {
            Some(inner) => node = inner,
            None => return node,
        }
    }
}

impl<'a> State<'a> {
    fn enter(&mut self, node: Node<'_>) {
        let src = self.src;
        match node.kind() {
            "function_declaration" | "generator_function_declaration" => {
                self.enter_function_symbol(node, None);
            }
            "arrow_function" | "function_expression" => {
                self.enter_arrow_or_expression(node);
            }
            "method_definition" => {
                self.enter_method(node);
            }
            "field_definition" | "public_field_definition" => {
                self.enter_field(node);
            }
            "class_declaration" | "abstract_class_declaration" => {
                self.enter_class(node);
            }
            "interface_declaration" => {
                self.enter_interface(node);
            }
            "type_alias_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let sig = clean_signature(slice(src, node.start_byte(), node.end_byte()));
                    self.push_symbol(
                        node,
                        text(name, src).to_string(),
                        None,
                        GraphSymbolKind::TypeAlias,
                        is_exported_decl(node),
                        Vec::new(),
                        None,
                        sig,
                    );
                }
            }
            "enum_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let sig = sig_to_body(node, src, node.start_byte());
                    self.push_symbol(
                        node,
                        text(name, src).to_string(),
                        None,
                        GraphSymbolKind::Enum,
                        is_exported_decl(node),
                        Vec::new(),
                        None,
                        sig,
                    );
                }
            }
            "import_statement" => self.collect_import(node),
            "export_statement" => self.collect_export(node),
            "call_expression" => self.handle_call(node),
            "jsx_opening_element" | "jsx_self_closing_element" => self.handle_jsx(node),
            "statement_block" => {
                if let Some(frame) = block_control(node, src) {
                    self.push_control(frame, None);
                }
                self.scopes.push(Vec::new());
            }
            "if_statement" => {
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
            "catch_clause" => {
                let parameter = node.child_by_field_name("parameter");
                let label = parameter
                    .map(|p| clean(text(p, src), TEXT_MAX_CHARS))
                    .unwrap_or_default();
                let bindings = parameter
                    .map(|p| pattern_names(p, src))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|name| Binding {
                        name,
                        type_text: None,
                        visible_from: 0,
                        symbol: false,
                    })
                    .collect();
                self.scopes.push(bindings);
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::Catch,
                        label,
                        line: line_of(node),
                    },
                    None,
                );
            }
            "for_in_statement" => {
                let bindings = node
                    .child_by_field_name("left")
                    .map(|l| pattern_names(l, src))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|name| Binding {
                        name,
                        type_text: None,
                        visible_from: 0,
                        symbol: false,
                    })
                    .collect();
                self.scopes.push(bindings);
            }
            "switch_case" => {
                let label = node
                    .child_by_field_name("value")
                    .map(|v| clean(text(v, src), TEXT_MAX_CHARS))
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
            "switch_default" => {
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::MatchArm,
                        label: "default".to_string(),
                        line: line_of(node),
                    },
                    None,
                );
            }
            _ => {}
        }
    }

    fn leave(&mut self, node: Node<'_>) {
        let src = self.src;
        match node.kind() {
            "function_declaration" | "generator_function_declaration" => {
                self.scopes.pop();
                self.pop_fn_frame();
            }
            "arrow_function" | "function_expression" => {
                if is_class_field_value(node) {
                    return;
                }
                if self.arrow_host(node).is_some() {
                    self.scopes.pop();
                    self.pop_fn_frame();
                } else {
                    self.pop_control();
                    self.scopes.pop();
                }
            }
            "method_definition" => {
                if node.parent().is_some_and(|p| p.kind() == "class_body") {
                    if node.child_by_field_name("name").is_some() {
                        self.scopes.pop();
                        self.pop_fn_frame();
                    }
                } else {
                    self.pop_control();
                    self.scopes.pop();
                }
            }
            "field_definition" | "public_field_definition" => {
                if is_class_field_method(node) {
                    self.scopes.pop();
                    self.pop_fn_frame();
                }
            }
            "class_declaration" | "abstract_class_declaration" => {
                if let Some(frame) = self.fn_frames.pop() {
                    self.class_owner = frame.class_owner;
                }
            }
            "statement_block" => {
                if block_control(node, src).is_some() {
                    self.pop_control();
                }
                self.scopes.pop();
            }
            "if_statement" | "else_clause" | "switch_case" | "switch_default" => {
                self.pop_control();
            }
            "catch_clause" => {
                self.pop_control();
                self.scopes.pop();
            }
            "for_in_statement" => {
                self.scopes.pop();
            }
            "variable_declarator" | "assignment_expression" => {
                self.record_binding(node);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_symbol(
        &mut self,
        node: Node<'_>,
        name: String,
        owner: Option<String>,
        kind: GraphSymbolKind,
        exported: bool,
        params: Vec<ParamFacts>,
        return_type: Option<String>,
        signature: String,
    ) -> u32 {
        let index = u32::try_from(self.symbols.len()).unwrap_or(u32::MAX);
        self.symbols.push(SymbolFacts {
            name,
            owner,
            trait_name: None,
            kind,
            start_line: line_of(node),
            end_line: u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX),
            signature,
            exported,
            is_test: self.test_file,
            params,
            return_type,
        });
        index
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

    fn push_fn_frame(&mut self, enclosing: u32, params: &[ParamFacts], names: Vec<String>) {
        let frame = FnFrame {
            class_owner: self.class_owner.take(),
            enclosing: self.enclosing.replace(enclosing),
        };
        self.fn_frames.push(frame);
        let bindings = names
            .into_iter()
            .map(|name| {
                let type_text = params
                    .iter()
                    .find(|p| p.name == name)
                    .and_then(|p| p.type_text.clone());
                Binding {
                    name,
                    type_text,
                    visible_from: 0,
                    symbol: false,
                }
            })
            .collect();
        self.scopes.push(bindings);
    }

    fn add_symbol_binding(&mut self, name: String, pos: usize) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Binding {
                name,
                type_text: None,
                visible_from: pos,
                symbol: true,
            });
        }
    }

    fn pop_fn_frame(&mut self) {
        if let Some(frame) = self.fn_frames.pop() {
            self.class_owner = frame.class_owner;
            self.enclosing = frame.enclosing;
        }
    }

    fn enter_function_symbol(&mut self, node: Node<'_>, _owner: Option<String>) {
        let src = self.src;
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, src).to_string();
        let params = params_of(node, src);
        let names = param_bindings(node, src);
        self.add_symbol_binding(name.clone(), 0);
        let kind =
            if starts_upper(&name) && node.child_by_field_name("body").is_some_and(contains_jsx) {
                GraphSymbolKind::Component
            } else {
                GraphSymbolKind::Function
            };
        let index = self.push_symbol(
            node,
            name,
            None,
            kind,
            is_exported_decl(node),
            params.clone(),
            return_type_of(node, src),
            sig_to_body(node, src, node.start_byte()),
        );
        self.push_fn_frame(index, &params, names);
    }

    /// Name the arrow/function-expression gets as a module-level symbol.
    fn arrow_host<'t>(&self, node: Node<'t>) -> Option<(String, Node<'t>, bool)> {
        let src = self.src;
        let parent = node.parent()?;
        if parent.kind() == "variable_declarator"
            && parent.child_by_field_name("value") == Some(node)
            && is_module_level(parent)
        {
            let name_node = parent.child_by_field_name("name")?;
            if name_node.kind() != "identifier" {
                return None;
            }
            let exported = parent
                .parent()
                .and_then(|decl| decl.parent())
                .is_some_and(|p| p.kind() == "export_statement");
            return Some((text(name_node, src).to_string(), parent, exported));
        }
        if parent.kind() == "export_statement" && parent.child_by_field_name("value") == Some(node)
        {
            return Some(("default".to_string(), parent, true));
        }
        None
    }

    fn enter_arrow_or_expression(&mut self, node: Node<'_>) {
        let src = self.src;
        if is_class_field_value(node) {
            // The enclosing field definition created the Method symbol.
            return;
        }
        if let Some((name, host, exported)) = self.arrow_host(node) {
            let params = params_of(node, src);
            let kind = if starts_upper(&name)
                && node.child_by_field_name("body").is_some_and(contains_jsx)
            {
                GraphSymbolKind::Component
            } else {
                GraphSymbolKind::Function
            };
            let signature = sig_to_body(node, src, host.start_byte());
            let index = self.push_symbol(
                node,
                name,
                None,
                kind,
                exported,
                params.clone(),
                return_type_of(node, src),
                signature,
            );
            if host.kind() == "variable_declarator"
                && let Some(symbol) = self.symbols.last_mut()
            {
                symbol.start_line = line_of(host);
            }
            let names = param_bindings(node, src);
            self.push_fn_frame(index, &params, names);
            return;
        }
        let label = node
            .child_by_field_name("parameters")
            .map(|p| clean(text(p, src), TEXT_MAX_CHARS))
            .unwrap_or_default();
        self.push_control(
            ControlFacts {
                kind: GraphControlKind::Closure,
                label,
                line: line_of(node),
            },
            None,
        );
        let params = params_of(node, src);
        let names = param_bindings(node, src);
        let bindings = names
            .into_iter()
            .map(|name| {
                let type_text = params
                    .iter()
                    .find(|p| p.name == name)
                    .and_then(|p| p.type_text.clone());
                Binding {
                    name,
                    type_text,
                    visible_from: 0,
                    symbol: false,
                }
            })
            .collect();
        self.scopes.push(bindings);
    }

    fn enter_method(&mut self, node: Node<'_>) {
        let src = self.src;
        let in_class = node.parent().is_some_and(|p| p.kind() == "class_body");
        if !in_class {
            let label = node
                .child_by_field_name("parameters")
                .map(|p| clean(text(p, src), TEXT_MAX_CHARS))
                .unwrap_or_default();
            self.push_control(
                ControlFacts {
                    kind: GraphControlKind::Closure,
                    label,
                    line: line_of(node),
                },
                None,
            );
            let params = params_of(node, src);
            let names = param_bindings(node, src);
            let bindings = names
                .into_iter()
                .map(|name| {
                    let type_text = params
                        .iter()
                        .find(|p| p.name == name)
                        .and_then(|p| p.type_text.clone());
                    Binding {
                        name,
                        type_text,
                        visible_from: 0,
                        symbol: false,
                    }
                })
                .collect();
            self.scopes.push(bindings);
            return;
        }
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = clean(text(name_node, src), TEXT_MAX_CHARS);
        let params = params_of(node, src);
        let names = param_bindings(node, src);
        let owner = self.class_owner.clone();
        let index = self.push_symbol(
            node,
            name,
            owner,
            GraphSymbolKind::Method,
            !has_private_modifier(node, src),
            params.clone(),
            return_type_of(node, src),
            sig_to_body(node, src, node.start_byte()),
        );
        self.push_fn_frame(index, &params, names);
    }

    fn enter_field(&mut self, node: Node<'_>) {
        let src = self.src;
        if !node.parent().is_some_and(|p| p.kind() == "class_body") {
            return;
        }
        let owner = self.class_owner.clone();
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = clean(text(name_node, src), TEXT_MAX_CHARS);
        let value = node.child_by_field_name("value");
        if is_class_field_method(node) {
            let value_node = value.unwrap_or(node);
            let params = params_of(value_node, src);
            let names = param_bindings(value_node, src);
            let index = self.push_symbol(
                node,
                name,
                owner,
                GraphSymbolKind::Method,
                !has_private_modifier(node, src),
                params.clone(),
                return_type_of(value_node, src).or_else(|| {
                    node.child_by_field_name("type")
                        .and_then(|t| type_annotation_text(t, src))
                }),
                sig_to_body(value_node, src, node.start_byte()),
            );
            self.push_fn_frame(index, &params, names);
            return;
        }
        let type_text = node
            .child_by_field_name("type")
            .and_then(|t| type_annotation_text(t, src))
            .or_else(|| value.and_then(|v| infer_new_type(v, src)));
        if let Some(type_text) = type_text
            && let Some(owner) = owner
        {
            self.fields.push(FieldFacts {
                owner,
                name,
                type_text,
            });
        }
    }

    fn enter_class(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, src).to_string();
        self.add_symbol_binding(name.clone(), 0);
        let sig = sig_to_body(node, src, node.start_byte());
        self.push_symbol(
            node,
            name.clone(),
            None,
            GraphSymbolKind::Class,
            is_exported_decl(node),
            Vec::new(),
            None,
            sig,
        );
        let frame = FnFrame {
            class_owner: self.class_owner.replace(name),
            enclosing: self.enclosing,
        };
        self.fn_frames.push(frame);
    }

    fn enter_interface(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, src).to_string();
        let sig = sig_to_body(node, src, node.start_byte());
        self.push_symbol(
            node,
            name.clone(),
            None,
            GraphSymbolKind::Interface,
            is_exported_decl(node),
            Vec::new(),
            None,
            sig,
        );
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        for member in named_children(body) {
            match member.kind() {
                "property_signature" => {
                    let (Some(member_name), Some(member_type)) = (
                        member.child_by_field_name("name"),
                        member.child_by_field_name("type"),
                    ) else {
                        continue;
                    };
                    if let Some(type_text) = type_annotation_text(member_type, src) {
                        self.fields.push(FieldFacts {
                            owner: name.clone(),
                            name: clean(text(member_name, src), TEXT_MAX_CHARS),
                            type_text,
                        });
                    }
                }
                "method_signature" => {
                    let Some(member_name) = member.child_by_field_name("name") else {
                        continue;
                    };
                    let member_name = clean(text(member_name, src), TEXT_MAX_CHARS);
                    let params = params_of(member, src);
                    let sig = clean_signature(slice(src, member.start_byte(), member.end_byte()));
                    self.push_symbol(
                        member,
                        member_name,
                        Some(name.clone()),
                        GraphSymbolKind::Method,
                        true,
                        params,
                        return_type_of(member, src),
                        sig,
                    );
                }
                _ => {}
            }
        }
    }

    fn collect_import(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(source) = node.child_by_field_name("source") else {
            return;
        };
        let Some(module) = string_literal_content(src, source) else {
            return;
        };
        let mut cursor = node.walk();
        let clause = node
            .children(&mut cursor)
            .find(|c| c.kind() == "import_clause");
        let Some(clause) = clause else {
            return;
        };
        for child in named_children(clause) {
            match child.kind() {
                "identifier" => {
                    self.imports.push(ImportFacts {
                        module: module.clone(),
                        imported: "default".to_string(),
                        local: text(child, src).to_string(),
                        reexport: false,
                        line: line_of(child),
                    });
                }
                "namespace_import" => {
                    if let Some(alias) = named_children(child).first() {
                        self.imports.push(ImportFacts {
                            module: module.clone(),
                            imported: "*".to_string(),
                            local: text(*alias, src).to_string(),
                            reexport: false,
                            line: line_of(*alias),
                        });
                    }
                }
                "named_imports" => {
                    for specifier in named_children(child) {
                        if specifier.kind() != "import_specifier" {
                            continue;
                        }
                        let Some(name) = specifier.child_by_field_name("name") else {
                            continue;
                        };
                        let imported = clean(text(name, src), TEXT_MAX_CHARS);
                        let local = specifier
                            .child_by_field_name("alias")
                            .map(|a| text(a, src).to_string())
                            .unwrap_or_else(|| imported.clone());
                        self.imports.push(ImportFacts {
                            module: module.clone(),
                            imported,
                            local,
                            reexport: false,
                            line: line_of(specifier),
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_export(&mut self, node: Node<'_>) {
        let src = self.src;
        if let Some(source) = node.child_by_field_name("source") {
            let Some(module) = string_literal_content(src, source) else {
                return;
            };
            let mut found = false;
            for child in named_children(node) {
                match child.kind() {
                    "export_clause" => {
                        for specifier in named_children(child) {
                            if specifier.kind() != "export_specifier" {
                                continue;
                            }
                            let Some(name) = specifier.child_by_field_name("name") else {
                                continue;
                            };
                            let imported = clean(text(name, src), TEXT_MAX_CHARS);
                            let local = specifier
                                .child_by_field_name("alias")
                                .map(|a| text(a, src).to_string())
                                .unwrap_or_else(|| imported.clone());
                            self.imports.push(ImportFacts {
                                module: module.clone(),
                                imported,
                                local,
                                reexport: true,
                                line: line_of(specifier),
                            });
                            found = true;
                        }
                    }
                    "namespace_export" => {
                        if let Some(alias) = named_children(child).first() {
                            self.imports.push(ImportFacts {
                                module: module.clone(),
                                imported: "*".to_string(),
                                local: text(*alias, src).to_string(),
                                reexport: true,
                                line: line_of(child),
                            });
                            found = true;
                        }
                    }
                    _ => {}
                }
            }
            if !found {
                self.imports.push(ImportFacts {
                    module,
                    imported: "*".to_string(),
                    local: "*".to_string(),
                    reexport: true,
                    line: line_of(node),
                });
            }
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "export_clause" => {
                    for specifier in named_children(child) {
                        if specifier.kind() != "export_specifier" {
                            continue;
                        }
                        if let Some(name) = specifier.child_by_field_name("name") {
                            self.local_exports.push(text(name, src).to_string());
                        }
                    }
                }
                "identifier" if node.child_by_field_name("value") == Some(child) => {
                    self.local_exports.push(text(child, src).to_string());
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
        if function.kind() == "import" {
            let args = node.child_by_field_name("arguments");
            if let Some(first) = args.and_then(|a| named_children(a).into_iter().next())
                && first.kind() == "string"
                && let Some(module) = string_literal_content(src, first)
            {
                self.imports.push(ImportFacts {
                    module,
                    imported: "*".to_string(),
                    local: "*".to_string(),
                    reexport: false,
                    line: line_of(first),
                });
            }
            return;
        }
        let (name, callee, name_node) = match function.kind() {
            "identifier" => (text(function, src).to_string(), RawCallee::Bare, function),
            "member_expression" => {
                let Some(property) = function.child_by_field_name("property") else {
                    return;
                };
                let Some(property_name) = member_property(function, src) else {
                    return;
                };
                let Some(object) = function.child_by_field_name("object") else {
                    return;
                };
                let receiver = self.receiver_of(object);
                (
                    property_name.to_string(),
                    RawCallee::Method(receiver),
                    property,
                )
            }
            _ => return,
        };
        let args_node = node.child_by_field_name("arguments");
        let args = args_node.map(|a| arg_texts(a, src)).unwrap_or_default();
        let (line, column) = line_col(name_node);
        let snippet = clean_snippet(slice(src, node.start_byte(), node.end_byte()));
        let call_snippet = snippet.clone();
        let is_bare = matches!(callee, RawCallee::Bare);
        let shadowed = is_bare && is_shadowed(&self.scopes, &name, name_node.start_byte());
        self.raw_calls.push(RawCall {
            key: Some(node.id()),
            name: name.clone(),
            callee,
            line,
            column,
            start_byte: name_node.start_byte(),
            enclosing: self.enclosing,
            snippet,
            control: self.controls_for(node),
            awaited: node
                .parent()
                .is_some_and(|p| p.kind() == "await_expression"),
            args: args.clone(),
            bound_to: self.bound_to(node),
            shadowed,
        });
        if let Some(args_node) = args_node {
            self.collect_call_channels(&name, args_node, line, &call_snippet);
        }
    }

    fn collect_call_channels(
        &mut self,
        name: &str,
        args_node: Node<'_>,
        line: u32,
        call_snippet: &str,
    ) {
        let src = self.src;
        let args = named_children(args_node);
        let Some(first) = args.first() else {
            return;
        };
        if first.kind() != "string" {
            return;
        }
        let Some(literal) = string_literal_content(src, *first) else {
            return;
        };
        if literal.chars().any(char::is_whitespace) {
            return;
        }
        let role = match name {
            "call" | "invoke" => {
                if name == "call" && !literal.contains('/') {
                    return;
                }
                ChannelRole::Request
            }
            "emit" => ChannelRole::Emit,
            "listen" => ChannelRole::Subscribe,
            _ => return,
        };
        self.channels.push(ChannelFacts {
            role,
            channel: literal,
            symbol: None,
            enclosing: self.enclosing,
            line,
            snippet: call_snippet.to_string(),
        });
    }

    fn handle_jsx(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let (name, position_node) = match name_node.kind() {
            "identifier" => {
                let raw = text(name_node, src);
                if !starts_upper(raw) {
                    return;
                }
                (raw.to_string(), name_node)
            }
            "member_expression" => {
                let Some(property) = name_node.child_by_field_name("property") else {
                    return;
                };
                let raw = text(property, src);
                if !starts_upper(raw) {
                    return;
                }
                (raw.to_string(), property)
            }
            _ => return,
        };
        let args = named_children(node)
            .into_iter()
            .filter(|c| c.kind() == "jsx_attribute")
            .map(|c| clean_arg(text(c, src)))
            .collect();
        let (line, column) = line_col(position_node);
        let shadowed = is_shadowed(&self.scopes, &name, position_node.start_byte());
        self.raw_calls.push(RawCall {
            key: Some(node.id()),
            name,
            callee: RawCallee::Jsx,
            line,
            column,
            start_byte: position_node.start_byte(),
            enclosing: self.enclosing,
            snippet: clean_snippet(slice(src, node.start_byte(), node.end_byte())),
            control: self.controls_for(node),
            awaited: false,
            args,
            bound_to: None,
            shadowed,
        });
    }

    fn receiver_of(&self, expr: Node<'_>) -> RawReceiver {
        let src = self.src;
        let mut fields: Vec<String> = Vec::new();
        let mut current = unwrap_ts(expr);
        while current.kind() == "member_expression" {
            let Some(property) = member_property(current, src) else {
                return RawReceiver::Other;
            };
            fields.push(property.to_string());
            let Some(object) = current.child_by_field_name("object") else {
                return RawReceiver::Other;
            };
            current = unwrap_ts(object);
        }
        fields.reverse();
        match current.kind() {
            "this" => {
                if fields.is_empty() {
                    RawReceiver::SelfValue
                } else {
                    RawReceiver::SelfField(fields)
                }
            }
            "identifier" => {
                let name = text(current, src).to_string();
                let type_text = lookup_type(&self.scopes, &name, current.start_byte());
                RawReceiver::Local {
                    name,
                    type_text,
                    fields,
                }
            }
            "call_expression" => RawReceiver::CallResultNode(current.id()),
            _ => RawReceiver::Other,
        }
    }

    fn bound_to(&self, call: Node<'_>) -> Option<String> {
        let src = self.src;
        let mut current = call;
        loop {
            let parent = current.parent()?;
            match parent.kind() {
                "parenthesized_expression"
                | "await_expression"
                | "non_null_expression"
                | "as_expression"
                | "satisfies_expression" => {
                    let inner = parent
                        .child_by_field_name("expression")
                        .or_else(|| parent.named_child(0));
                    if inner == Some(current) {
                        current = parent;
                        continue;
                    }
                    return None;
                }
                "variable_declarator" if parent.child_by_field_name("value") == Some(current) => {
                    let name = parent.child_by_field_name("name")?;
                    return Some(clean(text(name, src), TEXT_MAX_CHARS));
                }
                "assignment_expression" if parent.child_by_field_name("right") == Some(current) => {
                    let left = parent.child_by_field_name("left")?;
                    return Some(clean(text(left, src), TEXT_MAX_CHARS));
                }
                "return_statement" => return Some("return".to_string()),
                "arrow_function" if parent.child_by_field_name("body") == Some(current) => {
                    return Some("return".to_string());
                }
                _ => return None,
            }
        }
    }

    fn record_binding(&mut self, node: Node<'_>) {
        let src = self.src;
        let (name_node, type_node, value_node, visible_from) = match node.kind() {
            "variable_declarator" => (
                node.child_by_field_name("name"),
                node.child_by_field_name("type"),
                node.child_by_field_name("value"),
                node.end_byte(),
            ),
            "assignment_expression" => (
                node.child_by_field_name("left"),
                None,
                node.child_by_field_name("right"),
                node.end_byte(),
            ),
            _ => return,
        };
        let Some(name_node) = name_node else {
            return;
        };
        if matches!(
            name_node.kind(),
            "member_expression" | "subscript_expression"
        ) {
            return;
        }
        if let Some(value) = value_node
            && is_dynamic_import_value(value, src)
        {
            return;
        }
        let names = if name_node.kind() == "identifier" {
            vec![text(name_node, src).to_string()]
        } else {
            pattern_names(name_node, src)
        };
        if names.is_empty() {
            return;
        }
        for name in names {
            let type_text = if name_node.kind() == "identifier" {
                type_node
                    .and_then(|t| type_annotation_text(t, src))
                    .or_else(|| value_node.and_then(|v| infer_new_type(v, src)))
            } else {
                None
            };
            if let Some(scope) = self.scopes.last_mut() {
                scope.push(Binding {
                    name,
                    type_text,
                    visible_from,
                    symbol: false,
                });
            }
        }
    }

    fn finish_exports(symbols: &mut [SymbolFacts], local_exports: &[String]) {
        for symbol in symbols {
            if symbol.owner.is_none() && local_exports.contains(&symbol.name) {
                symbol.exported = true;
            }
        }
    }
}

fn is_class_field_value(node: Node<'_>) -> bool {
    node.parent().is_some_and(|p| {
        matches!(p.kind(), "field_definition" | "public_field_definition")
            && p.child_by_field_name("value") == Some(node)
    })
}

fn is_class_field_method(node: Node<'_>) -> bool {
    let Some(value) = node.child_by_field_name("value") else {
        return false;
    };
    matches!(value.kind(), "arrow_function" | "function_expression")
        && node.parent().is_some_and(|p| p.kind() == "class_body")
}

fn infer_new_type(value: Node<'_>, src: &str) -> Option<String> {
    let current = unwrap_ts(value);
    if current.kind() != "new_expression" {
        return None;
    }
    let constructor = current.child_by_field_name("constructor")?;
    let raw = match constructor.kind() {
        "identifier" => text(constructor, src).to_string(),
        "member_expression" => member_property(constructor, src)?.to_string(),
        _ => return None,
    };
    let stripped = strip_generics(&raw);
    if stripped.is_empty() {
        None
    } else {
        Some(stripped)
    }
}

fn block_control(node: Node<'_>, src: &str) -> Option<ControlFacts> {
    let parent = node.parent()?;
    match parent.kind() {
        "for_statement" if parent.child_by_field_name("body") == Some(node) => {
            let label = clean(
                slice(src, parent.start_byte(), node.start_byte()),
                TEXT_MAX_CHARS,
            );
            Some(ControlFacts {
                kind: GraphControlKind::Loop,
                label,
                line: line_of(parent),
            })
        }
        "for_in_statement" if parent.child_by_field_name("body") == Some(node) => {
            let label = match (
                parent.child_by_field_name("left"),
                parent.child_by_field_name("right"),
            ) {
                (Some(left), Some(right)) => clean(
                    slice(src, left.start_byte(), right.end_byte()),
                    TEXT_MAX_CHARS,
                ),
                _ => String::new(),
            };
            Some(ControlFacts {
                kind: GraphControlKind::Loop,
                label,
                line: line_of(parent),
            })
        }
        "while_statement" | "do_statement" if parent.child_by_field_name("body") == Some(node) => {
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
