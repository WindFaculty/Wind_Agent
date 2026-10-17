-- desktop/12-film-davinci: durable Edit-stage state (DaVinci Resolve).
--
-- THE EDIT STAGE WRITES JOBS, NOT RENDERS.
--
-- `film_edit_jobs` records one submission each: which lane carried it, whether
-- the lane completed, the exact timeline that was submitted and what the lane
-- produced. `output_location` is what the lane actually delivered — an EDL or
-- OTIO document handed to Resolve, or the name/path of an imported timeline.
-- V1 does not render a cut; a render job would be a later row.
--
-- `timeline_json` holds the frozen `TimelineTrack[]` shape from
-- `shared/types/film.ts`, read whole and never joined on — the same reasoning
-- as `film_documents` in 0018: the submission is replaced in full, and no query
-- crosses individual clips.
--
-- TRANSITIONS, SUBTITLES AND COLOR ARE READ FROM HERE.
--
-- `film_edit_get` serves all three from these tables instead of inventing a
-- second copy in the view. V1 has no producer for transitions/subtitles (a
-- colorist/subtitle step lands later), so the honest value is an empty list;
-- color defaults to `not_started` and is upserted when a producer appears.
--
-- No FOREIGN KEY cascade: a film is never deleted through the V1 surface, and
-- every write is explicit in `FilmStudio`, matching 0018.

CREATE TABLE film_edit_jobs(
  job_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  lane TEXT NOT NULL CHECK(lane IN ('scripting', 'inapp', 'handoff')),
  state TEXT NOT NULL CHECK(state IN ('done', 'failed')),
  timeline_json TEXT NOT NULL DEFAULT '[]',
  output_location TEXT,
  message TEXT,
  created_at TEXT NOT NULL
);

CREATE INDEX film_edit_jobs_film_idx ON film_edit_jobs(film_id, created_at DESC, job_id);

CREATE TABLE film_edit_transitions(
  transition_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  label TEXT NOT NULL,
  at_sec REAL NOT NULL CHECK(at_sec >= 0)
);

CREATE INDEX film_edit_transitions_film_idx ON film_edit_transitions(film_id, at_sec, transition_id);

CREATE TABLE film_edit_subtitles(
  track_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  language TEXT NOT NULL,
  lines INTEGER NOT NULL DEFAULT 0 CHECK(lines >= 0),
  done INTEGER NOT NULL DEFAULT 0 CHECK(done IN (0, 1))
);

CREATE INDEX film_edit_subtitles_film_idx ON film_edit_subtitles(film_id, track_id);

CREATE TABLE film_edit_color(
  film_id TEXT PRIMARY KEY REFERENCES film_projects(film_id),
  status TEXT NOT NULL DEFAULT 'not_started'
    CHECK(status IN ('not_started', 'in_progress', 'done')),
  updated_at TEXT NOT NULL
);
