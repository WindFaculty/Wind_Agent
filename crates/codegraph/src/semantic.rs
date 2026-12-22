//! Call targets proven by a type checker (rust-analyzer SCIP export).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Definition position in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub path: String,
    /// 1-based line of the definition's name.
    pub line: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticFile {
    /// Hash of the content the type checker saw.
    pub content_hash: String,
    /// `(line, column)` of a name token, as in `CallFacts`, to its definition.
    /// `None` proves that the target lives outside the workspace.
    pub targets: HashMap<(u32, u32), Option<Target>>,
}

/// Per-file results by workspace-relative path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticIndex {
    pub files: HashMap<String, SemanticFile>,
}

/// `scip.PositionEncoding.UTF8CodeUnitOffsetFromLineStart`.
const UTF8_COLUMNS: u64 = 1;
const DEFINITION_ROLE: u64 = 1;

/// The bytes are not a SCIP index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScipError {
    Truncated,
    Malformed(&'static str),
}

impl std::fmt::Display for ScipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => f.write_str("SCIP index is truncated"),
            Self::Malformed(what) => write!(f, "SCIP index is malformed: {what}"),
        }
    }
}

impl std::error::Error for ScipError {}

/// Decodes a SCIP index into the targets of every name that can be called.
///
/// `hash_of` returns the hash the type checker saw for a workspace-relative
/// path, or `None` for a path outside the workspace; such a document neither
/// gets targets nor provides definitions. A symbol defined in several places
/// proves nothing and is left out.
pub fn decode_scip(
    bytes: &[u8],
    hash_of: impl Fn(&str) -> Option<String>,
) -> Result<SemanticIndex, ScipError> {
    let mut documents = Vec::new();
    for field in Fields(bytes) {
        if let (2, Value::Bytes(data)) = field? {
            let document = Document::decode(data)?;
            if let Some(hash) = hash_of(&document.path) {
                documents.push((document, hash));
            }
        }
    }

    // `None` marks a symbol with more than one definition.
    let mut definitions: HashMap<&str, Option<Target>> = HashMap::new();
    for (document, _) in &documents {
        for occurrence in &document.occurrences {
            if !occurrence.is_definition {
                continue;
            }
            let target = Target {
                path: document.path.clone(),
                line: occurrence.line,
            };
            definitions
                .entry(occurrence.symbol)
                .and_modify(|known| {
                    if known.as_ref() != Some(&target) {
                        *known = None;
                    }
                })
                .or_insert(Some(target));
        }
    }

    let mut index = SemanticIndex::default();
    for (document, content_hash) in &documents {
        // Other encodings count columns differently from `CallFacts`.
        if document.position_encoding != UTF8_COLUMNS {
            continue;
        }
        let mut targets = HashMap::new();
        for occurrence in &document.occurrences {
            if occurrence.is_definition || !is_callable(occurrence.symbol) {
                continue;
            }
            let target = match definitions.get(occurrence.symbol) {
                Some(Some(target)) => Some(target.clone()),
                Some(None) => continue,
                None => None,
            };
            targets.insert((occurrence.line, occurrence.column), target);
        }
        index.files.insert(
            document.path.clone(),
            SemanticFile {
                content_hash: content_hash.clone(),
                targets,
            },
        );
    }
    Ok(index)
}

/// Methods and functions, types used as constructors, and macros.
fn is_callable(symbol: &str) -> bool {
    symbol.ends_with(").") || symbol.ends_with('#') || symbol.ends_with('!')
}

struct Document<'a> {
    path: String,
    position_encoding: u64,
    occurrences: Vec<Occurrence<'a>>,
}

struct Occurrence<'a> {
    symbol: &'a str,
    /// 1-based, like `CallFacts`.
    line: u32,
    column: u32,
    is_definition: bool,
}

impl<'a> Document<'a> {
    fn decode(data: &'a [u8]) -> Result<Self, ScipError> {
        let mut document = Self {
            path: String::new(),
            position_encoding: 0,
            occurrences: Vec::new(),
        };
        for field in Fields(data) {
            match field? {
                (1, Value::Bytes(path)) => document.path = text(path)?.replace('\\', "/"),
                (2, Value::Bytes(data)) => {
                    if let Some(occurrence) = Occurrence::decode(data)? {
                        document.occurrences.push(occurrence);
                    }
                }
                (6, Value::Number(encoding)) => document.position_encoding = encoding,
                _ => {}
            }
        }
        Ok(document)
    }
}

impl<'a> Occurrence<'a> {
    /// `None` for occurrences of no use: locals and those without a position.
    fn decode(data: &'a [u8]) -> Result<Option<Self>, ScipError> {
        let mut range = [None; 2];
        let mut symbol = "";
        let mut roles = 0;
        for field in Fields(data) {
            match field? {
                (1, Value::Bytes(mut packed)) => {
                    for slot in &mut range {
                        if !packed.is_empty() {
                            *slot = Some(varint(&mut packed)?);
                        }
                    }
                }
                (2, Value::Bytes(name)) => symbol = text(name)?,
                (3, Value::Number(value)) => roles = value,
                _ => {}
            }
        }
        let [Some(line), Some(column)] = range else {
            return Ok(None);
        };
        if symbol.is_empty() || symbol.starts_with("local ") {
            return Ok(None);
        }
        Ok(Some(Self {
            symbol,
            line: one_based(line)?,
            column: one_based(column)?,
            is_definition: roles & DEFINITION_ROLE != 0,
        }))
    }
}

fn one_based(position: u64) -> Result<u32, ScipError> {
    u32::try_from(position)
        .ok()
        .and_then(|position| position.checked_add(1))
        .ok_or(ScipError::Malformed("position out of range"))
}

fn text(bytes: &[u8]) -> Result<&str, ScipError> {
    std::str::from_utf8(bytes).map_err(|_| ScipError::Malformed("string is not UTF-8"))
}

enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    /// Fixed-width values; no field read here uses them.
    Skipped,
}

/// The fields of one protobuf message.
struct Fields<'a>(&'a [u8]);

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u64, Value<'a>), ScipError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.read();
        if field.is_err() {
            self.0 = &[];
        }
        Some(field)
    }
}

impl<'a> Fields<'a> {
    fn read(&mut self) -> Result<(u64, Value<'a>), ScipError> {
        let key = varint(&mut self.0)?;
        let value = match key & 7 {
            0 => Value::Number(varint(&mut self.0)?),
            1 => {
                self.take(8)?;
                Value::Skipped
            }
            2 => {
                let length = varint(&mut self.0)?;
                Value::Bytes(self.take(length)?)
            }
            5 => {
                self.take(4)?;
                Value::Skipped
            }
            _ => return Err(ScipError::Malformed("unsupported wire type")),
        };
        Ok((key >> 3, value))
    }

    fn take(&mut self, length: u64) -> Result<&'a [u8], ScipError> {
        let (taken, rest) = usize::try_from(length)
            .ok()
            .and_then(|length| self.0.split_at_checked(length))
            .ok_or(ScipError::Truncated)?;
        self.0 = rest;
        Ok(taken)
    }
}

fn varint(bytes: &mut &[u8]) -> Result<u64, ScipError> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or(ScipError::Truncated)?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err(ScipError::Malformed("varint is too long"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: u64, out: &mut Vec<u8>) {
        let mut value = value;
        while value >= 0x80 {
            out.push((value as u8) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn bytes(field: u64, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        number(field << 3 | 2, &mut out);
        number(data.len() as u64, &mut out);
        out.extend_from_slice(data);
        out
    }

    fn scalar(field: u64, value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        number(field << 3, &mut out);
        number(value, &mut out);
        out
    }

    fn occurrence(line: u64, column: u64, symbol: &str, roles: u64) -> Vec<u8> {
        let mut range = Vec::new();
        for value in [line, column, column + 1] {
            number(value, &mut range);
        }
        let mut data = bytes(1, &range);
        data.extend(bytes(2, symbol.as_bytes()));
        data.extend(scalar(3, roles));
        bytes(2, &data)
    }

    fn document(path: &str, encoding: u64, occurrences: &[Vec<u8>]) -> Vec<u8> {
        let mut data = bytes(1, path.as_bytes());
        data.extend(occurrences.concat());
        data.extend(scalar(6, encoding));
        bytes(2, &data)
    }

    fn known(path: &str) -> Option<String> {
        (!path.starts_with("..")).then(|| format!("hash of {path}"))
    }

    fn sample() -> Vec<u8> {
        let mut index = document(
            "src\\lib.rs",
            1,
            &[
                occurrence(0, 3, "c 1 run().", 1),
                occurrence(4, 4, "c 1 helper().", 0),
                occurrence(5, 4, "std 1 drop().", 0),
                occurrence(6, 4, "c 1 twice().", 0),
                occurrence(7, 4, "local 3", 0),
                occurrence(8, 4, "c 1 SOME_CONST.", 0),
            ],
        );
        index.extend(document(
            "src/a.rs",
            1,
            &[
                occurrence(9, 7, "c 1 helper().", 1),
                occurrence(2, 0, "c 1 twice().", 1),
                occurrence(3, 0, "c 1 twice().", 1),
            ],
        ));
        index
    }

    #[test]
    fn resolves_calls_to_workspace_definitions_and_proves_external_ones() {
        let index = decode_scip(&sample(), known).expect("decode");
        let file = &index.files["src/lib.rs"];
        assert_eq!(file.content_hash, "hash of src/lib.rs");
        assert_eq!(
            file.targets[&(5, 5)],
            Some(Target {
                path: "src/a.rs".into(),
                line: 10
            })
        );
        assert_eq!(file.targets[&(6, 5)], None);
        // Ambiguous, local and non-callable names prove nothing.
        assert_eq!(file.targets.len(), 2);
    }

    #[test]
    fn documents_outside_the_workspace_provide_nothing() {
        let index = decode_scip(&sample(), |path| (path == "src/lib.rs").then(|| "h".into()))
            .expect("decode");
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files["src/lib.rs"].targets[&(5, 5)], None);
    }

    #[test]
    fn columns_in_another_encoding_are_not_trusted() {
        let data = document("a.rs", 2, &[occurrence(1, 1, "c 1 f().", 0)]);
        assert!(decode_scip(&data, known).expect("decode").files.is_empty());
    }

    #[test]
    fn unknown_fields_are_skipped() {
        let mut data = scalar(99, 7);
        data.extend([0x99, 0x06, 0, 0, 0, 0, 0, 0, 0, 0]);
        data.extend([0x9d, 0x06, 0, 0, 0, 0]);
        data.extend(sample());
        assert_eq!(decode_scip(&data, known).expect("decode").files.len(), 2);
    }

    #[test]
    fn damaged_input_is_an_error_and_never_a_panic() {
        let data = sample();
        for end in 0..data.len() {
            let _ = decode_scip(&data[..end], known);
        }
        for at in 0..data.len() {
            for value in [0x00, 0x07, 0x7f, 0x80, 0xff] {
                let mut damaged = data.clone();
                damaged[at] = value;
                let _ = decode_scip(&damaged, known);
            }
        }
        assert_eq!(
            decode_scip(&data[..data.len() - 1], known),
            Err(ScipError::Truncated)
        );
        assert_eq!(
            decode_scip(&[0x12, 0xff, 0xff, 0xff, 0xff, 0x7f], known),
            Err(ScipError::Truncated)
        );
        assert!(decode_scip(&[0x80; 32], known).is_err());
    }

    #[test]
    #[ignore = "needs WINDAGENT_SCIP_SAMPLE pointing at a real index"]
    fn decodes_a_real_index() {
        let path = std::env::var("WINDAGENT_SCIP_SAMPLE").expect("WINDAGENT_SCIP_SAMPLE");
        let data = std::fs::read(path).expect("read sample");
        let started = std::time::Instant::now();
        let index = decode_scip(&data, known).expect("decode");
        let targets = index.files.values().flat_map(|file| file.targets.values());
        let (inside, outside): (Vec<_>, Vec<_>) = targets.partition(|target| target.is_some());
        println!(
            "files {}, workspace targets {}, external {}, {:?}",
            index.files.len(),
            inside.len(),
            outside.len(),
            started.elapsed()
        );
        assert!(!inside.is_empty());
    }
}
