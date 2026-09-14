//! Deterministic result ranking (P17.5). Given the same candidates and query,
//! the same order is always produced: match strength, then symbol-kind
//! priority, then path and position.

use crate::domain::{SymbolKind, SymbolRecord};

/// How a symbol matched a definition query, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchStrength {
    ExactQualified,
    ExactName,
    QualifiedSuffix,
    NamePrefix,
    NameContains,
}

impl MatchStrength {
    /// Ascending sort key: 0 is the strongest match.
    pub const fn rank(self) -> u8 {
        match self {
            Self::ExactQualified => 0,
            Self::ExactName => 1,
            Self::QualifiedSuffix => 2,
            Self::NamePrefix => 3,
            Self::NameContains => 4,
        }
    }
}

/// Match a symbol against a definition query.
pub fn match_strength(symbol: &SymbolRecord, query: &str) -> Option<MatchStrength> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    if symbol.qualified_name == query {
        return Some(MatchStrength::ExactQualified);
    }
    if symbol.name == query {
        return Some(MatchStrength::ExactName);
    }
    if symbol.qualified_name.ends_with(&format!("::{query}"))
        || symbol.qualified_name.ends_with(&format!(".{query}"))
    {
        return Some(MatchStrength::QualifiedSuffix);
    }
    if symbol.name.starts_with(query) {
        return Some(MatchStrength::NamePrefix);
    }
    if symbol.name.contains(query) {
        return Some(MatchStrength::NameContains);
    }
    None
}

/// Kind priority for equally strong matches: callable and type definitions
/// first, containers last.
pub const fn kind_priority(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Function => 10,
        SymbolKind::Struct => 9,
        SymbolKind::Enum => 8,
        SymbolKind::Trait => 7,
        SymbolKind::Static => 6,
        SymbolKind::Const => 5,
        SymbolKind::TypeAlias => 4,
        SymbolKind::Macro => 3,
        SymbolKind::Module => 2,
        SymbolKind::Impl => 1,
        SymbolKind::Crate => 0,
    }
}

/// Filter to matching symbols and order them deterministically.
pub fn rank<'a>(
    symbols: impl IntoIterator<Item = &'a SymbolRecord>,
    query: &str,
) -> Vec<&'a SymbolRecord> {
    let mut ranked: Vec<(&'a SymbolRecord, MatchStrength)> = symbols
        .into_iter()
        .filter_map(|symbol| match_strength(symbol, query).map(|strength| (symbol, strength)))
        .collect();
    ranked.sort_by(|(a, a_strength), (b, b_strength)| {
        a_strength
            .rank()
            .cmp(&b_strength.rank())
            .then_with(|| kind_priority(b.kind).cmp(&kind_priority(a.kind)))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line_range.start.cmp(&b.line_range.start))
            .then_with(|| a.symbol_id.cmp(&b.symbol_id))
    });
    ranked.into_iter().map(|(symbol, _)| symbol).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{ByteRange, FactOrigin, LineRange, SymbolId, SymbolKind, Visibility};

    fn symbol(path: &str, kind: SymbolKind, name: &str, qualified: &str) -> SymbolRecord {
        SymbolRecord {
            symbol_id: SymbolId::derive(path, qualified, kind),
            kind,
            name: name.to_string(),
            qualified_name: qualified.to_string(),
            path: path.to_string(),
            byte_range: ByteRange::new(0, 1).unwrap(),
            line_range: LineRange::new(1, 1).unwrap(),
            signature: String::new(),
            parent: None,
            visibility: Visibility::Private,
            origin: FactOrigin::Source,
        }
    }

    #[test]
    fn ranking_prefers_exact_then_kind() {
        let function = symbol("a.rs", SymbolKind::Function, "try_complete", "try_complete");
        let method = symbol(
            "b.rs",
            SymbolKind::Function,
            "try_complete",
            "CodingLoop::try_complete",
        );
        let struct_like = symbol(
            "c.rs",
            SymbolKind::Struct,
            "try_complete",
            "execution::try_complete",
        );
        let ranked = rank(vec![&struct_like, &method, &function], "try_complete");
        assert_eq!(
            ranked
                .iter()
                .map(|symbol| symbol.path.as_str())
                .collect::<Vec<_>>(),
            vec!["a.rs", "b.rs", "c.rs"],
            "exact name, then function kinds by path, then the struct"
        );

        let (m1, m2, m3) = (&method, &function, &struct_like);
        let qualified = rank(vec![m1, m2, m3], "CodingLoop::try_complete");
        assert_eq!(qualified.len(), 1);
        assert_eq!(qualified[0].path, "b.rs");
    }

    #[test]
    fn ranking_is_stable_for_identical_inputs() {
        let a = symbol("a.rs", SymbolKind::Function, "run", "run");
        let b = symbol("b.rs", SymbolKind::Function, "run", "run");
        let first = rank(vec![&a, &b], "run");
        let second = rank(vec![&b, &a], "run");
        assert_eq!(
            first.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            second.iter().map(|s| s.path.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(first[0].path, "a.rs");
    }
}
