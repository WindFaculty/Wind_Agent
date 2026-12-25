//! A workspace as the folder a machine shares.

use std::sync::Arc;

use windagent_types::{SessionId, VersionToken};
use windagent_vm_api::{ChangeOrigin, FolderChange, FolderWrite};
use windagent_workspace::{ChangeSet, ChangeSetDraft, Edit, ReadResult, Workspace};
use windagent_workspace_api::ChangeSource;

pub(super) struct Folder(pub Arc<Workspace>);

impl Folder {
    fn version_of(&self, path: &str) -> Result<VersionToken, String> {
        let resolved =
            windagent_workspace::resolve(&self.0, path, None).map_err(|e| e.to_string())?;
        match windagent_workspace::read_text(&self.0, &resolved).map_err(|e| e.to_string())? {
            ReadResult::Text(read) => Ok(read.version),
            ReadResult::Binary(_) => Err("tệp đích nhị phân".into()),
        }
    }

    /// A failed step uses the draft up, so each change gets a draft of its own.
    fn draft(&self, session: Option<SessionId>, change: FolderChange) -> Result<ChangeSet, String> {
        let draft = ChangeSetDraft::new(Arc::clone(&self.0))
            .source(ChangeSource::Agent)
            .session(session);
        let version = change.version.ok_or("thiếu phiên bản tệp");
        match change.write {
            FolderWrite::Create(text) => draft.create(&change.path, text),
            FolderWrite::Replace(text) => draft.update(&change.path, &version?, Edit::Text(text)),
            FolderWrite::Delete => draft.delete(&change.path, &version?),
        }
        .and_then(ChangeSetDraft::build)
        .map_err(|e| e.to_string())
    }
    /// Checks a change without writing. The answer is the version it was
    /// checked against.
    pub(super) fn check(
        &self,
        path: String,
        write: FolderWrite,
    ) -> Result<Option<VersionToken>, String> {
        let version = match write {
            FolderWrite::Create(_) => None,
            FolderWrite::Replace(_) | FolderWrite::Delete => Some(self.version_of(&path)?),
        };
        let change = FolderChange {
            path,
            write,
            version: version.clone(),
        };
        self.draft(None, change)?;
        Ok(version)
    }

    pub(super) async fn commit(
        &self,
        origin: ChangeOrigin,
        changes: Vec<FolderChange>,
    ) -> Result<(), String> {
        let mut whole: Option<ChangeSet> = None;
        for change in changes {
            let one = self.draft(Some(origin.session_id.clone()), change)?;
            match whole.as_mut() {
                Some(whole) => whole.ops.extend(one.ops),
                None => whole = Some(one),
            }
        }
        let mut whole = whole.ok_or("không có thay đổi")?;
        if let Some(call) = origin.call {
            whole.turn_id = Some(call.turn_id);
            whole.tool_call_id = Some(call.tool_call_id);
        }
        let written = self.0.commit(whole).await;
        written.map(|_| ()).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use windagent_types::{ToolCallId, TurnId};
    use windagent_vm_api::CallOrigin;

    use super::*;

    fn open(dir: &Path) -> Arc<Workspace> {
        let root = dir.join("ws");
        std::fs::create_dir_all(&root).expect("mkdir");
        let profile = windagent_disk::ProfileRoot::new(dir.join("profile"));
        let audit = Arc::new(windagent_audit::AuditLog::open(profile.clone()).expect("audit"));
        windagent_workspace::WorkspaceRegistry::with_audit(profile, audit)
            .open(&root)
            .expect("open workspace")
    }

    fn prepare(folder: &Folder, path: &str, write: FolderWrite) -> Result<FolderChange, String> {
        let version = folder.check(path.to_string(), write.clone())?;
        Ok(FolderChange {
            path: path.to_string(),
            write,
            version,
        })
    }

    #[tokio::test]
    async fn files_from_the_guest_are_one_recorded_change_of_their_command() {
        let temp = tempfile::tempdir().expect("temp");
        let workspace = open(temp.path());
        let root = workspace.root().to_path_buf();
        std::fs::write(root.join("edit.txt"), "old").expect("write");
        std::fs::write(root.join("gone.txt"), "old").expect("write");
        let folder = Folder(Arc::clone(&workspace));
        let changes = vec![
            prepare(&folder, "edit.txt", FolderWrite::Replace("new".into())).expect("replace"),
            prepare(&folder, "made.txt", FolderWrite::Create("made".into())).expect("create"),
            prepare(&folder, "gone.txt", FolderWrite::Delete).expect("delete"),
        ];
        assert_eq!(std::fs::read(root.join("edit.txt")).expect("read"), b"old");
        folder
            .commit(
                ChangeOrigin {
                    session_id: SessionId::from("s1"),
                    call: Some(CallOrigin {
                        turn_id: TurnId::from("t1"),
                        tool_call_id: ToolCallId::from("call-1"),
                    }),
                },
                changes,
            )
            .await
            .expect("commit");
        assert_eq!(std::fs::read(root.join("edit.txt")).expect("read"), b"new");
        assert!(root.join("made.txt").is_file() && !root.join("gone.txt").exists());
        let stored = workspace.changesets();
        assert_eq!(stored.len(), 1);
        let changeset = &stored[0].changeset;
        assert_eq!(changeset.ops.len(), 3);
        assert_eq!(changeset.session_id, Some(SessionId::from("s1")));
        assert_eq!(changeset.tool_call_id, Some(ToolCallId::from("call-1")));
    }

    #[tokio::test]
    async fn an_edit_made_after_the_check_is_never_overwritten() {
        let temp = tempfile::tempdir().expect("temp");
        let workspace = open(temp.path());
        let file = workspace.root().join("a.txt");
        std::fs::write(&file, "old").expect("write");
        std::fs::write(workspace.root().join("raw.bin"), b"a\0b").expect("write");
        let folder = Folder(Arc::clone(&workspace));
        assert!(prepare(&folder, "raw.bin", FolderWrite::Replace("text".into())).is_err());
        let change =
            prepare(&folder, "a.txt", FolderWrite::Replace("guest".into())).expect("prepare");
        std::fs::write(&file, "typed by the user").expect("write");
        let origin = ChangeOrigin {
            session_id: SessionId::from("s1"),
            call: None,
        };
        assert!(folder.commit(origin, vec![change]).await.is_err());
        assert_eq!(std::fs::read(&file).expect("read"), b"typed by the user");
        assert!(workspace.changesets().is_empty());
    }
}
