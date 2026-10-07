-- desktop/02-assets: Global Asset Library metadata (`wind_agent_v1.md` mục 11/28).
--
-- The library is global, not project-scoped: a Film/Project holds an AssetRef
-- plus a version pin, never a copy of the bytes. This migration adds the three
-- tables that make that representable:
--
--   assets          one row per asset, pointing at its current version
--   asset_versions  one immutable row per imported version
--   asset_refs      one row per consumer pin (film/project -> version)
--
-- WHAT IS *NOT* HERE.
--
-- No bytes, no BLOB, no base64: `wind_agent_v1.md` mục 28 says asset binary
-- does not live in SQLite. The row carries `storage_key` -- a path relative to
-- the asset storage root -- plus `content_hash`, `size` and `mime_type`. The
-- bytes live in the filesystem store (`<runtime_root>/assets/...`), so a
-- multi-gigabyte video plate never bloats the database or its WAL.
--
-- VERSIONS ARE IMMUTABLE AND PINS ARE EXPLICIT.
--
-- `assets.current_version` is a convenience pointer for the list view. The
-- authority for "what Episode A renders" is `asset_refs.version`, written with
-- `pinned = 1` when a consumer wants the asset frozen at that revision. An
-- asset update therefore never mutates an old film: the consumer's row names
-- the version it was cut against. `pinned = 0` records a floating use ("follow
-- the latest") so the UI can show the difference instead of inventing it.
--
-- `asset_refs.consumer_kind` is constrained to the two consumers the plan
-- names. Film/Project tables do not exist yet (they arrive in their own
-- branches), so this table is the contract they write into; foreign keys to
-- them are deliberately absent until those tables exist.
--
-- `tags_json`, `dimensions_json` and `metadata_json` are JSON text: tags are an
-- ordered set the backend only filters whole, dimensions are one optional pair,
-- and metadata is an open key/value bag the format probe owns. Giving each its
-- own column table would put a schema version on data no query divides on.
--
-- `asset_type` is a closed set because the nine categories are the product's
-- vocabulary (mục 11), not free text; a tenth category is a deliberate change
-- and would arrive with the UI that can render it.
--
-- No FOREIGN KEY cascade: deletes are explicit in `AssetLibrary::delete`, which
-- must first decide the file policy (keep the bytes when a pin still names the
-- asset), so a silent cascade is exactly the behaviour that must not happen.

CREATE TABLE assets(
  asset_id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  asset_type TEXT NOT NULL CHECK(asset_type IN (
    'character', 'prop', 'environment', 'model3d', 'material',
    'texture', 'image', 'video', 'audio'
  )),
  tags_json TEXT NOT NULL DEFAULT '[]',
  current_version INTEGER NOT NULL CHECK(current_version >= 1),
  size INTEGER NOT NULL CHECK(size >= 0),
  content_hash TEXT NOT NULL,
  mime_type TEXT,
  storage_key TEXT NOT NULL UNIQUE,
  origin_path TEXT,
  dimensions_json TEXT,
  duration_sec REAL,
  metadata_json TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX assets_type_idx ON assets(asset_type, asset_id);
CREATE INDEX assets_updated_idx ON assets(updated_at DESC, asset_id);

CREATE TABLE asset_versions(
  asset_id TEXT NOT NULL REFERENCES assets(asset_id),
  version INTEGER NOT NULL CHECK(version >= 1),
  content_hash TEXT NOT NULL,
  size INTEGER NOT NULL CHECK(size >= 0),
  mime_type TEXT,
  storage_key TEXT NOT NULL,
  note TEXT,
  created_at TEXT NOT NULL,
  PRIMARY KEY(asset_id, version)
);

CREATE TABLE asset_refs(
  asset_id TEXT NOT NULL REFERENCES assets(asset_id),
  consumer_kind TEXT NOT NULL CHECK(consumer_kind IN ('film', 'project')),
  consumer_id TEXT NOT NULL,
  version INTEGER NOT NULL CHECK(version >= 1),
  pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0, 1)),
  created_at TEXT NOT NULL,
  PRIMARY KEY(asset_id, consumer_kind, consumer_id)
);

CREATE INDEX asset_refs_consumer_idx ON asset_refs(consumer_kind, consumer_id, asset_id);
