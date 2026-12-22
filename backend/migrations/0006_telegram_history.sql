-- SPDX-License-Identifier: MPL-2.0
-- 导出记录可单独修订（如链接改动而纯文本相同）。每个版本独立接受人工关联。
CREATE TABLE telegram_history (
    id INTEGER PRIMARY KEY,
    evidence_id TEXT NOT NULL REFERENCES evidence(id),
    revision INTEGER NOT NULL,
    raw_json TEXT NOT NULL CHECK(json_valid(raw_json)),
    original_date TEXT,
    links_json TEXT NOT NULL CHECK(json_valid(links_json)),
    imported_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY(evidence_id,revision) REFERENCES evidence_revisions(evidence_id,revision)
);
CREATE INDEX telegram_by_evidence ON telegram_history(evidence_id,id DESC);
CREATE TABLE history_link_events (
    id INTEGER PRIMARY KEY,
    message_id INTEGER NOT NULL REFERENCES telegram_history(id),
    entry_id INTEGER REFERENCES history_entries(id),
    reason TEXT NOT NULL,
    basis_json TEXT NOT NULL CHECK(json_valid(basis_json)),
    decided_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX history_decisions ON history_link_events(message_id,id DESC);

-- 老导入器把缺失的日期替换成了当前时间，因此不将旧 published_at 当作原始日期。
INSERT INTO telegram_history(evidence_id,revision,raw_json,links_json)
SELECT e.id,e.revision,json_object('legacy',1,'publication_id',tp.id),
       CASE WHEN v.source_url=e.url THEN '[]' ELSE json_array(v.source_url) END
FROM telegram_publications tp JOIN patch_versions v ON v.id=tp.patch_version_id
JOIN evidence e ON e.id=v.evidence_id JOIN sources s ON s.id=e.source_id
WHERE s.kind='telegram' AND json_extract(s.config_json,'$.import_only')=1
AND json_extract(tp.response_json,'$.imported')=1;
UPDATE patch_versions SET visible=0 WHERE id IN (
    SELECT tp.patch_version_id FROM telegram_publications tp JOIN telegram_history h
    ON json_extract(h.raw_json,'$.publication_id')=tp.id
);
