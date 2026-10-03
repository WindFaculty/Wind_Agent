use super::{decode, encode, DelegationWriter};
use crate::persistence::agent::task::TaskRepository;
use crate::persistence::rows::{corrupt, state_parse, Result};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use wind_agent::tasks::{AttemptState, LeaseState};
use wind_agent::{
    validate, Assignment, AssignmentId, DagError, DagLimits, OutputContract, StoreError, TaskEdge,
    TaskGraphStore, TaskNode, TaskSpec, TaskState, VersionPin, WorkerRole,
};
use wind_kernel::{SessionId, TaskAttemptId, TaskId, Timestamp};
use wind_platform::database::{ReadConn, Storage, StorageError};

// ---------------------------------------------------------------------------
// TaskGraphStore
// ---------------------------------------------------------------------------

/// Everything the reference-returning port accessors need, loaded from the
/// durable rows on first use.
#[derive(Debug, Default)]
struct TaskGraphCache {
    specs: BTreeMap<TaskId, TaskSpec>,
    edges: Vec<TaskEdge>,
    assignments: BTreeMap<AssignmentId, Assignment>,
}

impl TaskGraphCache {
    fn load(conn: &ReadConn<'_>) -> Result<TaskGraphCache> {
        let mut cache = TaskGraphCache::default();
        {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT s.task_id, t.session_id, s.parent_task_id, s.goal, s.constraints,
                            s.criteria, s.inputs, s.resources, s.budget, s.deadline_ms,
                            s.revision, s.release_manifest, s.recovery_policy
                     FROM task_specs s
                     JOIN tasks t ON t.task_id = s.task_id
                     ORDER BY s.task_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map([], map_spec)
                .map_err(StorageError::from)?;
            for row in rows {
                let spec = row.map_err(StorageError::from)??;
                cache.specs.insert(spec.task_id.clone(), spec);
            }
        }
        {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT from_task_id, to_task_id, optional, output_name, output_kind,
                            output_required, input_name, input_kind, input_required
                     FROM task_edges ORDER BY edge_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map([], map_edge)
                .map_err(StorageError::from)?;
            for row in rows {
                cache.edges.push(row.map_err(StorageError::from)??);
            }
        }
        {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT assignment_id, task_id, attempt_id, role, scope, artifacts, grants,
                            deadline_ms, reservation, pins, generation
                     FROM task_assignments ORDER BY assignment_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map([], map_assignment)
                .map_err(StorageError::from)?;
            for row in rows {
                let assignment = row.map_err(StorageError::from)??;
                cache
                    .assignments
                    .insert(assignment.assignment_id.clone(), assignment);
            }
        }
        Ok(cache)
    }
}

/// SQLite implementation of [`TaskGraphStore`].
///
/// The port's `spec`/`assignment` accessors return references, which a database
/// cannot do, so the store keeps a write-through cache and reads back from the
/// durable rows on first use. Writes go to SQL in the caller's unit of work and
/// then update the cache, so a re-read always sees committed state.
pub struct SqliteTaskGraphStore {
    storage: Arc<Storage>,
    cache: OnceLock<TaskGraphCache>,
}

impl SqliteTaskGraphStore {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self {
            storage,
            cache: OnceLock::new(),
        }
    }

    /// Topological order, recomputed from the persisted edges on every call.
    ///
    /// NOT stored (migration 0011 §3e, "Do not 'optimise' this in"): a
    /// denormalised rank would have to be invalidated on every edge insert and
    /// would go stale silently on a partial write. `task_edges` is the only
    /// source of truth for shape, the way Temporal, DBOS, Conductor and Airflow
    /// all do it.
    pub fn topological_order(&self) -> std::result::Result<Vec<TaskId>, Vec<DagError>> {
        self.ensure_loaded();
        let Some(cache) = self.cache.get() else {
            return Ok(Vec::new());
        };
        let nodes: Vec<TaskNode> = cache
            .specs
            .values()
            .map(|spec| {
                let mut node = TaskNode::new(spec.task_id.clone());
                node.parent_id = spec.parent_id.clone();
                node
            })
            .collect();
        Ok(validate(&nodes, &cache.edges, DagLimits::default())?
            .order()
            .to_vec())
    }

    /// Every `(state, revision)` row in `tasks`, keyed by identity.
    ///
    /// Reads the whole table, not just this graph: `tasks` is lifecycle-shaped
    /// and the port is graph-shaped, so there is no graph-scoped accessor to
    /// offer. Filter by `tasks()` if that is what you want.
    pub fn all_task_states(&self) -> Result<BTreeMap<TaskId, (TaskState, u64)>> {
        self.storage.read(|conn| {
            let mut statement = conn
                .raw()
                .prepare("SELECT task_id, state, revision FROM tasks ORDER BY task_id")
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .map_err(StorageError::from)?;
            let mut out = BTreeMap::new();
            for row in rows {
                let (task_id, state, revision) = row.map_err(StorageError::from)?;
                out.insert(
                    TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                    (
                        state_parse(state, TaskState::parse, "tasks.state")?,
                        revision.max(0) as u64,
                    ),
                );
            }
            Ok(out)
        })
    }

    fn ensure_loaded(&self) {
        self.cache
            .get_or_init(|| match self.storage.read(TaskGraphCache::load) {
                Ok(cache) => cache,
                Err(error) => {
                    // The port has no error channel on a read accessor, so a failed
                    // load is logged in full and answered with an empty graph. It
                    // is the fail-closed direction (nothing is claimed to exist)
                    // and it is loud, not silent.
                    tracing::error!(
                        component = "wind-adapters",
                        event = "delegation.graph_load_failed",
                        error = %error,
                        "task graph read failed; reporting an empty graph"
                    );
                    TaskGraphCache::default()
                }
            });
    }

    /// Take the cache out so a write can replace it, then put it back. The
    /// `&self` accessors then see the new rows without a re-read, and if the
    /// replacement ever fails the next access rebuilds from the database.
    fn update_cache(&mut self, update: impl FnOnce(&mut TaskGraphCache)) {
        let mut cache = self.cache.take().unwrap_or_default();
        update(&mut cache);
        let _ = self.cache.set(cache);
    }
}

impl TaskGraphStore for SqliteTaskGraphStore {
    fn put_spec(&mut self, spec: &TaskSpec) -> std::result::Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let row = TaskRepository::pending_row(spec, now);
        self.storage
            .commit(move |tx| DelegationWriter.create_task(tx, &row))
            .map_err(|error| store_failure("put_spec", spec.task_id.clone(), error))?;
        self.update_cache(|cache| {
            cache.specs.insert(spec.task_id.clone(), spec.clone());
        });
        Ok(())
    }

    fn spec(&self, task: &TaskId) -> Option<&TaskSpec> {
        self.ensure_loaded();
        self.cache.get()?.specs.get(task)
    }

    fn put_edge(&mut self, edge: &TaskEdge) -> std::result::Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let edge_for_tx = edge.clone();
        self.storage
            .commit(move |tx| DelegationWriter.put_edge(tx, &edge_for_tx, now))
            .map_err(|error| store_failure("put_edge", edge.to.clone(), error))?;
        self.update_cache(|cache| {
            if !cache.edges.contains(edge) {
                cache.edges.push(edge.clone());
            }
        });
        Ok(())
    }

    fn edges(&self) -> Vec<TaskEdge> {
        self.ensure_loaded();
        self.cache
            .get()
            .map(|c| c.edges.clone())
            .unwrap_or_default()
    }

    fn put_assignment(&mut self, assignment: &Assignment) -> std::result::Result<(), StoreError> {
        // Step 5 then step 6, because `task_assignments.attempt_id` references
        // `task_attempts(attempt_id)` (0006:44). The attempt row is created here
        // rather than assumed — the port is graph-shaped and does not model
        // attempts, so this is the only place that guarantees the FK resolves.
        // The number is derived so a second assignment on the same task does not
        // collide with `UNIQUE(task_id, attempt_number)`, and `OR IGNORE` makes a
        // replay a no-op.
        //
        // This is the SHAPE half of a dispatch, not the lifecycle half: no lease
        // is taken, so `lease_expires_at_ms` stays NULL and the row never enters
        // `task_assignments_lease_idx` (0011:154). `DelegationWriter::dispatch`
        // is the other half, and using both for one assignment is the caller's
        // error — the second one loses the primary key.
        let now = Timestamp::now_utc();
        let for_tx = assignment.clone();
        let on_error = assignment.task_id.clone();
        self.storage
            .commit(move |tx| {
                tx.raw()
                    .execute(
                        "INSERT OR IGNORE INTO task_attempts(attempt_id, task_id, attempt_number,
                                                             state, created_at, updated_at)
                         VALUES (?1, ?2,
                                 (SELECT COALESCE(MAX(attempt_number), 0) + 1
                                    FROM task_attempts WHERE task_id = ?2),
                                 ?3, ?4, ?4)",
                        rusqlite::params![
                            for_tx.attempt_id.as_str(),
                            for_tx.task_id.as_str(),
                            AttemptState::Created.as_str(),
                            now.to_rfc3339_utc()
                        ],
                    )
                    .map_err(StorageError::from)?;
                tx.raw()
                    .execute(
                        "INSERT OR IGNORE INTO task_assignments(assignment_id, task_id, attempt_id,
                                                               role, scope, artifacts, grants,
                                                               deadline_ms, reservation, pins,
                                                               generation, state, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
                        rusqlite::params![
                            for_tx.assignment_id.as_str(),
                            for_tx.task_id.as_str(),
                            for_tx.attempt_id.as_str(),
                            for_tx.role.as_str(),
                            encode(&for_tx.scope)?,
                            encode(&for_tx.artifacts)?,
                            encode(&for_tx.grants)?,
                            for_tx.deadline_ms.and_then(|ms| i64::try_from(ms).ok()),
                            encode(&for_tx.reservation)?,
                            encode(&for_tx.pins)?,
                            for_tx.generation as i64,
                            LeaseState::Active.as_str(),
                            now.to_rfc3339_utc(),
                        ],
                    )
                    .map_err(StorageError::from)?;
                Ok(())
            })
            .map_err(|error| store_failure("put_assignment", on_error, error))?;
        self.update_cache(|cache| {
            cache
                .assignments
                .insert(assignment.assignment_id.clone(), assignment.clone());
        });
        Ok(())
    }

    fn assignment(&self, id: &AssignmentId) -> Option<&Assignment> {
        self.ensure_loaded();
        self.cache.get()?.assignments.get(id)
    }

    fn tasks(&self) -> Vec<TaskId> {
        self.ensure_loaded();
        self.cache
            .get()
            .map(|c| c.specs.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// Map a storage failure onto the port's error vocabulary.
///
/// The port has a variant for this ([`StoreError::Storage`]), so nothing is
/// lost in translation: the backend's own message travels in the error, and the
/// `task_id` and the operation that failed travel in the log, which is where
/// a message with structure in it belongs. A caller matching on
/// `StoreError::UnknownTask` to mean "the graph does not know this task" now
/// means it.
fn store_failure(operation: &str, task: TaskId, error: StorageError) -> StoreError {
    let reason = error.to_string();
    tracing::error!(
        component = "wind-adapters",
        event = "delegation.store_failure",
        operation,
        task_id = %task,
        error = %reason,
        "delegation store write failed"
    );
    StoreError::Storage(reason)
}

fn map_spec(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TaskSpec>> {
    let task_id: String = row.get(0)?;
    // `task_specs` has no session column: a task's session lives on the `tasks`
    // row it references, so the reader joins rather than inventing one.
    let session_id: String = row.get(1)?;
    let parent_task_id: Option<String> = row.get(2)?;
    let goal: String = row.get(3)?;
    let constraints: String = row.get(4)?;
    let criteria: String = row.get(5)?;
    let inputs: String = row.get(6)?;
    let resources: String = row.get(7)?;
    let budget: String = row.get(8)?;
    let deadline_ms: Option<i64> = row.get(9)?;
    let revision: i64 = row.get(10)?;
    let release_manifest: Option<String> = row.get(11)?;
    let recovery_policy: String = row.get(12)?;
    Ok((|| {
        Ok(TaskSpec {
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            parent_id: parent_task_id
                .map(|value| {
                    TaskId::new(value).map_err(|e| corrupt("parent_task_id", e.to_string()))
                })
                .transpose()?,
            goal,
            constraints: decode(&constraints, "task_specs.constraints")?,
            criteria: decode(&criteria, "task_specs.criteria")?,
            inputs: decode(&inputs, "task_specs.inputs")?,
            resources: decode(&resources, "task_specs.resources")?,
            budget: decode(&budget, "task_specs.budget")?,
            deadline_ms: deadline_ms.map(|value| value.max(0) as u64),
            revision: revision.max(0) as u64,
            release_manifest,
            recovery_policy: decode(&recovery_policy, "task_specs.recovery_policy")?,
        })
    })())
}

fn map_edge(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TaskEdge>> {
    let from: String = row.get(0)?;
    let to: String = row.get(1)?;
    let optional: i64 = row.get(2)?;
    let output = OutputContract {
        name: row.get(3)?,
        kind: row.get(4)?,
        required: row.get::<_, i64>(5)? == 1,
    };
    let input = OutputContract {
        name: row.get(6)?,
        kind: row.get(7)?,
        required: row.get::<_, i64>(8)? == 1,
    };
    Ok((|| {
        Ok(TaskEdge {
            from: TaskId::new(from).map_err(|e| corrupt("from_task_id", e.to_string()))?,
            to: TaskId::new(to).map_err(|e| corrupt("to_task_id", e.to_string()))?,
            optional: optional == 1,
            output,
            input,
        })
    })())
}

fn map_assignment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Assignment>> {
    let assignment_id: String = row.get(0)?;
    let task_id: String = row.get(1)?;
    let attempt_id: String = row.get(2)?;
    let role: String = row.get(3)?;
    let scope: String = row.get(4)?;
    let artifacts: String = row.get(5)?;
    let grants: String = row.get(6)?;
    let deadline_ms: Option<i64> = row.get(7)?;
    let reservation: String = row.get(8)?;
    let pins: String = row.get(9)?;
    let generation: i64 = row.get(10)?;
    Ok((|| {
        Ok(Assignment {
            assignment_id: AssignmentId::new(assignment_id),
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            attempt_id: TaskAttemptId::new(attempt_id)
                .map_err(|e| corrupt("attempt_id", e.to_string()))?,
            role: state_parse(role, WorkerRole::parse, "task_assignments.role")?,
            scope: decode(&scope, "task_assignments.scope")?,
            artifacts: decode(&artifacts, "task_assignments.artifacts")?,
            grants: decode(&grants, "task_assignments.grants")?,
            deadline_ms: deadline_ms.map(|value| value.max(0) as u64),
            reservation: decode(&reservation, "task_assignments.reservation")?,
            pins: decode::<Vec<VersionPin>>(&pins, "task_assignments.pins")?,
            generation: generation.max(0) as u64,
        })
    })())
}
