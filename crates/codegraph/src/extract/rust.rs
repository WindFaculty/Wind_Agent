//! Rust facts.

use tree_sitter::Node;
use windagent_protocol::v3::{GraphControlKind, GraphSymbolKind};

use super::{
    Binding, RawCall, RawCallee, RawReceiver, TEXT_MAX_CHARS, clean, clean_arg, clean_signature,
    clean_snippet, clip_chars, finish_calls, is_shadowed, line_col, line_of, lookup_type,
    redact_secrets, slice, string_literal_content, strip_references, text, walk_tree,
};
use crate::facts::{
    ChannelFacts, ChannelRole, ControlFacts, FieldFacts, FileFacts, ImportFacts, ParamFacts,
    SIGNATURE_MAX_CHARS, SymbolFacts,
};

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "yield", "box", "try", "macro",
];

struct FnFrame {
    owner: Option<String>,
    trait_name: Option<String>,
    enclosing: Option<u32>,
}

struct State<'a> {
    src: &'a str,
    symbols: Vec<SymbolFacts>,
    raw_calls: Vec<RawCall>,
    imports: Vec<ImportFacts>,
    fields: Vec<FieldFacts>,
    channels: Vec<ChannelFacts>,
    owner: Option<String>,
    trait_name: Option<String>,
    owner_frames: Vec<(Option<String>, Option<String>)>,
    fn_frames: Vec<FnFrame>,
    test_frames: Vec<bool>,
    in_test: bool,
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
        channels: Vec::new(),
        owner: None,
        trait_name: None,
        owner_frames: Vec::new(),
        fn_frames: Vec::new(),
        test_frames: Vec::new(),
        in_test: false,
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
    facts.channels = state.channels;
}

fn collect_attrs(node: Node<'_>, src: &str) -> Vec<String> {
    let mut attrs = Vec::new();
    let mut prev = node.prev_sibling();
    while let Some(sibling) = prev {
        match sibling.kind() {
            "attribute_item" => attrs.push(text(sibling, src).to_string()),
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        prev = sibling.prev_sibling();
    }
    attrs
}

fn attr_parts(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("#[")
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    match inner.split_once('(') {
        Some((path, rest)) => {
            let args = rest.strip_suffix(')').unwrap_or(rest);
            (path.trim().to_string(), args.to_string())
        }
        None => (inner.trim().to_string(), String::new()),
    }
}

fn has_cfg_test(attrs: &[String]) -> bool {
    attrs.iter().any(|raw| {
        let (path, args) = attr_parts(raw);
        if path != "cfg" {
            return false;
        }
        let trimmed = args.trim();
        if trimmed.starts_with("not(") {
            return false;
        }
        trimmed
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .any(|token| token == "test")
    })
}

fn is_test_attr(attrs: &[String]) -> bool {
    attrs.iter().any(|raw| {
        let (path, _) = attr_parts(raw);
        path == "test" || path.ends_with("::test")
    })
}

fn has_attr_path(attrs: &[String], wanted: &str) -> bool {
    attrs.iter().any(|raw| attr_parts(raw).0 == wanted)
}

fn is_pub(node: Node<'_>, src: &str) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "visibility_modifier" && text(child, src).trim() == "pub" {
            return true;
        }
    }
    false
}

fn has_visibility(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "visibility_modifier" {
            return true;
        }
    }
    false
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
    out.trim().trim_end_matches("::").to_string()
}

fn type_name_from_text(raw: &str) -> Option<String> {
    let stripped = strip_generics(raw);
    let last = stripped.rsplit("::").next()?.trim();
    if last.is_empty() || !last.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(last.to_string())
}

fn type_path_from_text(raw: &str) -> Option<String> {
    let stripped = strip_generics(raw);
    let trimmed = stripped.trim().trim_end_matches("::").trim();
    let last = trimmed.rsplit("::").next()?;
    if last.is_empty() || !last.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(trimmed.to_string())
}

/// `Some(name)` / `Ok(name)` / `Err(name)` pattern wrapper.
fn wrapped_pattern_binding(pattern: Node<'_>, src: &str) -> Option<(String, String)> {
    let mut pattern = pattern;
    while pattern.kind() == "match_pattern" {
        pattern = pattern.named_child(0)?;
    }
    if pattern.kind() != "tuple_struct_pattern" {
        return None;
    }
    let type_node = pattern.child_by_field_name("type")?;
    let wrapper = text(type_node, src).rsplit("::").next()?.trim().to_string();
    if !matches!(wrapper.as_str(), "Some" | "Ok" | "Err") {
        return None;
    }
    let mut binding = None;
    let mut cursor = pattern.walk();
    for child in pattern.children(&mut cursor) {
        if Some(child) == Some(type_node) || !child.is_named() {
            continue;
        }
        if child.kind() == "identifier" {
            if binding.is_some() {
                return None;
            }
            binding = Some(text(child, src).to_string());
        } else {
            return None;
        }
    }
    Some((wrapper, binding?))
}

fn unwrap_pattern_type(text: &str, wrapper: &str) -> Option<String> {
    let s = text.trim();
    let lt = s.find('<')?;
    let head = s[..lt].trim();
    let head_name = head.rsplit("::").next().unwrap_or(head).trim();
    let expected = if wrapper == "Some" {
        "Option"
    } else {
        "Result"
    };
    if head_name != expected {
        return None;
    }
    let tail = &s[lt + 1..];
    let close = matching_angle_end(tail)?;
    let inner = &tail[..close];
    let args = split_top_level_args(inner);
    let picked = if wrapper == "Err" {
        args.get(1).copied()
    } else {
        args.first().copied()
    };
    let picked = picked?.trim();
    if picked.is_empty() {
        None
    } else {
        Some(picked.to_string())
    }
}

fn matching_angle_end(tail: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (idx, ch) in tail.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_args(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(text[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out
}

fn sig_before_body(node: Node<'_>, src: &str) -> String {
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |b| b.start_byte());
    clean_signature(slice(src, node.start_byte(), end))
}

fn sig_before_token(node: Node<'_>, src: &str, token: &str) -> String {
    let mut cursor = node.walk();
    let mut end = node.end_byte();
    for child in node.children(&mut cursor) {
        if child.kind() == token {
            end = child.start_byte();
            break;
        }
    }
    let raw = slice(src, node.start_byte(), end).trim_end_matches(';');
    clean_signature(raw)
}

fn params_of(node: Node<'_>, src: &str) -> Vec<ParamFacts> {
    let mut params = Vec::new();
    let Some(list) = node.child_by_field_name("parameters") else {
        return params;
    };
    let mut cursor = list.walk();
    for child in list.children(&mut cursor) {
        match child.kind() {
            "parameter" => {
                let Some(pattern) = child.child_by_field_name("pattern") else {
                    continue;
                };
                let name = clean(text(pattern, src), TEXT_MAX_CHARS);
                // `self: &Arc<Self>` is a receiver like `&self`.
                if name == "self" {
                    continue;
                }
                let type_text = child
                    .child_by_field_name("type")
                    .map(|t| clean(text(t, src), SIGNATURE_MAX_CHARS));
                params.push(ParamFacts { name, type_text });
            }
            "variadic_parameter" => {
                let type_text = child
                    .child_by_field_name("type")
                    .map(|t| clean(text(t, src), SIGNATURE_MAX_CHARS));
                params.push(ParamFacts {
                    name: "...".to_string(),
                    type_text,
                });
            }
            _ => {}
        }
    }
    params
}

fn closure_params(node: Node<'_>, src: &str) -> Vec<ParamFacts> {
    let mut params = Vec::new();
    let Some(list) = node.child_by_field_name("parameters") else {
        return params;
    };
    let mut cursor = list.walk();
    for child in list.children(&mut cursor) {
        if child.kind() == "parameter" {
            let Some(pattern) = child.child_by_field_name("pattern") else {
                continue;
            };
            let name = clean(text(pattern, src), TEXT_MAX_CHARS);
            let type_text = child
                .child_by_field_name("type")
                .map(|t| clean(text(t, src), SIGNATURE_MAX_CHARS));
            params.push(ParamFacts { name, type_text });
        }
    }
    params
}

fn pattern_names(node: Node<'_>, src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        match current.kind() {
            "identifier" => {
                let name = text(current, src);
                // Uppercase identifiers in patterns are paths, variants or
                // types, not bindings.
                let upper = name.chars().next().is_some_and(|c| c.is_uppercase());
                if name != "_" && !upper {
                    names.push(name.to_string());
                }
                continue;
            }
            "scoped_identifier"
            | "scoped_type_identifier"
            | "field_identifier"
            | "type_identifier"
            | "primitive_type"
            | "self"
            | "super"
            | "crate" => continue,
            _ => {}
        }
        let count = current.child_count();
        for index in 0..count {
            let Some(child) = current.child(index) else {
                continue;
            };
            let field = current.field_name_for_child(index);
            if matches!(field, Some("condition" | "type" | "trait" | "path")) {
                continue;
            }
            stack.push(child);
        }
    }
    names.sort();
    names.dedup();
    names
}

fn function_param_names(node: Node<'_>, src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Some(list) = node.child_by_field_name("parameters") else {
        return names;
    };
    let mut cursor = list.walk();
    for child in list.children(&mut cursor) {
        if child.kind() == "parameter"
            && let Some(pattern) = child.child_by_field_name("pattern")
        {
            names.extend(pattern_names(pattern, src));
        }
    }
    names.sort();
    names.dedup();
    names
}

fn closure_param_names(node: Node<'_>, src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Some(list) = node.child_by_field_name("parameters") else {
        return names;
    };
    let mut cursor = list.walk();
    for child in list.children(&mut cursor) {
        match child.kind() {
            "parameter" => {
                if let Some(pattern) = child.child_by_field_name("pattern") {
                    names.extend(pattern_names(pattern, src));
                }
            }
            "identifier" => {
                let name = text(child, src);
                if name != "_" {
                    names.push(name.to_string());
                }
            }
            _ => {}
        }
    }
    names.sort();
    names.dedup();
    names
}

fn return_type_of(node: Node<'_>, src: &str) -> Option<String> {
    let rt = node.child_by_field_name("return_type")?;
    let stripped = strip_references(text(rt, src));
    if stripped.is_empty() {
        None
    } else {
        Some(clip_chars(&redact_secrets(&stripped), SIGNATURE_MAX_CHARS))
    }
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

fn unwrap_rust(mut node: Node<'_>) -> Node<'_> {
    loop {
        match node.kind() {
            "parenthesized_expression"
            | "try_expression"
            | "await_expression"
            | "reference_expression" => {
                let Some(inner) = node.named_child(0) else {
                    return node;
                };
                node = inner;
            }
            _ => return node,
        }
    }
}

impl<'a> State<'a> {
    fn enter(&mut self, node: Node<'_>) {
        let src = self.src;
        match node.kind() {
            "function_item" | "function_signature_item" => {
                let attrs = collect_attrs(node, src);
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, src).to_string())
                    .unwrap_or_default();
                let is_method = self.owner.is_some();
                let params = params_of(node, src);
                let is_test = self.in_test || has_cfg_test(&attrs) || is_test_attr(&attrs);
                let exported = is_pub(node, src);
                let symbol = SymbolFacts {
                    name: name.clone(),
                    owner: self.owner.clone(),
                    trait_name: self.trait_name.clone(),
                    kind: if is_method {
                        GraphSymbolKind::Method
                    } else {
                        GraphSymbolKind::Function
                    },
                    start_line: line_of(node),
                    end_line: u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX),
                    signature: sig_before_body(node, src),
                    exported,
                    is_test,
                    params: params.clone(),
                    return_type: return_type_of(node, src),
                };
                let index = u32::try_from(self.symbols.len()).unwrap_or(u32::MAX);
                let sig_snippet = symbol.signature.clone();
                let cmd = has_attr_path(&attrs, "tauri::command");
                self.symbols.push(symbol);
                if cmd {
                    self.channels.push(ChannelFacts {
                        role: ChannelRole::Handler,
                        channel: name.clone(),
                        symbol: Some(name.clone()),
                        enclosing: Some(index),
                        line: line_of(node),
                        snippet: clip_chars(&sig_snippet, 120),
                    });
                }
                let frame = FnFrame {
                    owner: self.owner.take(),
                    trait_name: self.trait_name.take(),
                    enclosing: self.enclosing.replace(index),
                };
                self.fn_frames.push(frame);
                let param_names = function_param_names(node, src);
                if !self.scopes.is_empty() {
                    self.add_symbol_binding(name.clone());
                }
                let bindings = param_names
                    .into_iter()
                    .map(|binding_name| {
                        let type_text = params
                            .iter()
                            .find(|p| p.name == binding_name)
                            .and_then(|p| p.type_text.clone());
                        Binding {
                            name: binding_name,
                            type_text,
                            visible_from: 0,
                            symbol: false,
                        }
                    })
                    .collect();
                self.scopes.push(bindings);
            }
            "struct_item" => {
                let attrs = collect_attrs(node, src);
                let Some(name_node) = node.child_by_field_name("name") else {
                    return;
                };
                let name = text(name_node, src).to_string();
                let symbol = SymbolFacts {
                    name: name.clone(),
                    owner: None,
                    trait_name: None,
                    kind: GraphSymbolKind::Struct,
                    start_line: line_of(node),
                    end_line: u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX),
                    signature: sig_before_body(node, src),
                    exported: is_pub(node, src),
                    is_test: self.in_test || has_cfg_test(&attrs),
                    params: Vec::new(),
                    return_type: None,
                };
                self.symbols.push(symbol);
                if let Some(body) = node.child_by_field_name("body") {
                    let mut cursor = body.walk();
                    for field in body.children(&mut cursor) {
                        if field.kind() != "field_declaration" {
                            continue;
                        }
                        let (Some(field_name), Some(field_type)) = (
                            field.child_by_field_name("name"),
                            field.child_by_field_name("type"),
                        ) else {
                            continue;
                        };
                        self.fields.push(FieldFacts {
                            owner: name.clone(),
                            name: text(field_name, src).to_string(),
                            type_text: clean(text(field_type, src), SIGNATURE_MAX_CHARS),
                        });
                    }
                }
            }
            "enum_item" => {
                let attrs = collect_attrs(node, src);
                if let Some(name_node) = node.child_by_field_name("name") {
                    self.push_simple_symbol(
                        node,
                        name_node,
                        GraphSymbolKind::Enum,
                        is_pub(node, src),
                        self.in_test || has_cfg_test(&attrs),
                        sig_before_body(node, src),
                    );
                }
            }
            "trait_item" => {
                let attrs = collect_attrs(node, src);
                let Some(name_node) = node.child_by_field_name("name") else {
                    return;
                };
                let name = text(name_node, src).to_string();
                self.push_simple_symbol(
                    node,
                    name_node,
                    GraphSymbolKind::Trait,
                    is_pub(node, src),
                    self.in_test || has_cfg_test(&attrs),
                    sig_before_body(node, src),
                );
                self.owner_frames
                    .push((self.owner.take(), self.trait_name.take()));
                self.owner = Some(name);
            }
            "type_item" => {
                let attrs = collect_attrs(node, src);
                if let Some(name_node) = node.child_by_field_name("name") {
                    let raw = slice(src, node.start_byte(), node.end_byte());
                    self.push_simple_symbol(
                        node,
                        name_node,
                        GraphSymbolKind::TypeAlias,
                        is_pub(node, src),
                        self.in_test || has_cfg_test(&attrs),
                        clean_signature(raw),
                    );
                }
            }
            "const_item" | "static_item" => {
                let attrs = collect_attrs(node, src);
                let Some(name_node) = node.child_by_field_name("name") else {
                    return;
                };
                let name = text(name_node, src).to_string();
                let sig = sig_before_token(node, src, "=");
                let kind = GraphSymbolKind::Constant;
                self.push_simple_symbol(
                    node,
                    name_node,
                    kind,
                    is_pub(node, src),
                    self.in_test || has_cfg_test(&attrs),
                    sig,
                );
                if node.kind() == "const_item"
                    && let Some(value) = node.child_by_field_name("value")
                    && let Some(literal) = string_literal_content(src, value)
                    && literal.contains('/')
                {
                    self.channels.push(ChannelFacts {
                        role: ChannelRole::Name,
                        channel: literal,
                        symbol: Some(name),
                        enclosing: self.enclosing,
                        line: line_of(node),
                        snippet: clean_snippet(slice(src, node.start_byte(), node.end_byte())),
                    });
                }
            }
            "macro_definition" => {
                let attrs = collect_attrs(node, src);
                let Some(name_node) = node.child_by_field_name("name") else {
                    return;
                };
                let exported = is_pub(node, src) || has_attr_path(&attrs, "macro_export");
                let end = name_node.end_byte();
                let sig = clean_signature(slice(src, node.start_byte(), end));
                self.push_simple_symbol(
                    node,
                    name_node,
                    GraphSymbolKind::Macro,
                    exported,
                    self.in_test || has_cfg_test(&attrs),
                    sig,
                );
            }
            "impl_item" => {
                let attrs = collect_attrs(node, src);
                self.test_frames.push(self.in_test);
                self.in_test = self.in_test || has_cfg_test(&attrs);
                let owner = node
                    .child_by_field_name("type")
                    .and_then(|t| type_name_from_text(text(t, src)));
                let trait_name = node
                    .child_by_field_name("trait")
                    .and_then(|t| type_name_from_text(text(t, src)));
                self.owner_frames
                    .push((self.owner.take(), self.trait_name.take()));
                self.owner = owner;
                self.trait_name = trait_name;
            }
            "mod_item" => {
                let attrs = collect_attrs(node, src);
                self.test_frames.push(self.in_test);
                self.in_test = self.in_test || has_cfg_test(&attrs);
            }
            "use_declaration" => {
                self.collect_use(node, has_visibility(node));
            }
            "block" => {
                if let Some(frame) = block_control(node, src) {
                    self.push_control(frame, None);
                }
                self.scopes.push(Vec::new());
            }
            "for_expression" => {
                let bindings = node
                    .child_by_field_name("pattern")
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
            }
            "if_expression" => {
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
            "match_arm" => {
                let pattern = node.child_by_field_name("pattern");
                let label = pattern
                    .map(|p| clean(text(p, src), TEXT_MAX_CHARS))
                    .unwrap_or_default();
                let scrutinee_type = node
                    .parent()
                    .and_then(|block| block.parent())
                    .filter(|parent| parent.kind() == "match_expression")
                    .and_then(|parent| parent.child_by_field_name("value"))
                    .filter(|value| value.kind() == "identifier")
                    .and_then(|value| {
                        lookup_type(&self.scopes, text(value, src), value.start_byte())
                    });
                let wrapped = pattern
                    .and_then(|p| wrapped_pattern_binding(p, src))
                    .and_then(|(wrapper, binding)| {
                        let outer = scrutinee_type.clone()?;
                        Some((binding, unwrap_pattern_type(&outer, &wrapper)?))
                    });
                let bindings = pattern
                    .map(|p| pattern_names(p, src))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|name| {
                        let type_text = if let Some((binding, inner)) = &wrapped
                            && *binding == name
                        {
                            Some(inner.clone())
                        } else {
                            lookup_type(&self.scopes, &name, node.start_byte())
                        };
                        Binding {
                            name,
                            type_text,
                            visible_from: 0,
                            symbol: false,
                        }
                    })
                    .collect();
                self.scopes.push(bindings);
                self.push_control(
                    ControlFacts {
                        kind: GraphControlKind::MatchArm,
                        label,
                        line: line_of(node),
                    },
                    None,
                );
            }
            "closure_expression" | "async_block" => {
                let frames = closure_frames(node, src);
                for frame in frames {
                    self.push_control(frame, None);
                }
                let bindings = if node.kind() == "closure_expression" {
                    let params = closure_params(node, src);
                    closure_param_names(node, src)
                        .into_iter()
                        .map(|name| {
                            let type_text = params
                                .iter()
                                .find(|p| p.name == name)
                                .and_then(|p| p.type_text.clone())
                                .or_else(|| lookup_type(&self.scopes, &name, node.start_byte()));
                            Binding {
                                name,
                                type_text,
                                visible_from: 0,
                                symbol: false,
                            }
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                self.scopes.push(bindings);
            }
            "call_expression" => {
                self.handle_call(node);
            }
            "macro_invocation" => {
                self.handle_macro_invocation(node);
            }
            _ => {}
        }
        // `let` bindings are recorded on leave, after the initializer, so
        // `let x = x.foo()` still resolves the outer `x`.
    }

    fn leave(&mut self, node: Node<'_>) {
        let src = self.src;
        match node.kind() {
            "function_item" | "function_signature_item" => {
                self.scopes.pop();
                if let Some(frame) = self.fn_frames.pop() {
                    self.owner = frame.owner;
                    self.trait_name = frame.trait_name;
                    self.enclosing = frame.enclosing;
                }
            }
            "trait_item" => {
                if let Some((owner, trait_name)) = self.owner_frames.pop() {
                    self.owner = owner;
                    self.trait_name = trait_name;
                }
            }
            "impl_item" => {
                if let Some((owner, trait_name)) = self.owner_frames.pop() {
                    self.owner = owner;
                    self.trait_name = trait_name;
                }
                if let Some(prev) = self.test_frames.pop() {
                    self.in_test = prev;
                }
            }
            "mod_item" => {
                if let Some(prev) = self.test_frames.pop() {
                    self.in_test = prev;
                }
            }
            "block" => {
                if block_control(node, src).is_some() {
                    self.pop_control();
                }
                self.scopes.pop();
            }
            "for_expression" => {
                self.scopes.pop();
            }
            "if_expression" | "else_clause" => {
                self.pop_control();
            }
            "match_arm" => {
                self.pop_control();
                self.scopes.pop();
            }
            "closure_expression" | "async_block" => {
                let count = closure_frames(node, src).len();
                for _ in 0..count {
                    self.pop_control();
                }
                self.scopes.pop();
            }
            "let_declaration" => {
                self.record_let(node);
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

    fn push_simple_symbol(
        &mut self,
        node: Node<'_>,
        name_node: Node<'_>,
        kind: GraphSymbolKind,
        exported: bool,
        is_test: bool,
        signature: String,
    ) {
        self.symbols.push(SymbolFacts {
            name: text(name_node, self.src).to_string(),
            owner: None,
            trait_name: None,
            kind,
            start_line: line_of(node),
            end_line: u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX),
            signature,
            exported,
            is_test,
            params: Vec::new(),
            return_type: None,
        });
    }

    fn record_let(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(pattern) = node.child_by_field_name("pattern") else {
            return;
        };
        let names = pattern_names(pattern, src);
        if names.is_empty() {
            return;
        }
        let simple = pattern.kind() == "identifier";
        let type_text = if let Some(annotation) = node.child_by_field_name("type") {
            Some(clean(text(annotation, src), SIGNATURE_MAX_CHARS))
        } else if simple {
            node.child_by_field_name("value")
                .and_then(|value| infer_constructor_type(value, src))
        } else {
            None
        };
        let wrapped = wrapped_pattern_binding(pattern, src).and_then(|(wrapper, binding)| {
            let value = node.child_by_field_name("value")?;
            let outer = if value.kind() == "identifier" {
                lookup_type(&self.scopes, text(value, src), value.start_byte())
            } else {
                None
            }?;
            Some((binding, unwrap_pattern_type(&outer, &wrapper)?))
        });
        for name in names {
            let binding_type = if simple {
                type_text.clone()
            } else if let Some((binding, inner)) = &wrapped
                && *binding == name
            {
                Some(inner.clone())
            } else {
                lookup_type(&self.scopes, &name, pattern.start_byte())
            };
            if let Some(scope) = self.scopes.last_mut() {
                scope.push(Binding {
                    name,
                    type_text: binding_type,
                    visible_from: node.end_byte(),
                    symbol: false,
                });
            }
        }
    }

    fn collect_use(&mut self, node: Node<'_>, reexport: bool) {
        let Some(argument) = node.child_by_field_name("argument") else {
            return;
        };
        let mut stack: Vec<(Node<'_>, Option<String>)> = vec![(argument, None)];
        while let Some((current, prefix)) = stack.pop() {
            let src = self.src;
            match current.kind() {
                "scoped_use_list" => {
                    let base = match (prefix, current.child_by_field_name("path")) {
                        (Some(p), Some(path)) => Some(format!("{p}::{}", text(path, src))),
                        (None, Some(path)) => Some(text(path, src).to_string()),
                        (p, None) => p,
                    };
                    if let Some(list) = current.child_by_field_name("list") {
                        stack.push((list, base));
                    }
                }
                "use_list" => {
                    let children = named_children(current);
                    for child in children.into_iter().rev() {
                        stack.push((child, prefix.clone()));
                    }
                }
                "use_as_clause" => {
                    let Some(path) = current.child_by_field_name("path") else {
                        continue;
                    };
                    let Some(alias) = current.child_by_field_name("alias") else {
                        continue;
                    };
                    let full = join_path(prefix.as_deref(), text(path, src));
                    let (module, imported) = split_last(&full);
                    self.imports.push(ImportFacts {
                        module,
                        imported,
                        local: text(alias, src).to_string(),
                        reexport,
                        line: line_of(path),
                    });
                }
                "use_wildcard" => {
                    let raw = text(current, src).trim();
                    let base = raw.trim_end_matches('*').trim_end_matches("::");
                    let module = join_path(prefix.as_deref(), base);
                    self.imports.push(ImportFacts {
                        module,
                        imported: "*".to_string(),
                        local: "*".to_string(),
                        reexport,
                        line: line_of(current),
                    });
                }
                _ => {
                    let raw = text(current, src).trim();
                    if raw.is_empty() {
                        continue;
                    }
                    if raw == "self" {
                        let module = prefix.clone().unwrap_or_default();
                        let local = module
                            .rsplit("::")
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("self")
                            .to_string();
                        self.imports.push(ImportFacts {
                            module,
                            imported: "self".to_string(),
                            local,
                            reexport,
                            line: line_of(current),
                        });
                        continue;
                    }
                    let full = join_path(prefix.as_deref(), raw);
                    let (module, imported) = split_last(&full);
                    self.imports.push(ImportFacts {
                        module,
                        imported: imported.clone(),
                        local: imported,
                        reexport,
                        line: line_of(current),
                    });
                }
            }
        }
    }

    fn handle_call(&mut self, node: Node<'_>) {
        let src = self.src;
        let Some(mut function) = node.child_by_field_name("function") else {
            return;
        };
        while function.kind() == "generic_function" {
            match function.child_by_field_name("function") {
                Some(inner) => function = inner,
                None => break,
            }
        }
        let (name, callee, name_node) = match function.kind() {
            "identifier" => (text(function, src).to_string(), RawCallee::Bare, function),
            "scoped_identifier" => {
                let Some(name_node) = function.child_by_field_name("name") else {
                    return;
                };
                let path = function
                    .child_by_field_name("path")
                    .map(|p| clean(text(p, src), 120))
                    .unwrap_or_default();
                (
                    text(name_node, src).to_string(),
                    RawCallee::Path(path),
                    name_node,
                )
            }
            "field_expression" => {
                let Some(field_node) = function.child_by_field_name("field") else {
                    return;
                };
                let Some(value) = function.child_by_field_name("value") else {
                    return;
                };
                let receiver = self.receiver_of(value);
                (
                    text(field_node, src).to_string(),
                    RawCallee::Method(receiver),
                    field_node,
                )
            }
            _ => return,
        };
        let args_node = node.child_by_field_name("arguments");
        let args = args_node.map(|a| arg_texts(a, src)).unwrap_or_default();
        let (line, column) = line_col(name_node);
        let snippet = clean_snippet(slice(
            src,
            node.start_byte(),
            outer_wrapper(node).end_byte(),
        ));
        let is_bare = matches!(callee, RawCallee::Bare);
        let shadowed = is_bare && is_shadowed(&self.scopes, &name, name_node.start_byte());
        let raw = RawCall {
            key: Some(node.id()),
            name: name.clone(),
            callee,
            line,
            column,
            start_byte: name_node.start_byte(),
            enclosing: self.enclosing,
            snippet,
            control: self.controls_for(node),
            awaited: is_awaited(node),
            args: args.clone(),
            bound_to: self.bound_to(node),
            shadowed,
        };
        let call_snippet = raw.snippet.clone();
        self.raw_calls.push(raw);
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
        match name {
            "register" | "register_detailed" => {
                let channel = match first.kind() {
                    "string_literal" => string_literal_content(src, *first),
                    "identifier" => {
                        let t = clean(text(*first, src), TEXT_MAX_CHARS);
                        (!t.is_empty()).then_some(t)
                    }
                    "scoped_identifier" => {
                        let raw = text(*first, src);
                        let last = raw.rsplit("::").next().unwrap_or(raw);
                        let t = clean(last, TEXT_MAX_CHARS);
                        (!t.is_empty()).then_some(t)
                    }
                    _ => None,
                };
                let Some(channel) = channel else {
                    return;
                };
                let Some(handler) = find_handler(args_node, src) else {
                    return;
                };
                self.channels.push(ChannelFacts {
                    role: ChannelRole::Handler,
                    channel,
                    symbol: Some(handler),
                    enclosing: self.enclosing,
                    line,
                    snippet: call_snippet.to_string(),
                });
            }
            "emit" | "listen" => {
                if !matches!(first.kind(), "string_literal" | "raw_string_literal") {
                    return;
                }
                let Some(literal) = string_literal_content(src, *first) else {
                    return;
                };
                self.channels.push(ChannelFacts {
                    role: if name == "emit" {
                        ChannelRole::Emit
                    } else {
                        ChannelRole::Subscribe
                    },
                    channel: literal,
                    symbol: None,
                    enclosing: self.enclosing,
                    line,
                    snippet: call_snippet.to_string(),
                });
            }
            _ => {}
        }
    }

    fn receiver_of(&mut self, expr: Node<'_>) -> RawReceiver {
        let src = self.src;
        let mut fields: Vec<String> = Vec::new();
        let mut current = unwrap_rust(expr);
        while current.kind() == "field_expression" {
            let Some(field) = current.child_by_field_name("field") else {
                break;
            };
            fields.push(text(field, src).to_string());
            let Some(value) = current.child_by_field_name("value") else {
                break;
            };
            current = unwrap_rust(value);
        }
        fields.reverse();
        match current.kind() {
            "self" => {
                if fields.is_empty() {
                    RawReceiver::SelfValue
                } else {
                    RawReceiver::SelfField(fields)
                }
            }
            "identifier" => {
                let name = text(current, src).to_string();
                if name == "self" {
                    if fields.is_empty() {
                        RawReceiver::SelfValue
                    } else {
                        RawReceiver::SelfField(fields)
                    }
                } else {
                    let type_text = lookup_type(&self.scopes, &name, current.start_byte());
                    RawReceiver::Local {
                        name,
                        type_text,
                        fields,
                    }
                }
            }
            "call_expression" => RawReceiver::CallResultNode(current.id()),
            _ => RawReceiver::Other,
        }
    }

    fn bound_to(&mut self, call: Node<'_>) -> Option<String> {
        let src = self.src;
        let mut current = call;
        loop {
            let parent = current.parent()?;
            match parent.kind() {
                "try_expression"
                | "await_expression"
                | "parenthesized_expression"
                | "reference_expression" => {
                    if parent.named_child(0) == Some(current) {
                        current = parent;
                        continue;
                    }
                    return None;
                }
                "let_declaration" if parent.child_by_field_name("value") == Some(current) => {
                    let pattern = parent.child_by_field_name("pattern")?;
                    return Some(clean(text(pattern, src), TEXT_MAX_CHARS));
                }
                "assignment_expression" if parent.child_by_field_name("right") == Some(current) => {
                    let left = parent.child_by_field_name("left")?;
                    return Some(clean(text(left, src), TEXT_MAX_CHARS));
                }
                "return_expression" => return Some("return".to_string()),
                _ => return None,
            }
        }
    }

    fn handle_macro_invocation(&mut self, node: Node<'_>) {
        let src = self.src;
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() != "token_tree" {
                continue;
            }
            let tokens = flatten_tokens(child, src);
            self.scan_macro_tokens(&tokens);
        }
    }

    fn scan_macro_tokens(&mut self, tokens: &[Tok<'_>]) {
        let mut i = 0;
        while i < tokens.len() {
            if tokens[i].kind != TokKind::Ident {
                i += 1;
                continue;
            }
            if i > 0 && tokens[i - 1].kind == TokKind::PathSep {
                i += 1;
                continue;
            }
            // Path chain `a::b::name(` with optional turbofish.
            if i + 1 < tokens.len() && tokens[i + 1].kind == TokKind::PathSep {
                let mut segments = vec![i];
                let mut j = i;
                while j + 2 < tokens.len()
                    && tokens[j + 1].kind == TokKind::PathSep
                    && tokens[j + 2].kind == TokKind::Ident
                {
                    j += 2;
                    segments.push(j);
                }
                let mut k = j + 1;
                if k + 1 < tokens.len()
                    && tokens[k].kind == TokKind::PathSep
                    && tokens[k + 1].kind == TokKind::Other
                    && tokens[k + 1].text == "<"
                {
                    let mut depth = 0usize;
                    let mut m = k + 1;
                    while m < tokens.len() {
                        if tokens[m].kind == TokKind::Other && tokens[m].text == "<" {
                            depth += 1;
                        } else if tokens[m].kind == TokKind::Other && tokens[m].text == ">" {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                m += 1;
                                break;
                            }
                        }
                        m += 1;
                    }
                    k = m;
                }
                if k < tokens.len() && tokens[k].kind == TokKind::Open('(') {
                    let name_idx = *segments.last().unwrap_or(&i);
                    let name = tokens[name_idx].text.to_string();
                    if segments.len() == 1 {
                        if !is_keyword(&name) {
                            self.push_macro_call(tokens, i, name_idx, name, RawCallee::Bare, k);
                        }
                    } else {
                        let path = segments[..segments.len() - 1]
                            .iter()
                            .map(|&idx| tokens[idx].text)
                            .collect::<Vec<_>>()
                            .join("::");
                        self.push_macro_call(tokens, i, name_idx, name, RawCallee::Path(path), k);
                    }
                    i = j + 1;
                    continue;
                }
            }
            // Method `recv.name(`.
            let is_method = i >= 2 && tokens[i - 1].kind == TokKind::Dot;
            if is_method {
                let name = tokens[i].text.to_string();
                if i + 1 < tokens.len() && tokens[i + 1].kind == TokKind::Open('(') {
                    let (receiver, base_idx) = self.macro_receiver(tokens, i);
                    self.push_macro_call(
                        tokens,
                        base_idx,
                        i,
                        name,
                        RawCallee::Method(receiver),
                        i + 1,
                    );
                }
                i += 1;
                continue;
            }
            if i + 1 < tokens.len() && tokens[i + 1].kind == TokKind::Open('(') {
                let name = tokens[i].text.to_string();
                if !is_keyword(&name) {
                    self.push_macro_call(tokens, i, i, name, RawCallee::Bare, i + 1);
                }
            }
            i += 1;
        }
    }

    fn macro_receiver(&self, tokens: &[Tok<'_>], name_idx: usize) -> (RawReceiver, usize) {
        let Some(mut cur) = name_idx.checked_sub(2) else {
            return (RawReceiver::Other, name_idx);
        };
        let mut fields: Vec<String> = Vec::new();
        while tokens[cur].kind == TokKind::Ident {
            if cur >= 2
                && tokens[cur - 1].kind == TokKind::Dot
                && tokens[cur - 2].kind == TokKind::Ident
            {
                fields.push(tokens[cur].text.to_string());
                cur -= 2;
                continue;
            }
            break;
        }
        if tokens[cur].kind != TokKind::Ident {
            return (RawReceiver::Other, name_idx);
        }
        fields.reverse();
        let base_tok = &tokens[cur];
        let receiver = if base_tok.text == "self" || base_tok.text == "this" {
            if fields.is_empty() {
                RawReceiver::SelfValue
            } else {
                RawReceiver::SelfField(fields)
            }
        } else {
            let type_text = lookup_type(&self.scopes, base_tok.text, base_tok.start);
            RawReceiver::Local {
                name: base_tok.text.to_string(),
                type_text,
                fields,
            }
        };
        (receiver, cur)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_macro_call(
        &mut self,
        tokens: &[Tok<'_>],
        receiver_start_idx: usize,
        name_idx: usize,
        name: String,
        callee: RawCallee,
        open_idx: usize,
    ) {
        let src = self.src;
        let (line, column) = (tokens[name_idx].line, tokens[name_idx].col);
        let mut close_idx = None;
        let mut depth = 0usize;
        let mut args = Vec::new();
        let mut arg_start = tokens[open_idx].end;
        let mut k = open_idx + 1;
        while k < tokens.len() {
            match tokens[k].kind {
                TokKind::Open(_) => depth += 1,
                TokKind::Close(_) => {
                    if depth == 0 {
                        let raw = slice(src, arg_start, tokens[k].start);
                        let cleaned = clean_arg(raw);
                        if !cleaned.is_empty() {
                            args.push(cleaned);
                        }
                        close_idx = Some(k);
                        break;
                    }
                    depth -= 1;
                }
                TokKind::Comma if depth == 0 => {
                    let raw = slice(src, arg_start, tokens[k].start);
                    let cleaned = clean_arg(raw);
                    if !cleaned.is_empty() {
                        args.push(cleaned);
                    }
                    arg_start = tokens[k].end;
                }
                _ => {}
            }
            k += 1;
        }
        let end_byte = close_idx.map_or(tokens[name_idx].end, |c| tokens[c].end);
        let start_byte = tokens[receiver_start_idx].start;
        let is_bare = matches!(callee, RawCallee::Bare);
        let shadowed = is_bare && is_shadowed(&self.scopes, &name, tokens[name_idx].start);
        self.raw_calls.push(RawCall {
            key: None,
            name,
            callee,
            line,
            column,
            start_byte: tokens[name_idx].start,
            enclosing: self.enclosing,
            snippet: clean_snippet(slice(src, start_byte, end_byte)),
            control: self.controls.clone(),
            awaited: false,
            args,
            bound_to: None,
            shadowed,
        });
    }
}

fn outer_wrapper(node: Node<'_>) -> Node<'_> {
    let mut outer = node;
    while let Some(parent) = outer.parent() {
        match parent.kind() {
            "try_expression" | "await_expression" | "parenthesized_expression"
                if parent.named_child(0) == Some(outer) =>
            {
                outer = parent;
            }
            _ => break,
        }
    }
    outer
}

fn is_keyword(name: &str) -> bool {
    KEYWORDS.contains(&name)
}

fn is_awaited(node: Node<'_>) -> bool {
    let mut current = node;
    loop {
        let Some(parent) = current.parent() else {
            return false;
        };
        match parent.kind() {
            "await_expression" => {
                return parent.named_child(0) == Some(current);
            }
            "try_expression" | "parenthesized_expression"
                if parent.named_child(0) == Some(current) =>
            {
                current = parent;
            }
            _ => return false,
        }
    }
}

fn join_path(prefix: Option<&str>, rest: &str) -> String {
    match prefix {
        Some(p) if !p.is_empty() && !rest.is_empty() => format!("{p}::{rest}"),
        Some(p) if !p.is_empty() => p.to_string(),
        _ => rest.to_string(),
    }
}

fn split_last(full: &str) -> (String, String) {
    match full.rsplit_once("::") {
        Some((module, imported)) => (module.to_string(), imported.to_string()),
        None => (String::new(), full.to_string()),
    }
}

fn block_control(node: Node<'_>, src: &str) -> Option<ControlFacts> {
    let parent = node.parent()?;
    match parent.kind() {
        "while_expression" if parent.child_by_field_name("body") == Some(node) => {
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
        "for_expression" if parent.child_by_field_name("body") == Some(node) => {
            let label = parent
                .child_by_field_name("value")
                .map(|c| clean(text(c, src), TEXT_MAX_CHARS))
                .unwrap_or_default();
            Some(ControlFacts {
                kind: GraphControlKind::Loop,
                label,
                line: line_of(parent),
            })
        }
        "loop_expression" if parent.child_by_field_name("body") == Some(node) => {
            Some(ControlFacts {
                kind: GraphControlKind::Loop,
                label: String::new(),
                line: line_of(parent),
            })
        }
        _ => None,
    }
}

fn closure_frames(node: Node<'_>, src: &str) -> Vec<ControlFacts> {
    let mut frames = Vec::new();
    if let Some(call) = spawn_call_of(node, src) {
        let label = call
            .child_by_field_name("function")
            .map(|f| clean(text(f, src), TEXT_MAX_CHARS))
            .unwrap_or_default();
        frames.push(ControlFacts {
            kind: GraphControlKind::Spawn,
            label,
            line: line_of(call),
        });
    }
    let label = if node.kind() == "closure_expression" {
        node.child_by_field_name("parameters")
            .map(|p| clean(text(p, src), TEXT_MAX_CHARS))
            .unwrap_or_default()
    } else {
        "async".to_string()
    };
    frames.push(ControlFacts {
        kind: GraphControlKind::Closure,
        label,
        line: line_of(node),
    });
    frames
}

fn spawn_call_of<'t>(node: Node<'t>, src: &str) -> Option<Node<'t>> {
    let args = node.parent()?;
    if args.kind() != "arguments" {
        return None;
    }
    let call = args.parent()?;
    if call.kind() != "call_expression" {
        return None;
    }
    let function = call.child_by_field_name("function")?;
    let name = match function.kind() {
        "identifier" => text(function, src),
        "scoped_identifier" => function
            .child_by_field_name("name")
            .map(|n| text(n, src))
            .unwrap_or(""),
        _ => return None,
    };
    (name == "spawn" || name == "spawn_blocking").then_some(call)
}

fn arg_texts(arguments: Node<'_>, src: &str) -> Vec<String> {
    named_children(arguments)
        .into_iter()
        .map(|child| clean_arg(text(child, src)))
        .collect()
}

fn infer_constructor_type(value: Node<'_>, src: &str) -> Option<String> {
    match value.kind() {
        "call_expression" => {
            let mut function = value.child_by_field_name("function")?;
            while function.kind() == "generic_function" {
                function = function.child_by_field_name("function")?;
            }
            if function.kind() != "scoped_identifier" {
                return None;
            }
            let name = text(function.child_by_field_name("name")?, src);
            if name != "new" && name != "default" {
                return None;
            }
            let path = function.child_by_field_name("path")?;
            let type_path = type_path_from_text(text(path, src))?;
            let last = type_path.rsplit("::").next().unwrap_or(&type_path);
            if matches!(last, "Arc" | "Box" | "Rc") && name == "new" {
                let args = value.child_by_field_name("arguments")?;
                let first = named_children(args).into_iter().next()?;
                let inner = match first.kind() {
                    "reference_expression" => first.named_child(0).unwrap_or(first),
                    _ => first,
                };
                return infer_constructor_type(inner, src)
                    .or_else(|| infer_struct_or_new(inner, src));
            }
            Some(type_path)
        }
        "struct_expression" => {
            let name = value.child_by_field_name("name")?;
            type_path_from_text(text(name, src))
        }
        _ => None,
    }
}

fn infer_struct_or_new(value: Node<'_>, src: &str) -> Option<String> {
    if value.kind() == "struct_expression" {
        let name = value.child_by_field_name("name")?;
        return type_path_from_text(text(name, src));
    }
    None
}

fn find_handler(args: Node<'_>, src: &str) -> Option<String> {
    let arguments = named_children(args);
    if let Some(handler_arg) = arguments.get(2) {
        match handler_arg.kind() {
            "identifier" => return Some(text(*handler_arg, src).to_string()),
            "scoped_identifier" => {
                return handler_arg
                    .child_by_field_name("name")
                    .map(|n| text(n, src).to_string());
            }
            "generic_function" => {
                let inner = handler_arg
                    .child_by_field_name("function")
                    .unwrap_or(*handler_arg);
                if inner.kind() == "identifier" {
                    return Some(text(inner, src).to_string());
                }
                if inner.kind() == "scoped_identifier" {
                    return inner
                        .child_by_field_name("name")
                        .map(|n| text(n, src).to_string());
                }
            }
            _ => {}
        }
        if !matches!(
            handler_arg.kind(),
            "closure_expression" | "call_expression" | "async_block" | "block"
        ) {
            return None;
        }
    }
    let start = arguments.get(2).copied().unwrap_or(args);
    let mut stack: Vec<Node<'_>> = named_children(start);
    stack.reverse();
    while let Some(node) = stack.pop() {
        if node.kind() == "call_expression"
            && let Some(mut function) = node.child_by_field_name("function")
        {
            while function.kind() == "generic_function" {
                match function.child_by_field_name("function") {
                    Some(inner) => function = inner,
                    None => break,
                }
            }
            let candidate = match function.kind() {
                "identifier" => Some(text(function, src)),
                "scoped_identifier" => function.child_by_field_name("name").map(|n| text(n, src)),
                _ => None,
            };
            if let Some(name) = candidate
                && name != "pin"
                && name != "new"
                && name != "register"
                && name != "register_detailed"
            {
                return Some(name.to_string());
            }
        }
        let children = named_children(node);
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Ident,
    PathSep,
    Dot,
    Comma,
    Open(char),
    Close(char),
    Other,
}

struct Tok<'a> {
    kind: TokKind,
    text: &'a str,
    line: u32,
    col: u32,
    start: usize,
    end: usize,
}

fn flatten_tokens<'a, 't>(tree: Node<'t>, src: &'a str) -> Vec<Tok<'a>> {
    let mut tokens = Vec::new();
    let mut stack: Vec<Node<'t>> = vec![tree];
    while let Some(node) = stack.pop() {
        if node.kind() == "token_tree" {
            let mut children: Vec<Node<'t>> = Vec::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                children.push(child);
            }
            for child in children.into_iter().rev() {
                stack.push(child);
            }
            continue;
        }
        push_token(node, src, &mut tokens);
    }
    tokens
}

fn push_token<'a>(node: Node<'_>, src: &'a str, tokens: &mut Vec<Tok<'a>>) {
    let raw = text(node, src);
    let (line, col) = line_col(node);
    let start = node.start_byte();
    let end = node.end_byte();
    let kind = match node.kind() {
        // Inside a macro these keep their own kind: `crate::x::f()`,
        // `self.f()`, `T::default()`.
        "identifier" | "crate" | "super" | "self" | "default" | "union" | "raw" => TokKind::Ident,
        "::" => TokKind::PathSep,
        "." => TokKind::Dot,
        "," => TokKind::Comma,
        "line_comment" | "block_comment" => return,
        "(" => TokKind::Open('('),
        ")" => TokKind::Close(')'),
        "[" => TokKind::Open('['),
        "]" => TokKind::Close(']'),
        "{" => TokKind::Open('{'),
        "}" => TokKind::Close('}'),
        _ => TokKind::Other,
    };
    tokens.push(Tok {
        kind,
        text: raw,
        line,
        col,
        start,
        end,
    });
}
