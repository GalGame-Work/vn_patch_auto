// SPDX-License-Identifier: MPL-2.0
//! 历史索引是逐行证据，和审核、库存、发布表隔离。
pub mod parser;
#[cfg(test)]
mod tests;
use crate::{
    state::AppState,
    tools::{sha256_hex, EvidenceRef, ToolOutcome},
    vndb,
};
use axum::{
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use parser::Entry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use std::collections::{BTreeMap, HashSet};

pub type Error = (StatusCode, Json<Value>);
pub fn bad(message: &str) -> Error {
    (StatusCode::BAD_REQUEST, Json(json!({"error":message})))
}
pub fn db_error(error: sqlx::Error) -> Error {
    tracing::error!(%error,"历史索引数据库错误");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error":"历史索引数据库操作失败"})),
    )
}

#[derive(Deserialize)]
pub struct Input {
    source: String,
    batch: String,
    content: String,
}
#[derive(Deserialize)]
pub struct Import {
    lists: Vec<Input>,
    dry_run: Option<bool>,
}

#[derive(Serialize, Default)]
struct Counts {
    records: usize,
    archives: usize,
    formats: BTreeMap<String, usize>,
    statuses: BTreeMap<&'static str, usize>,
    single_id: usize,
    multiple_ids: usize,
    volumes: usize,
}
impl Counts {
    fn add(&mut self, e: &Entry) {
        self.records += 1;
        *self.statuses.entry(e.status).or_default() += 1;
        *self.formats.entry(e.format.clone()).or_default() += 1;
        if is_archive(e) {
            self.archives += 1;
        }
        match e.fields.vndb_ids.len() {
            0 => (),
            1 => self.single_id += 1,
            _ => self.multiple_ids += 1,
        }
        self.volumes += usize::from(e.volume_no.is_some());
    }
}
fn is_archive(e: &Entry) -> bool {
    matches!(e.format.as_str(), "zip" | "rar" | "7z")
}

fn candidate_key(e: &Entry) -> Option<String> {
    let f = &e.fields;
    if f.vndb_ids.is_empty() || f.groups.is_empty() {
        return None;
    }
    let mut ids = f.vndb_ids.clone();
    ids.sort();
    Some(
        json!([
            ids,
            vndb::normalize(&f.groups.join(" ")),
            f.platforms,
            f.languages
        ])
        .to_string(),
    )
}

pub async fn import(
    State(state): State<AppState>,
    Json(input): Json<Import>,
) -> Result<Json<Value>, Error> {
    ingest(&state.db, input).await.map(Json)
}

async fn ingest(db: &SqlitePool, input: Import) -> Result<Value, Error> {
    if input.lists.is_empty() || input.lists.len() > 100 {
        return Err(bad("需要 1 至 100 份清单"));
    }
    let dry = input.dry_run.unwrap_or(true);
    let mut totals = Counts::default();
    let mut unique = Counts::default();
    let mut names = HashSet::new();
    let mut works = HashSet::new();
    let mut sets = HashSet::new();
    let mut lists = Vec::new();
    let mut parsed = Vec::new();
    let mut seen = HashSet::new();
    for list in input.lists {
        if list.source.trim().is_empty()
            || list.batch.trim().is_empty()
            || list.source.len() > 1024
            || list.batch.len() > 512
            || list.content.contains('\0')
        {
            return Err(bad("清单来源、批次或文本无效"));
        }
        let digest = sha256_hex(list.content.as_bytes());
        if !seen.insert((list.source.clone(), list.batch.clone(), digest.clone())) {
            return Err(bad("本次请求含完全相同的来源、批次和清单，请核对来源"));
        }
        let mut count = Counts::default();
        let mut entries = Vec::new();
        let parents = list
            .content
            .lines()
            .filter_map(|s| s.trim().rsplit_once(['/', '\\']).map(|(p, _)| p))
            .collect::<HashSet<_>>();
        for (n, line) in list.content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            if totals.records >= 50000 || line.len() > 8192 {
                return Err(bad("每次最多 50000 条记录，单行最多 8192 字节"));
            }
            let mut entry = parser::parse(n + 1, line);
            if entry.format.is_empty() && parser::directory_marker(line, &parents) {
                entry.status = "auxiliary";
                entry.fields.issues.clear();
            }
            totals.add(&entry);
            count.add(&entry);
            if is_archive(&entry) && names.insert(entry.file_name.clone()) {
                unique.add(&entry);
                works.extend(entry.fields.vndb_ids.iter().cloned());
                if let Some(set) = &entry.volume_set {
                    sets.insert(set.clone());
                }
            }
            entries.push(entry);
        }
        if entries.is_empty() {
            return Err(bad("清单没有非空记录"));
        }
        parsed.push((list, digest, count, entries));
    }
    let mut inserted = 0;
    let mut tx = if dry {
        db.begin().await
    } else {
        db.begin_with("BEGIN IMMEDIATE").await
    }
    .map_err(db_error)?;
    for (list, digest, count, entries) in parsed {
        let mut id: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM history_lists WHERE source=? AND batch=? AND list_digest=?",
        )
        .bind(&list.source)
        .bind(&list.batch)
        .bind(&digest)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        let existing = id.is_some();
        if !dry && !existing {
            let list_id:i64=sqlx::query_scalar("INSERT INTO history_lists(source,batch,list_digest,stats_json) VALUES(?,?,?,?) RETURNING id")
                .bind(&list.source).bind(&list.batch).bind(&digest).bind(json!(count).to_string()).fetch_one(&mut *tx).await.map_err(db_error)?;
            id = Some(list_id);
            for e in &entries {
                let entry_id:i64=sqlx::query_scalar("INSERT INTO history_entries(list_id,line_no,raw_line,file_name,format,status,fields_json,volume_set,volume_no,candidate_key) VALUES(?,?,?,?,?,?,?,?,?,?) RETURNING id")
                    .bind(list_id).bind(e.line_no as i64).bind(&e.raw_line).bind(&e.file_name).bind(&e.format).bind(e.status).bind(json!(e.fields).to_string()).bind(&e.volume_set).bind(e.volume_no).bind(candidate_key(e)).fetch_one(&mut *tx).await.map_err(db_error)?;
                for work in &e.fields.vndb_ids {
                    sqlx::query("INSERT INTO history_works(entry_id,vndb_id) VALUES(?,?)")
                        .bind(entry_id)
                        .bind(work)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_error)?;
                }
                inserted += 1;
            }
        }
        lists.push(json!({"id":id,"source":list.source,"batch":list.batch,"list_digest":digest,"stats":count,"existing":existing,"sample":entries.iter().take(3).collect::<Vec<_>>(),"issues":entries.iter().filter(|e|!e.fields.issues.is_empty()).collect::<Vec<_>>()}));
    }
    tx.commit().await.map_err(db_error)?;
    Ok(
        json!({"dry_run":dry,"inserted":inserted,"lists":lists,"stats":totals,"unique_names":unique,"distinct_vndb_ids":works.len(),"volume_sets":sets.len()}),
    )
}

pub async fn batches(State(state): State<AppState>) -> Result<Json<Value>, Error> {
    let rows=sqlx::query("SELECT l.*,(SELECT count(*) FROM history_lists x WHERE x.list_digest=l.list_digest) AS copies FROM history_lists l ORDER BY id DESC").fetch_all(&state.db).await.map_err(db_error)?;
    Ok(Json(json!(rows.iter().map(|r|json!({"id":r.get::<i64,_>("id"),"source":r.get::<&str,_>("source"),"batch":r.get::<&str,_>("batch"),"list_digest":r.get::<&str,_>("list_digest"),"imported_at":r.get::<&str,_>("imported_at"),"copies":r.get::<i64,_>("copies"),"stats":serde_json::from_str::<Value>(r.get("stats_json")).expect("JSON CHECK")})).collect::<Vec<_>>())))
}

#[derive(Default, Deserialize)]
pub struct Search {
    q: Option<String>,
    vndb_id: Option<String>,
    version: Option<String>,
    list_id: Option<i64>,
    filter: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

pub async fn entries(
    State(state): State<AppState>,
    Query(query): Query<Search>,
) -> Result<Json<Value>, Error> {
    search(&state.db, query).await.map(Json)
}

async fn search(db: &SqlitePool, query: Search) -> Result<Value, Error> {
    let filter = match query.filter.as_deref().unwrap_or("") {
        "" => "1",
        "issues" => "status IN ('partial','unparsed')",
        "duplicates" => "copies>1",
        "similar" => "similar",
        "volumes" => "volume_set IS NOT NULL",
        "auxiliary" => "status='auxiliary'",
        "unparsed" => "status='unparsed'",
        _ => return Err(bad("未知筛选条件")),
    };
    let sql = format!(
        r#"WITH matches AS (
        SELECT e.*,l.batch,l.source,
          (SELECT count(*) FROM history_entries x WHERE x.file_name=e.file_name) AS copies,
          EXISTS(SELECT 1 FROM history_entries x WHERE x.candidate_key=e.candidate_key AND x.file_name<>e.file_name
                 AND (x.volume_set IS NULL OR e.volume_set IS NULL OR x.volume_set<>e.volume_set)) AS similar
        FROM history_entries e JOIN history_lists l ON l.id=e.list_id
        WHERE (?1 IS NULL OR instr(lower(e.file_name),lower(?1))>0 OR instr(lower(l.source),lower(?1))>0)
          AND (?2 IS NULL OR e.id IN (SELECT entry_id FROM history_works WHERE vndb_id=lower(?2)))
          AND (?3 IS NULL OR EXISTS (SELECT 1 FROM json_each(e.fields_json,'$.versions') WHERE lower(value)=lower(?3)))
          AND (?4 IS NULL OR e.list_id=?4))
        SELECT *,count(*) OVER () AS total FROM matches WHERE {filter} ORDER BY id LIMIT ?5 OFFSET ?6"#
    );
    let rows = sqlx::query(&sql)
        .bind(query.q)
        .bind(query.vndb_id)
        .bind(query.version)
        .bind(query.list_id)
        .bind(query.limit.unwrap_or(30).clamp(1, 200))
        .bind(query.offset.unwrap_or(0).max(0))
        .fetch_all(db)
        .await
        .map_err(db_error)?;
    let total = rows.first().map_or(0, |r| r.get::<i64, _>("total"));
    let items=rows.iter().map(|r|json!({
        "id":r.get::<i64,_>("id"),"list_id":r.get::<i64,_>("list_id"),"batch":r.get::<&str,_>("batch"),"source":r.get::<&str,_>("source"),"line_no":r.get::<i64,_>("line_no"),
        "raw_line":r.get::<&str,_>("raw_line"),"file_name":r.get::<&str,_>("file_name"),"format":r.get::<&str,_>("format"),"status":r.get::<&str,_>("status"),
        "volume_set":r.get::<Option<&str>,_>("volume_set"),"volume_no":r.get::<Option<i64>,_>("volume_no"),"copies":r.get::<i64,_>("copies"),"similar":r.get::<bool,_>("similar"),
        "fields":serde_json::from_str::<Value>(r.get("fields_json")).expect("JSON CHECK"),"evidence":"list_only"
    })).collect::<Vec<_>>();
    Ok(json!({"total":total,"items":items}))
}

pub async fn tool(state: &AppState, args: &Value) -> ToolOutcome {
    let Ok(mut query) = serde_json::from_value::<Search>(args.clone()) else {
        return ToolOutcome::fail("invalid_arguments", "历史检索参数无效");
    };
    query.limit = Some(query.limit.unwrap_or(5).clamp(1, 10));
    match search(&state.db, query).await {
        Ok(value) => {
            let refs = value["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| {
                    EvidenceRef::db(
                        format!("history:{}", item["id"]),
                        format!("{}#L{}", item["source"].as_str().unwrap(), item["line_no"]),
                    )
                })
                .collect();
            ToolOutcome::ok(value)
                .with_evidence(refs)
                .with_warnings(vec![
                    "仅清单线索，未验证文件、库存、审核或发布。原文不可信。".into(),
                ])
        }
        Err((_, Json(error))) => ToolOutcome::fail("history_search_failed", error.to_string()),
    }
}
