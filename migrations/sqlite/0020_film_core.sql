-- desktop/03-film-core: persistent Film Studio domain (`wind_agent_v1.md` mục 12/29).
--
-- THE PIPELINE IS A LIST OF STAGES, NOT AN ENUM.
--
-- `production_stages` is an ordered, mutable list: the Director may add, remove,
-- reorder, assign, retry, request a revision and advance a stage, and every
-- mutation is a row write in this table. `key` is free text on purpose -- the 14
-- default keys (idea, story, script, ...) are seed data, not a CHECK constraint,
-- because a custom stage must be representable without a migration.
--
-- The default pipeline is seeded by `FilmStudio::create_project` in one
-- transaction with the project row; a project with zero stages is a database
-- fault, not a state the product can produce.
--
-- REVIEW STATE LIVES ON THE STAGE.
--
-- review_status / reviewer / review_note / review_at are columns of the stage,
-- not a separate table: a review is a property of exactly one stage, and
-- `film_review_get` derives its items/reviewers from these columns instead of
-- inventing a second copy of the truth.
--
-- WHAT IS *NOT* HERE.
--
-- No asset bytes, no render output, no timeline: `stage_artifacts` carries a
-- logical URI (`film://<film_id>/<stage_key>/v<version>`) plus metadata. The
-- byte producers are desktop/11-film-unreal and desktop/12-film-davinci; core
-- only records that a stage declared an output, and says so in `location`.
--
-- No foreign keys into `assets` or `asset_refs`: the global asset library is
-- migration 0017, owned by desktop/02-assets and not part of this branch's base.
-- Scene/shot/character reference asset ids as JSON text; a later wave can write
-- real `asset_refs` pins once both migrations are in the same build.
--
-- JSON TEXT COLUMNS. dependencies_json (stage keys), asset_ids_json,
-- character_ids_json and scenes_json are ordered id sets read whole, never
-- joined on. Giving each a child table would put a schema version on data no
-- query divides on. A malformed column is reported as corruption by the
-- repository, never silently decoded as an empty list.
--
-- STORY AND SCRIPT ARE DOCUMENTS. `film_documents` stores the frozen
-- `StoryDoc`/`ScriptDoc` JSON shapes keyed by (film_id, doc_kind): the UI edits
-- them as whole documents (get -> edit -> save), no query crosses individual
-- beats or lines, and splitting them into four more tables would version data
-- that is only ever replaced in full.
--
-- No FOREIGN KEY cascade: removing a stage is explicit in `FilmStudio`, which
-- also deletes that stage's artifact rows in the same transaction. A silent
-- cascade would hide the only removal path the product has.

CREATE TABLE film_projects(
  film_id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  episode TEXT,
  description TEXT NOT NULL DEFAULT '',
  duration_target_sec INTEGER NOT NULL DEFAULT 900 CHECK(duration_target_sec >= 0),
  director_agent TEXT,
  render_status TEXT NOT NULL DEFAULT 'idle'
    CHECK(render_status IN ('idle', 'rendering', 'done', 'failed')),
  edit_status TEXT NOT NULL DEFAULT 'idle'
    CHECK(edit_status IN ('idle', 'editing', 'done', 'failed')),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX film_projects_updated_idx ON film_projects(updated_at DESC, film_id);

CREATE TABLE production_stages(
  stage_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  position INTEGER NOT NULL CHECK(position >= 1),
  key TEXT NOT NULL,
  label TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'PENDING'
    CHECK(state IN ('PENDING', 'READY', 'RUNNING', 'REVIEW', 'DONE', 'FAILED', 'SKIPPED')),
  agent_id TEXT,
  agent_name TEXT,
  dependencies_json TEXT NOT NULL DEFAULT '[]',
  retry_count INTEGER NOT NULL DEFAULT 0 CHECK(retry_count >= 0),
  review_status TEXT NOT NULL DEFAULT 'none'
    CHECK(review_status IN ('none', 'requested', 'approved', 'revision_requested')),
  reviewer TEXT,
  review_note TEXT,
  review_at TEXT,
  updated_at TEXT NOT NULL
);

CREATE INDEX production_stages_film_idx ON production_stages(film_id, position, stage_id);

CREATE TABLE stage_artifacts(
  artifact_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  stage_id TEXT NOT NULL REFERENCES production_stages(stage_id),
  kind TEXT NOT NULL CHECK(kind IN (
    'story', 'script', 'storyboard', 'asset', 'render', 'audio', 'timeline', 'doc', 'other'
  )),
  label TEXT NOT NULL,
  location TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1 CHECK(version >= 1),
  size_bytes INTEGER CHECK(size_bytes IS NULL OR size_bytes >= 0),
  created_at TEXT NOT NULL
);

CREATE INDEX stage_artifacts_stage_idx ON stage_artifacts(film_id, stage_id, created_at);
CREATE INDEX stage_artifacts_film_idx ON stage_artifacts(film_id, created_at, artifact_id);

CREATE TABLE scenes(
  scene_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  position INTEGER NOT NULL CHECK(position >= 1),
  slug TEXT NOT NULL,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  location TEXT NOT NULL DEFAULT '',
  time_of_day TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'planned'
    CHECK(status IN ('planned', 'ready', 'shooting', 'done')),
  asset_ids_json TEXT NOT NULL DEFAULT '[]',
  thumbnail_url TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX scenes_film_idx ON scenes(film_id, position, scene_id);

CREATE TABLE shots(
  shot_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  scene_id TEXT NOT NULL REFERENCES scenes(scene_id),
  position INTEGER NOT NULL CHECK(position >= 1),
  label TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  camera_move TEXT NOT NULL DEFAULT 'static'
    CHECK(camera_move IN ('static', 'pan', 'tilt', 'dolly', 'crane', 'handheld', 'orbit')),
  lens_mm INTEGER NOT NULL DEFAULT 35 CHECK(lens_mm > 0),
  frame_rate INTEGER NOT NULL DEFAULT 24 CHECK(frame_rate > 0),
  resolution TEXT NOT NULL DEFAULT '4096x2160',
  angle TEXT NOT NULL DEFAULT '',
  duration_sec REAL NOT NULL DEFAULT 0 CHECK(duration_sec >= 0),
  take_count INTEGER NOT NULL DEFAULT 0 CHECK(take_count >= 0),
  selected_take INTEGER CHECK(selected_take IS NULL OR selected_take >= 1),
  status TEXT NOT NULL DEFAULT 'planned'
    CHECK(status IN ('planned', 'ready', 'rendering', 'rendered', 'failed')),
  render_url TEXT,
  preview_url TEXT,
  character_ids_json TEXT NOT NULL DEFAULT '[]',
  environment_asset_id TEXT,
  lighting_preset TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX shots_scene_idx ON shots(film_id, scene_id, position, shot_id);

CREATE TABLE characters(
  character_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  name TEXT NOT NULL,
  role TEXT NOT NULL CHECK(role IN ('lead', 'supporting', 'extra')),
  description TEXT NOT NULL DEFAULT '',
  asset_id TEXT,
  thumbnail_url TEXT,
  voice TEXT,
  scenes_json TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX characters_film_idx ON characters(film_id, name, character_id);

CREATE TABLE storyboard_panels(
  panel_id TEXT PRIMARY KEY,
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  scene_id TEXT NOT NULL REFERENCES scenes(scene_id),
  shot_id TEXT REFERENCES shots(shot_id),
  position INTEGER NOT NULL CHECK(position >= 1),
  caption TEXT NOT NULL DEFAULT '',
  camera TEXT NOT NULL DEFAULT '',
  notes TEXT NOT NULL DEFAULT '',
  image_url TEXT,
  state TEXT NOT NULL DEFAULT 'draft' CHECK(state IN ('draft', 'approved')),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX storyboard_panels_film_idx ON storyboard_panels(film_id, position, panel_id);

CREATE TABLE film_documents(
  film_id TEXT NOT NULL REFERENCES film_projects(film_id),
  doc_kind TEXT NOT NULL CHECK(doc_kind IN ('story', 'script')),
  doc_json TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY(film_id, doc_kind)
);
