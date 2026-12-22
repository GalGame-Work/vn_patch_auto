// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! Formal catalog and measured manifest duplicate candidates.
use super::{is_sha256_hex, opt_str, ToolOutcome};
use crate::state::AppState;
use serde_json::{json, Value};
use sqlx::Row;

pub async fn duplicate_check(state: &AppState, args: &Value) -> ToolOutcome {
    let sha256 = opt_str(args, "sha256").filter(|value| is_sha256_hex(value));
    let content_hash = opt_str(args, "content_hash");
    let title = opt_str(args, "title");
    let work_title = opt_str(args, "work_title");
    let source_url = opt_str(args, "source_url");
    let mut matches = Vec::new();
    if let Some(fp) = opt_str(args, "fingerprint").filter(|v| is_sha256_hex(v)) {
        if let Ok(rows)=sqlx::query("SELECT id,patch_version_id FROM archives WHERE json_extract(manifest_json,'$.fingerprint')=? AND json_extract(manifest_json,'$.file_count')>0 AND state IN ('approved','archived') LIMIT 20").bind(fp).fetch_all(&state.db).await {
            matches.extend(rows.iter().map(|r|json!({"kind":"measured_entries","archive_id":r.get::<String,_>("id"),"version_id":r.get::<String,_>("patch_version_id")})));
        }
    }

    if let Some(sha256) = &sha256 {
        if let Ok(rows) = sqlx::query(
            "SELECT a.id AS archive_id,a.sha256,a.file_name,v.id AS version_id,v.version,p.id AS project_id,p.canonical_name,w.chinese_title,w.original_title
             FROM archives a JOIN patch_versions v ON v.id=a.patch_version_id
             JOIN patch_projects p ON p.id=v.project_id LEFT JOIN works w ON w.id=p.work_id
             WHERE a.sha256=?",
        )
        .bind(sha256)
        .fetch_all(&state.db)
        .await
        {
            for row in rows {
                matches.push(json!({
                    "kind": "archive_sha256",
                    "archive_id": row.get::<String, _>("archive_id"),
                    "project_id": row.get::<String, _>("project_id"),
                    "version_id": row.get::<String, _>("version_id"),
                    "title": row.get::<String, _>("canonical_name"),
                    "work_title": row.get::<Option<String>, _>("chinese_title").or(row.get::<Option<String>, _>("original_title")),
                }));
            }
        }
    }
    if let Some(hash) = &content_hash {
        if let Ok(rows) = sqlx::query(
            "SELECT v.id AS version_id,v.version,p.id AS project_id,p.canonical_name FROM patch_versions v JOIN patch_projects p ON p.id=v.project_id WHERE v.content_hash=?",
        )
        .bind(hash)
        .fetch_all(&state.db)
        .await
        {
            for row in rows {
                matches.push(json!({
                    "kind": "content_hash",
                    "version_id": row.get::<String, _>("version_id"),
                    "project_id": row.get::<String, _>("project_id"),
                    "title": row.get::<String, _>("canonical_name"),
                }));
            }
        }
    }
    for (label, value) in [("title", &title), ("work_title", &work_title)] {
        if let Some(value) = value {
            let pattern = format!("%{}%", value);
            if let Ok(rows) = sqlx::query(
                "SELECT p.id AS project_id,p.canonical_name,w.chinese_title,w.original_title FROM patch_projects p LEFT JOIN works w ON w.id=p.work_id
                 WHERE p.canonical_name LIKE ? COLLATE NOCASE OR w.chinese_title LIKE ? COLLATE NOCASE OR w.original_title LIKE ? COLLATE NOCASE OR w.english_title LIKE ? COLLATE NOCASE LIMIT 10",
            )
            .bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern)
            .fetch_all(&state.db).await {
                for row in rows {
                    matches.push(json!({
                        "kind": format!("{label}_similar"),
                        "project_id": row.get::<String, _>("project_id"),
                        "title": row.get::<String, _>("canonical_name"),
                        "work_title": row.get::<Option<String>, _>("chinese_title").or(row.get::<Option<String>, _>("original_title")),
                    }));
                }
            }
        }
    }
    if let Some(url) = &source_url {
        if let Ok(rows) = sqlx::query(
            "SELECT v.id AS version_id,p.id AS project_id,p.canonical_name FROM patch_versions v JOIN patch_projects p ON p.id=v.project_id WHERE v.source_url=?",
        )
        .bind(url)
        .fetch_all(&state.db)
        .await
        {
            for row in rows {
                matches.push(json!({
                    "kind": "source_url",
                    "version_id": row.get::<String, _>("version_id"),
                    "project_id": row.get::<String, _>("project_id"),
                    "title": row.get::<String, _>("canonical_name"),
                }));
            }
        }
    }
    let more = matches.len() > 20;
    matches.truncate(20);
    ToolOutcome::ok(json!({
        "duplicate": !matches.is_empty(),
        "matches": matches,
        "truncated": more,
    }))
}
