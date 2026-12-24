//! In-memory Freefall-style task list and notes for the planner loop.

use windagent_assistant_api::{AssistantTask, AssistantTaskStatus};
use windagent_types::SafeU64;

#[derive(Debug, Default)]
pub struct TaskStore {
    next_id: u64,
    tasks: Vec<AssistantTask>,
    notes: Vec<String>,
}

impl TaskStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a task. When `activate` is true (or nothing is active) it becomes
    /// the active task and a previous active task returns to `Queued`.
    pub fn add(&mut self, title: String, activate: bool) -> AssistantTask {
        self.next_id += 1;
        let id = self.next_id;
        let has_active = self
            .tasks
            .iter()
            .any(|task| task.status == AssistantTaskStatus::Active);
        let status = if activate || !has_active {
            for task in &mut self.tasks {
                if task.status == AssistantTaskStatus::Active {
                    task.status = AssistantTaskStatus::Queued;
                }
            }
            AssistantTaskStatus::Active
        } else {
            AssistantTaskStatus::Queued
        };
        let task = AssistantTask {
            id: SafeU64::saturating(id),
            title,
            status,
            outcome: None,
        };
        self.tasks.push(task.clone());
        task
    }

    pub fn activate(&mut self, id: u64) -> Option<AssistantTask> {
        if !self.tasks.iter().any(|task| task.id.get() == id) {
            return None;
        }
        for task in &mut self.tasks {
            if task.id.get() == id {
                task.status = AssistantTaskStatus::Active;
                task.outcome = None;
            } else if task.status == AssistantTaskStatus::Active {
                task.status = AssistantTaskStatus::Queued;
            }
        }
        self.tasks.iter().find(|task| task.id.get() == id).cloned()
    }

    pub fn finish(
        &mut self,
        id: u64,
        status: AssistantTaskStatus,
        outcome: Option<String>,
    ) -> Option<AssistantTask> {
        let task = self.tasks.iter_mut().find(|task| task.id.get() == id)?;
        task.status = status;
        task.outcome = outcome;
        Some(task.clone())
    }

    #[must_use]
    pub fn tasks(&self) -> Vec<AssistantTask> {
        self.tasks.clone()
    }

    pub fn add_note(&mut self, text: String) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.notes.push(trimmed.to_string());
        if self.notes.len() > 50 {
            let overflow = self.notes.len() - 50;
            self.notes.drain(0..overflow);
        }
    }

    #[must_use]
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Compact one-line task summary for the planner context.
    #[must_use]
    pub fn summary(&self) -> String {
        if self.tasks.is_empty() {
            return String::new();
        }
        self.tasks
            .iter()
            .map(|task| {
                let status = match task.status {
                    AssistantTaskStatus::Active => "active",
                    AssistantTaskStatus::Queued => "queued",
                    AssistantTaskStatus::Done => "done",
                    AssistantTaskStatus::Stopped => "stopped",
                };
                format!("#{} {} {}", task.id.get(), status, task.title)
            })
            .collect::<Vec<_>>()
            .join(" ; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_active_task_and_status_transitions() {
        let mut store = TaskStore::new();
        let first = store.add("Mở Notepad".to_string(), true);
        assert_eq!(first.status, AssistantTaskStatus::Active);
        let second = store.add("Gõ văn bản".to_string(), false);
        assert_eq!(second.status, AssistantTaskStatus::Queued);
        let activated = store.activate(second.id.get()).unwrap();
        assert_eq!(activated.status, AssistantTaskStatus::Active);
        let first_after = store
            .tasks()
            .into_iter()
            .find(|t| t.id == first.id)
            .unwrap();
        assert_eq!(first_after.status, AssistantTaskStatus::Queued);

        let done = store
            .finish(
                second.id.get(),
                AssistantTaskStatus::Done,
                Some("xong".to_string()),
            )
            .unwrap();
        assert_eq!(done.status, AssistantTaskStatus::Done);
        assert_eq!(done.outcome.as_deref(), Some("xong"));
        assert!(store.activate(999).is_none());
        assert!(store.summary().contains("#2 done Gõ văn bản"));
    }

    #[test]
    fn notes_are_appended_and_trimmed() {
        let mut store = TaskStore::new();
        store.add_note("  ô này là tìm kiếm ".to_string());
        store.add_note("".to_string());
        assert_eq!(store.notes(), &["ô này là tìm kiếm".to_string()]);
    }
}
