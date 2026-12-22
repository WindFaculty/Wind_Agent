//! Mẫu tiếng Việt: hàm xử lý yêu cầu.
pub const RPC_STATUS: &str = "workspace/status";

/// Trả về trạng thái không gian làm việc.
pub fn status(workspace: &Workspace) -> Result<Status, String> {
    let label = "đang chạy";
    let ws = workspace.clone();
    ws.refresh()?;
    Ok(Status { label: label.to_string() })
}

#[cfg(test)]
mod tests {
    #[test]
    fn status_returns_label() {
        assert!(super::status(&Workspace::default()).is_ok());
    }
}
