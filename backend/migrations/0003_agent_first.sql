-- SPDX-License-Identifier: MPL-2.0
-- License terms: https://www.mozilla.org/MPL/2.0/
--
-- Agent-first 领域模型。
-- 本迁移是可破坏性的：旧表数据会迁移到新表后删除旧表。
-- 旧 URL 唯一约束被移除，URL 不再是补丁身份；身份由作品 + 补丁项目 + 版本 + 内容哈希共同确定。

PRAGMA foreign_keys = ON;

-- ---------------------------------------------------------------------------
-- 作品与发行版本
-- ---------------------------------------------------------------------------
CREATE TABLE works (
    id TEXT PRIMARY KEY,
    vndb_id TEXT UNIQUE,
    original_title TEXT,
    chinese_title TEXT,
    english_title TEXT,
    developer TEXT,
    release_date TEXT,
    cover_url TEXT,
    aliases_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX idx_works_titles ON works(original_title, chinese_title, english_title);

INSERT INTO works(id, vndb_id, original_title, chinese_title, english_title, developer, release_date, cover_url, aliases_json, created_at, updated_at)
SELECT id, vndb_id, original_title, chinese_title, english_title, developer, release_date, cover_url, aliases_json, created_at, updated_at
FROM games;

CREATE VIRTUAL TABLE works_fts USING fts5(
    original_title, chinese_title, english_title, developer, aliases_json,
    content='works', content_rowid='rowid'
);
CREATE TRIGGER works_ai AFTER INSERT ON works BEGIN
    INSERT INTO works_fts(rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES (new.rowid, new.original_title, new.chinese_title, new.english_title, new.developer, new.aliases_json);
END;
CREATE TRIGGER works_ad AFTER DELETE ON works BEGIN
    INSERT INTO works_fts(works_fts, rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES ('delete', old.rowid, old.original_title, old.chinese_title, old.english_title, old.developer, old.aliases_json);
END;
CREATE TRIGGER works_au AFTER UPDATE ON works BEGIN
    INSERT INTO works_fts(works_fts, rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES ('delete', old.rowid, old.original_title, old.chinese_title, old.english_title, old.developer, old.aliases_json);
    INSERT INTO works_fts(rowid, original_title, chinese_title, english_title, developer, aliases_json)
    VALUES (new.rowid, new.original_title, new.chinese_title, new.english_title, new.developer, new.aliases_json);
END;
INSERT INTO works_fts(works_fts) VALUES ('rebuild');

CREATE TABLE releases (
    id TEXT PRIMARY KEY,
    work_id TEXT NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    vndb_release_id TEXT,
    title TEXT,
    released TEXT,
    platforms_json TEXT NOT NULL DEFAULT '[]',
    languages_json TEXT NOT NULL DEFAULT '[]',
    edition_kind TEXT NOT NULL DEFAULT 'standard'
        CHECK (edition_kind IN ('standard', 'trial', 'demo', 'other')),
    source_url TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(work_id, vndb_release_id)
);
CREATE INDEX idx_releases_work ON releases(work_id);

-- ---------------------------------------------------------------------------
-- 原始证据与修订历史
-- ---------------------------------------------------------------------------
CREATE TABLE evidence (
    id TEXT PRIMARY KEY,
    source_id TEXT NOT NULL REFERENCES sources(id),
    external_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    content_hash TEXT NOT NULL,
    duplicate_of TEXT,
    revision INTEGER NOT NULL DEFAULT 1,
    fetched_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(source_id, external_id)
);
CREATE INDEX idx_evidence_hash ON evidence(content_hash);
CREATE INDEX idx_evidence_url ON evidence(url);

INSERT INTO evidence(id, source_id, external_id, url, title, content, content_hash, duplicate_of, revision, fetched_at)
SELECT id, source_id, external_id, url, title, content, content_hash, duplicate_of, 1, fetched_at
FROM raw_items;

CREATE TABLE evidence_revisions (
    id TEXT PRIMARY KEY,
    evidence_id TEXT NOT NULL REFERENCES evidence(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(evidence_id, revision)
);

INSERT INTO evidence_revisions(id, evidence_id, revision, title, content, content_hash, created_at)
SELECT lower(hex(randomblob(16))), id, 1, title, content, content_hash, fetched_at
FROM evidence;

-- ---------------------------------------------------------------------------
-- 补丁项目与版本
-- ---------------------------------------------------------------------------
CREATE TABLE patch_projects (
    id TEXT PRIMARY KEY,
    work_id TEXT REFERENCES works(id) ON DELETE SET NULL,
    canonical_name TEXT NOT NULL,
    group_name TEXT,
    patch_type TEXT,
    status TEXT NOT NULL DEFAULT 'draft'
        CHECK (status IN ('draft', 'pending_review', 'approved', 'archived', 'rejected')),
    summary TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX idx_projects_work ON patch_projects(work_id);
CREATE INDEX idx_projects_status ON patch_projects(status, updated_at DESC);

INSERT INTO patch_projects(id, work_id, canonical_name, group_name, patch_type, status, summary, created_at, updated_at)
SELECT id, game_id, title, group_name, patch_type,
       CASE status WHEN 'published' THEN 'approved' WHEN 'archived' THEN 'archived' ELSE 'approved' END,
       summary, created_at, updated_at
FROM patches;

CREATE TABLE patch_versions_v2 (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES patch_projects(id) ON DELETE CASCADE,
    version TEXT,
    applies_to TEXT,
    release_id TEXT REFERENCES releases(id) ON DELETE SET NULL,
    source_url TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    evidence_id TEXT REFERENCES evidence(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(project_id, content_hash)
);
CREATE INDEX idx_versions_project ON patch_versions_v2(project_id, created_at DESC);

INSERT INTO patch_versions_v2(id, project_id, version, applies_to, source_url, content_hash, evidence_id, created_at)
SELECT id, patch_id, version, applies_to, source_url, content_hash, raw_item_id, created_at
FROM patch_versions;

CREATE TABLE archives (
    id TEXT PRIMARY KEY,
    patch_version_id TEXT NOT NULL REFERENCES patch_versions_v2(id) ON DELETE CASCADE,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    file_name TEXT NOT NULL,
    storage_path TEXT NOT NULL,
    manifest_json TEXT NOT NULL DEFAULT '{}',
    state TEXT NOT NULL DEFAULT 'pending_review'
        CHECK (state IN ('pending_review', 'approved', 'archived', 'rejected')),
    reviewed_by TEXT,
    reviewed_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(patch_version_id, sha256)
);
CREATE INDEX idx_archives_sha ON archives(sha256);
CREATE INDEX idx_archives_state ON archives(state, created_at DESC);

CREATE TABLE archive_files (
    id TEXT PRIMARY KEY,
    archive_id TEXT NOT NULL REFERENCES archives(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    sha256 TEXT,
    kind TEXT NOT NULL DEFAULT 'file'
);
CREATE INDEX idx_archive_files_archive ON archive_files(archive_id);

-- ---------------------------------------------------------------------------
-- Agent 任务引擎
-- ---------------------------------------------------------------------------
CREATE TABLE agent_tasks (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    goal TEXT NOT NULL,
    trigger TEXT NOT NULL DEFAULT 'manual'
        CHECK (trigger IN ('manual', 'schedule', 'event', 'submission', 'resume')),
    state TEXT NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'running', 'waiting_review', 'paused', 'succeeded', 'failed', 'cancelled', 'rejected')),
    runtime TEXT NOT NULL DEFAULT 'native',
    model TEXT,
    input_json TEXT NOT NULL DEFAULT '{}',
    context_json TEXT NOT NULL DEFAULT '{}',
    budget_json TEXT NOT NULL DEFAULT '{}',
    usage_json TEXT NOT NULL DEFAULT '{}',
    result_json TEXT,
    error TEXT,
    instructions TEXT NOT NULL DEFAULT '',
    step INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    started_at TEXT,
    finished_at TEXT
);
CREATE INDEX idx_tasks_state ON agent_tasks(state, created_at);
CREATE INDEX idx_tasks_created ON agent_tasks(created_at DESC);

CREATE TABLE agent_events (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES agent_tasks(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(task_id, seq)
);
CREATE INDEX idx_events_task ON agent_events(task_id, seq);

CREATE TABLE agent_tool_calls (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES agent_tasks(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    tool_name TEXT NOT NULL,
    arguments_json TEXT NOT NULL DEFAULT '{}',
    result_json TEXT,
    status TEXT NOT NULL CHECK (status IN ('ok', 'error')),
    error_code TEXT,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    idempotency_key TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(task_id, seq)
);
CREATE INDEX idx_tool_calls_task ON agent_tool_calls(task_id, seq);
CREATE INDEX idx_tool_calls_name ON agent_tool_calls(tool_name);

CREATE TABLE tool_idempotency (
    key TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    result_json TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE agent_reviews (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES agent_tasks(id) ON DELETE CASCADE,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'approved', 'rejected')),
    plan_json TEXT NOT NULL DEFAULT '{}',
    corrections_json TEXT NOT NULL DEFAULT '{}',
    instructions TEXT,
    reviewer TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    decided_at TEXT,
    UNIQUE(task_id)
);
CREATE INDEX idx_reviews_state ON agent_reviews(state, created_at);

-- ---------------------------------------------------------------------------
-- Telegram 发布（预览与提交边界）
-- ---------------------------------------------------------------------------
CREATE TABLE telegram_publications (
    id TEXT PRIMARY KEY,
    patch_version_id TEXT NOT NULL REFERENCES patch_versions_v2(id),
    archive_id TEXT REFERENCES archives(id),
    chat_id TEXT NOT NULL,
    message_id INTEGER,
    preview_text TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'preview'
        CHECK (state IN ('preview', 'sending', 'published', 'failed')),
    response_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    published_at TEXT
);
CREATE INDEX idx_publications_version ON telegram_publications(patch_version_id, created_at DESC);

-- 历史 Telegram 导出记录尽量迁移为发布记录；找不到版本的记录跳过。
INSERT INTO telegram_publications(id, patch_version_id, archive_id, chat_id, message_id, preview_text, state, response_json, created_at, published_at)
SELECT lower(hex(randomblob(16))),
       v.id,
       NULL,
       p.chat_id,
       p.message_id,
       COALESCE(pt.title, '历史 Telegram 发布'),
       CASE WHEN p.is_imported = 1 THEN 'published' ELSE 'published' END,
       p.response_json,
       p.published_at,
       p.published_at
FROM publish_records p
JOIN patch_versions v ON v.patch_id = p.patch_id
JOIN patches pt ON pt.id = p.patch_id
GROUP BY p.id;

-- ---------------------------------------------------------------------------
-- 删除被替代的旧架构
-- ---------------------------------------------------------------------------
DROP TRIGGER IF EXISTS games_ai;
DROP TRIGGER IF EXISTS games_ad;
DROP TRIGGER IF EXISTS games_au;
DROP TABLE IF EXISTS games_fts;
DROP TABLE IF EXISTS review_queue;
DROP TABLE IF EXISTS patch_sources;
DROP TABLE IF EXISTS patch_versions;
DROP TABLE IF EXISTS publish_records;
DROP TABLE IF EXISTS patches;
DROP TABLE IF EXISTS raw_items;
DROP TABLE IF EXISTS games;
DROP TABLE IF EXISTS job_runs;

ALTER TABLE patch_versions_v2 RENAME TO patch_versions;
CREATE INDEX idx_versions_source ON patch_versions(source_url);
CREATE INDEX idx_versions_hash ON patch_versions(content_hash);