//! Agent-side interface to the host-owned language servers (DES-G5-207).

use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use lsp_types::Diagnostic;
use serde_json::Value;
use windagent_code_api::LspLanguage;
use windagent_workspace_api::Workspace;

pub trait LspService: Send + Sync {
    fn request<'a>(
        &'a self,
        workspace: &'a dyn Workspace,
        request: LspRequest,
    ) -> BoxFuture<'a, Result<Value, String>>;

    fn diagnostics<'a>(
        &'a self,
        workspace: &'a dyn Workspace,
        path: &'a Path,
        text: String,
    ) -> BoxFuture<'a, Result<Vec<Diagnostic>, String>>;

    fn close_document<'a>(
        &'a self,
        workspace: &'a dyn Workspace,
        path: &'a Path,
    ) -> BoxFuture<'a, ()>;

    fn sync_existing<'a>(
        &'a self,
        workspace: &'a dyn Workspace,
        path: &'a Path,
        text: String,
    ) -> BoxFuture<'a, ()>;

    fn attach_diagnostics(&self) -> bool;
}

pub struct LspRequest {
    pub language: LspLanguage,
    pub document: Option<(PathBuf, String)>,
    pub method: &'static str,
    pub params: Value,
}

#[must_use]
pub fn language_id(path: &Path) -> Option<(LspLanguage, &'static str)> {
    use LspLanguage::*;
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "ts" | "mts" | "cts" => (Typescript, "typescript"),
            "tsx" => (Typescript, "typescriptreact"),
            "js" | "mjs" | "cjs" => (Typescript, "javascript"),
            "jsx" => (Typescript, "javascriptreact"),
            "py" | "pyi" => (Python, "python"),
            "rs" => (Rust, "rust"),
            _ => return None,
        },
    )
}

pub fn file_uri(path: &Path) -> Result<String, String> {
    let path = windagent_platform::fs::strip_verbatim(path);
    let url = url::Url::from_file_path(&path)
        .map_err(|()| format!("Invalid LSP path: {}", path.display()))?;
    // Round-trip through the same drive normalization as incoming URIs.
    normalize_uri(url.as_str())
}

pub fn normalize_uri(uri: &str) -> Result<String, String> {
    let mut url = url::Url::parse(uri).map_err(|error| error.to_string())?;
    if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
        return Err("Expected a file URI".into());
    }
    if cfg!(windows) {
        let decoded = percent_encoding::percent_decode_str(url.path())
            .decode_utf8()
            .map_err(|error| error.to_string())?;
        let bytes = decoded.as_bytes();
        if url.host_str().is_none()
            && bytes.first() == Some(&b'/')
            && bytes.get(1).is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(2..4) == Some(b":/")
        {
            // Change only the drive prefix. Preserve URL encoding for the rest.
            let raw = url.path();
            let offset = if raw.as_bytes().get(2) == Some(&b':') {
                3
            } else {
                5
            };
            if raw.as_bytes().get(offset) != Some(&b'/') {
                return Err("Invalid drive in file URI".into());
            }
            let prefix = format!(
                "/{}:{}",
                (bytes[1] as char).to_ascii_lowercase(),
                &raw[offset..]
            );
            url.set_path(&prefix);
        }
    }
    Ok(url.into())
}

pub fn uri_path(uri: &str) -> Result<PathBuf, String> {
    url::Url::parse(&normalize_uri(uri)?)
        .map_err(|error| error.to_string())?
        .to_file_path()
        .map_err(|()| "Invalid LSP file URI".into())
}
