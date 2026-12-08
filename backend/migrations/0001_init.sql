-- SPDX-License-Identifier: MPL-2.0
-- License terms: https://www.mozilla.org/MPL/2.0/

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS sources (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('github_releases', 'rss', 'atom', 'manual', 'community', 'website', 'telegram')),
    config_json TEXT NOT NULL DEFAULT '{}',
    enabled INTEGER NOT NULL DEFAULT 1,
    last_checked_at TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE IF NOT EXISTS raw_items (
    id TEXT PRIMARY KEY,
    source_id TEXT NOT NULL REFERENCES sources(id),
    external_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    content_hash TEXT NOT NULL,
    duplicate_of TEXT REFERENCES raw_items(id),
    fetched_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(source_id, external_id)
);
CREATE INDEX IF NOT EXISTS idx_raw_items_hash ON raw_items(content_hash);
CREATE INDEX IF NOT EXISTS idx_raw_items_url ON raw_items(url);

CREATE TABLE IF NOT EXISTS games (
    id TEXT PRIMARY KEY,
    original_title TEXT,
    chinese_title TEXT,
    english_title TEXT,
    cover_url TEXT,
    developer TEXT,
    release_date TEXT,
    vndb_id TEXT UNIQUE,
    aliases_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX IF NOT EXISTS idx_games_titles ON games(original_title, chinese_title, english_title);
CREATE VIRTUAL TABLE IF NOT EXISTS games_fts USING fts5(original_title, chinese_title, english_title, developer, aliases_json, content='games', content_rowid='rowid');
CREATE TRIGGER IF NOT EXISTS games_ai AFTER INSERT ON games BEGIN
    INSERT INTO games_fts(rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES (new.rowid, new.original_title, new.chinese_title, new.english_title, new.developer, new.aliases_json);
END;
CREATE TRIGGER IF NOT EXISTS games_ad AFTER DELETE ON games BEGIN
    INSERT INTO games_fts(games_fts, rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES ('delete', old.rowid, old.original_title, old.chinese_title, old.english_title, old.developer, old.aliases_json);
END;
CREATE TRIGGER IF NOT EXISTS games_au AFTER UPDATE ON games BEGIN
    INSERT INTO games_fts(games_fts, rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES ('delete', old.rowid, old.original_title, old.chinese_title, old.english_title, old.developer, old.aliases_json);
    INSERT INTO games_fts(rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES (new.rowid, new.original_title, new.chinese_title, new.english_title, new.developer, new.aliases_json);
END;

CREATE TABLE IF NOT EXISTS patches (
    id TEXT PRIMARY KEY,
    game_id TEXT REFERENCES games(id),
    title TEXT NOT NULL,
    group_name TEXT,
    version TEXT,
    applies_to TEXT,
    patch_type TEXT,
    summary TEXT,
    install_instructions TEXT,
    source_url TEXT NOT NULL UNIQUE,
    cover_url TEXT,
    status TEXT NOT NULL DEFAULT 'approved' CHECK (status IN ('approved', 'published', 'archived')),
    published_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX IF NOT EXISTS idx_patches_game ON patches(game_id);
CREATE INDEX IF NOT EXISTS idx_patches_updated ON patches(updated_at DESC);

CREATE TABLE IF NOT EXISTS patch_versions (
    id TEXT PRIMARY KEY,
    patch_id TEXT NOT NULL REFERENCES patches(id) ON DELETE CASCADE,
    version TEXT,
    applies_to TEXT,
    source_url TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    raw_item_id TEXT REFERENCES raw_items(id),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(patch_id, content_hash)
);

CREATE TABLE IF NOT EXISTS patch_sources (
    patch_id TEXT NOT NULL REFERENCES patches(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL REFERENCES sources(id),
    raw_item_id TEXT REFERENCES raw_items(id),
    PRIMARY KEY (patch_id, source_id, raw_item_id)
);

CREATE TABLE IF NOT EXISTS review_queue (
    id TEXT PRIMARY KEY,
    raw_item_id TEXT NOT NULL UNIQUE REFERENCES raw_items(id),
    patch_id TEXT REFERENCES patches(id),
    extraction_json TEXT NOT NULL DEFAULT '{}',
    confidence REAL NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'approved', 'rejected')),
    error TEXT,
    reviewed_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX IF NOT EXISTS idx_review_state ON review_queue(state, created_at);

CREATE TABLE IF NOT EXISTS publish_records (
    id TEXT PRIMARY KEY,
    patch_id TEXT NOT NULL REFERENCES patches(id),
    chat_id TEXT NOT NULL,
    message_id INTEGER NOT NULL,
    published_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    response_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_publish_patch ON publish_records(patch_id, published_at DESC);

CREATE TABLE IF NOT EXISTS job_runs (
    id TEXT PRIMARY KEY,
    job_type TEXT NOT NULL,
    source_id TEXT REFERENCES sources(id),
    state TEXT NOT NULL CHECK (state IN ('running', 'succeeded', 'failed')),
    started_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    finished_at TEXT,
    detail TEXT
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
