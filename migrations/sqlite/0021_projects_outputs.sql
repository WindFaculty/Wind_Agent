-- desktop/04-projects: final-output catalog (`wind_agent_v1.md` mục 13).
--
-- Projects manages FINAL outputs only, never intermediate renders. One row is
-- one delivered version of one output (an episode, a teaser, a flythrough):
-- several rows may share a title and an episode with different `version`
-- values, and the catalog keeps all of them.
--
-- WHAT IS *NOT* HERE.
--
-- No BLOB, no bytes: the row names the files on disk (`poster_path`,
-- `video_path`, `output_location`) plus the technical facts the catalog
-- displays (duration, resolution, fps, container, size). A multi-gigabyte
-- master never lands in SQLite or its WAL.
--
-- NO FOREIGN KEYS TO FILMS.
--
-- `film_id` is a plain nullable TEXT column, not `REFERENCES films(...)`
-- because the films table does not exist yet (desktop/03-film-core); adding a
-- foreign key to a table that no migration creates would fail every open. When
-- the film branch lands, the reference is enforced there, not guessed here.
--
-- STATUS IS A CLOSED SET.
--
-- READY | EXPORTING | FAILED is the product vocabulary for a finished render
-- (mục 13); a fourth state is a deliberate change and would arrive with the UI
-- that can render it. Stored uppercase, serialized lowercase to match the
-- frozen renderer contract (`shared/types/projects.ts`).
--
-- TIMESTAMPS ARE TEXT (RFC 3339), matching the asset library rows and
-- `wind_kernel::Timestamp`. The catalog is small and sorted in memory, so
-- there is no hot sweep that needs epoch milliseconds.
--
-- `metadata_json` is the open render-metadata bag (codec, audio layout,
-- failure reason, ...) the pipeline owns; giving each key its own column would
-- put a schema version on data no query divides on.

CREATE TABLE projects_outputs(
  output_id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  episode TEXT,
  film_id TEXT,
  poster_path TEXT,
  video_path TEXT,
  duration_sec REAL NOT NULL CHECK(duration_sec >= 0),
  width INTEGER NOT NULL CHECK(width > 0),
  height INTEGER NOT NULL CHECK(height > 0),
  fps REAL NOT NULL CHECK(fps > 0),
  container TEXT NOT NULL CHECK(container IN ('mp4', 'mov', 'mkv')),
  status TEXT NOT NULL CHECK(status IN ('READY', 'EXPORTING', 'FAILED')),
  version INTEGER NOT NULL CHECK(version >= 1),
  size_bytes INTEGER CHECK(size_bytes IS NULL OR size_bytes >= 0),
  rendered_at TEXT NOT NULL,
  created_at TEXT NOT NULL,
  output_location TEXT NOT NULL,
  metadata_json TEXT NOT NULL DEFAULT '{}'
);

-- The catalog's default order: newest render first.
CREATE INDEX projects_outputs_rendered_idx
  ON projects_outputs(rendered_at DESC, output_id);
-- The status filter, rendered newest first (the list command's only filter).
CREATE INDEX projects_outputs_status_idx
  ON projects_outputs(status, rendered_at DESC, output_id);
-- Largest-first sort. SQLite orders NULL last under DESC, which is the honest
-- position for "size not reported yet" (an EXPORTING row).
CREATE INDEX projects_outputs_size_idx
  ON projects_outputs(size_bytes DESC, output_id);
-- Film source grouping (detail link and the future film branch).
CREATE INDEX projects_outputs_film_idx
  ON projects_outputs(film_id, rendered_at DESC, output_id);
