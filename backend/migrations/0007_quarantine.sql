-- SPDX-License-Identifier: MPL-2.0
-- A job reserves space before writing. Its output is published in one transaction.
CREATE TABLE artifact_jobs (
 id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES agent_tasks(id), run_id TEXT,
 operation TEXT NOT NULL, request TEXT NOT NULL CHECK(json_valid(request)),
 state TEXT NOT NULL, progress INTEGER NOT NULL DEFAULT 0, reserved INTEGER NOT NULL DEFAULT 0,
 expected INTEGER, error TEXT, result TEXT, created_at INTEGER NOT NULL DEFAULT(unixepoch()),
 updated_at INTEGER NOT NULL DEFAULT(unixepoch())
);
CREATE INDEX artifact_job_state ON artifact_jobs(state,task_id);
CREATE TABLE artifacts (
 id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES agent_tasks(id), job_id TEXT NOT NULL REFERENCES artifact_jobs(id),
 parent_id TEXT REFERENCES artifacts(id), depth INTEGER NOT NULL DEFAULT 0,
 original_name TEXT NOT NULL, storage_path TEXT UNIQUE, source TEXT NOT NULL,
 size_bytes INTEGER NOT NULL, sha256 TEXT, kind TEXT NOT NULL, metadata TEXT NOT NULL CHECK(json_valid(metadata)),
 analysis_id TEXT REFERENCES artifact_jobs(id), required INTEGER NOT NULL, received_at INTEGER NOT NULL DEFAULT(unixepoch()),
 permission TEXT NOT NULL DEFAULT 'none' CHECK(permission IN ('none','hash','public')),
 requested INTEGER NOT NULL DEFAULT 0, review TEXT, CHECK((kind='directory')=(storage_path IS NULL))
);
CREATE INDEX artifact_task ON artifacts(task_id,parent_id);
CREATE INDEX artifact_sha ON artifacts(sha256);
CREATE INDEX artifact_analysis ON artifacts(analysis_id);
CREATE INDEX artifact_job ON artifacts(job_id);
CREATE TRIGGER immutable_artifact BEFORE UPDATE OF task_id,job_id,parent_id,depth,original_name,storage_path,source,size_bytes,sha256,kind,metadata,required ON artifacts BEGIN SELECT RAISE(ABORT,'immutable artifact'); END;
CREATE TABLE scan_jobs (
 provider TEXT NOT NULL, sha256 TEXT NOT NULL, artifact_id TEXT NOT NULL REFERENCES artifacts(id),
 state TEXT NOT NULL, stage TEXT NOT NULL, analysis_id TEXT, next_at INTEGER NOT NULL DEFAULT 0,
 attempts INTEGER NOT NULL DEFAULT 0, error TEXT, report_id INTEGER, updated_at INTEGER NOT NULL DEFAULT(unixepoch()),
 PRIMARY KEY(provider,sha256)
);
CREATE TABLE scan_reports (
 id INTEGER PRIMARY KEY, provider TEXT NOT NULL, sha256 TEXT NOT NULL, verdict TEXT NOT NULL,
 raw TEXT NOT NULL CHECK(json_valid(raw)), expires INTEGER NOT NULL, created_at INTEGER NOT NULL DEFAULT(unixepoch())
);
CREATE TABLE scan_requests (id INTEGER PRIMARY KEY, requested_at INTEGER NOT NULL DEFAULT(unixepoch()));
ALTER TABLE archives ADD COLUMN artifact_id TEXT REFERENCES artifacts(id);
