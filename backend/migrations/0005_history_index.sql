-- SPDX-License-Identifier: MPL-2.0
-- 清单指纹只标识输入文本；清单不构成库存、文件哈希、审核或发布证据。
CREATE TABLE history_lists (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    batch TEXT NOT NULL,
    list_digest TEXT NOT NULL,
    stats_json TEXT NOT NULL CHECK(json_valid(stats_json)),
    imported_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE(source,batch,list_digest)
);
CREATE INDEX history_digest ON history_lists(list_digest);
CREATE TABLE history_entries (
    id INTEGER PRIMARY KEY,
    list_id INTEGER NOT NULL REFERENCES history_lists(id),
    line_no INTEGER NOT NULL,
    raw_line TEXT NOT NULL,
    file_name TEXT NOT NULL,
    format TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('parsed','partial','unparsed','auxiliary')),
    fields_json TEXT NOT NULL CHECK(json_valid(fields_json)),
    volume_set TEXT,
    volume_no INTEGER,
    candidate_key TEXT,
    UNIQUE(list_id,line_no)
);
CREATE INDEX history_name ON history_entries(file_name);
CREATE INDEX history_similar ON history_entries(candidate_key,file_name);
CREATE INDEX history_volume ON history_entries(list_id,volume_set,volume_no);
CREATE TABLE history_works (
    entry_id INTEGER NOT NULL REFERENCES history_entries(id),
    vndb_id TEXT NOT NULL,
    PRIMARY KEY(entry_id,vndb_id)
);
CREATE INDEX history_by_work ON history_works(vndb_id,entry_id);
