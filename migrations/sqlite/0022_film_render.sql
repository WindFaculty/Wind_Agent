-- desktop/11-film-unreal: durable render queue and take log for the Shooting surface.
--
-- WHY TABLES. `film_shooting_get` used to answer `engineStatus:"unavailable"` with an
-- empty queue and no takes because desktop/03 owned no render producer. Now that
-- `wind-unreal-plugin` is a real dispatch target, the queue and the take log are
-- durable domain state with their own lifecycle:
--
--   * `render_jobs` is the enqueue record. A job is written before the plugin is
--     dispatched (queued), moves to a terminal state (done/failed) after the
--     receipt, and survives a host restart -- a render that was refused or crashed
--     is still visible instead of vanishing.
--   * `render_takes` records one successful render per (film, shot, take). The
--     take carries the `stage_artifacts` row id whose `location` is the real frame
--     directory the plugin reported, so the artifact is the byte evidence and the
--     take is the reviewable record.
--
-- WHY NOT REUSE `stage_artifacts`. An artifact has no state machine and no failure
-- row: a render that never produced bytes still has to be visible as `failed`, and
-- the take number is an ordering fact about renders of one shot, not about files.
-- Deriving either by parsing artifact labels would be a second, weaker encoding of
-- the same truth.
--
-- `state` matches the frozen TS union exactly (queued | rendering | done | failed).
-- `rendering` is accepted by the CHECK because a future background worker will set
-- it; this branch dispatches synchronously and never does.
--
-- No FOREIGN KEY cascade into film_projects: deleting a project is not on the V1
-- surface and every delete in `FilmStudio` is explicit (the 0018 convention).

CREATE TABLE render_jobs(
  job_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  shot_id TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'queued'
    CHECK(state IN ('queued', 'rendering', 'done', 'failed')),
  progress_pct INTEGER NOT NULL DEFAULT 0 CHECK(progress_pct BETWEEN 0 AND 100),
  operation_id TEXT,
  error TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX render_jobs_film_idx ON render_jobs(film_id, created_at, job_id);

CREATE TABLE render_takes(
  take_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  shot_id TEXT NOT NULL,
  take_number INTEGER NOT NULL CHECK(take_number >= 1),
  ok INTEGER NOT NULL CHECK(ok IN (0, 1)),
  note TEXT,
  artifact_id TEXT,
  created_at TEXT NOT NULL,
  UNIQUE(film_id, shot_id, take_number)
);

CREATE INDEX render_takes_film_idx ON render_takes(film_id, created_at, take_id);
