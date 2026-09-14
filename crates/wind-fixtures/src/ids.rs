//! Deterministic ID source for tests. IDs are consumed sequentially so a test
//! run is reproducible (no randomness, no wall-clock dependency).

use std::sync::atomic::{AtomicU64, Ordering};
use wind_kernel::identity::{IdKind, IdSource};
use wind_kernel::{
    AgentId, AgentRunId, ArtifactId, CommandId, CorrelationId, EventId, OperationId, PrincipalId,
    RepositoryId, SessionId, SnapshotId, TaskAttemptId, TaskId, ToolCallId, TurnId, WorkspaceId,
};

#[derive(Debug, Default)]
pub struct DeterministicIds {
    counter: AtomicU64,
}

impl DeterministicIds {
    pub fn new() -> Self {
        Self {
            counter: AtomicU64::new(1),
        }
    }

    fn next(&self, prefix: &str) -> String {
        let value = self.counter.fetch_add(1, Ordering::SeqCst);
        format!("{prefix}{value:026}")
    }

    pub fn principal(&self) -> PrincipalId {
        PrincipalId::new(self.next(PrincipalId::PREFIX)).expect("generated principal id")
    }

    pub fn workspace(&self) -> WorkspaceId {
        WorkspaceId::new(self.next(WorkspaceId::PREFIX)).expect("generated workspace id")
    }

    pub fn repository(&self) -> RepositoryId {
        RepositoryId::new(self.next(RepositoryId::PREFIX)).expect("generated repository id")
    }

    pub fn session(&self) -> SessionId {
        SessionId::new(self.next(SessionId::PREFIX)).expect("generated session id")
    }

    pub fn turn(&self) -> TurnId {
        TurnId::new(self.next(TurnId::PREFIX)).expect("generated turn id")
    }

    pub fn task(&self) -> TaskId {
        TaskId::new(self.next(TaskId::PREFIX)).expect("generated task id")
    }

    pub fn task_attempt(&self) -> TaskAttemptId {
        TaskAttemptId::new(self.next(TaskAttemptId::PREFIX)).expect("generated attempt id")
    }

    pub fn agent(&self) -> AgentId {
        AgentId::new(self.next(AgentId::PREFIX)).expect("generated agent id")
    }

    pub fn agent_run(&self) -> AgentRunId {
        AgentRunId::new(self.next(AgentRunId::PREFIX)).expect("generated agent run id")
    }

    pub fn command(&self) -> CommandId {
        CommandId::new(self.next(CommandId::PREFIX)).expect("generated command id")
    }

    pub fn event(&self) -> EventId {
        EventId::new(self.next(EventId::PREFIX)).expect("generated event id")
    }

    pub fn artifact(&self) -> ArtifactId {
        ArtifactId::new(self.next(ArtifactId::PREFIX)).expect("generated artifact id")
    }

    pub fn snapshot(&self) -> SnapshotId {
        SnapshotId::new(self.next(SnapshotId::PREFIX)).expect("generated snapshot id")
    }

    pub fn operation(&self) -> OperationId {
        OperationId::new(self.next(OperationId::PREFIX)).expect("generated operation id")
    }

    pub fn tool_call(&self) -> ToolCallId {
        ToolCallId::new(self.next(ToolCallId::PREFIX)).expect("generated tool call id")
    }

    pub fn correlation(&self) -> CorrelationId {
        CorrelationId::new(self.next(CorrelationId::PREFIX)).expect("generated correlation id")
    }
}

impl IdSource for DeterministicIds {
    fn next_id(&self, kind: IdKind) -> String {
        self.next(kind.prefix())
    }
}
