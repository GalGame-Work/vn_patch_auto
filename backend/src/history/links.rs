// SPDX-License-Identifier: MPL-2.0
//! 候选按当前索引计算，允许先导入任一来源。只有人工事件使关联生效。
use crate::{
    archive_index::{bad, db_error, parser::Fields, Error},
    state::AppState,
    vndb::normalize,
};
use axum::{
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Row, SqliteConnection};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

#[derive(Deserialize, Default)]
pub struct Page {
    q: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
}

struct Record {
    id: i64,
    name: String,
    source: String,
    line: i64,
    fields: Fields,
}
#[derive(Default)]
struct Catalog {
    records: Vec<Record>,
    aliases: HashMap<String, HashSet<String>>,
    urls: HashMap<String, HashSet<String>>,
}

impl Catalog {
    async fn read(db: &mut SqliteConnection) -> Result<Self, Error> {
        let mut catalog = Catalog::default();
        let rows=sqlx::query("SELECT e.id,e.file_name,e.fields_json,l.source,e.line_no FROM history_entries e JOIN history_lists l ON l.id=e.list_id WHERE e.format IN ('rar','zip','7z') ORDER BY e.id").fetch_all(&mut *db).await.map_err(db_error)?;
        for row in rows {
            let fields: Fields =
                serde_json::from_str(row.get("fields_json")).map_err(|_| bad("清单字段无效"))?;
            if fields.vndb_ids.len() == 1 {
                if let Some(title) = &fields.title {
                    catalog
                        .aliases
                        .entry(fields.vndb_ids[0].clone())
                        .or_default()
                        .insert(normalize(title));
                }
            }
            catalog.records.push(Record {
                id: row.get("id"),
                name: row.get("file_name"),
                fields,
                source: row.get("source"),
                line: row.get("line_no"),
            });
        }
        let rows=sqlx::query("SELECT w.vndb_id,w.original_title,w.chinese_title,w.english_title,w.aliases_json,v.source_url FROM works w JOIN patch_projects p ON p.work_id=w.id JOIN patch_versions v ON v.project_id=p.id WHERE v.visible=1 AND p.status IN ('approved','archived') AND w.vndb_id IS NOT NULL").fetch_all(db).await.map_err(db_error)?;
        for row in rows {
            let id = row.get::<&str, _>("vndb_id").to_ascii_lowercase();
            catalog
                .urls
                .entry(id.clone())
                .or_default()
                .insert(row.get("source_url"));
            let names = catalog.aliases.entry(id).or_default();
            for key in ["original_title", "chinese_title", "english_title"] {
                if let Some(title) = row.get::<Option<&str>, _>(key) {
                    names.insert(normalize(title));
                }
            }
            let aliases: Vec<String> = serde_json::from_str(row.get("aliases_json"))
                .map_err(|_| bad("作品别名格式无效"))?;
            names.extend(aliases.iter().map(|s| normalize(s)));
        }
        Ok(catalog)
    }

    fn match_message(&self, text: &str, date: Option<&str>, links: &[String]) -> Value {
        // 裸 V1 和 V1.2 常为补丁版本。只有标准 VNDB 链接、标注或完整 [v编号] 字段可作为 ID。
        static ID: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(?:https?://(?:www\.)?vndb\.org/|\bvndb\s*[:：]?\s*)(v[0-9]+)\b|[\[［](v[0-9]+(?:\s*[&＆,，、+]\s*v[0-9]+)*)[\]］]").unwrap()
        });
        static VER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(?:版本\s*[:：]?\s*v?|\bV)([0-9]+(?:\.[0-9]+)*[a-z]?)\b").unwrap()
        });
        let joined = format!("{text}\n{}", links.join("\n"));
        let mut ids = HashSet::new();
        for captures in ID.captures_iter(&joined) {
            let field = captures
                .get(1)
                .or_else(|| captures.get(2))
                .unwrap()
                .as_str();
            ids.extend(
                field
                    .split(['&', '＆', ',', '，', '、', '+'])
                    .map(|s| s.trim().to_ascii_lowercase()),
            );
        }
        // VNDB 网址或编号中的 v100 不是版本号。实体链接只用于认作品，不参与版本匹配。
        let version_text = ID.replace_all(text, " ");
        let day = date.and_then(|s| s.get(..10)).map(|s| s.replace('-', ""));
        let plain = normalize(text);
        let lower = text.to_lowercase();
        let versions: HashSet<_> = VER
            .captures_iter(&version_text)
            .map(|c| c[1].to_lowercase())
            .collect();
        let contains = |name: &str| name.chars().count() >= 2 && plain.contains(name);
        let byline = lower
            .trim_start()
            .strip_prefix('【')
            .and_then(|s| s.split_once('】'))
            .map(|(name, _)| name);
        let mut matches = Vec::new();
        for r in &self.records {
            let f = &r.fields;
            let id = f.vndb_ids.iter().any(|v| ids.contains(v));
            let title = f.title.as_ref().is_some_and(|s| contains(&normalize(s)));
            let alias = !title
                && f.vndb_ids
                    .iter()
                    .filter_map(|v| self.aliases.get(v))
                    .flatten()
                    .any(|s| contains(s));
            let source = f
                .vndb_ids
                .iter()
                .filter_map(|v| self.urls.get(v))
                .any(|urls| links.iter().any(|u| urls.contains(u)));
            let filename = text.contains(&r.name);
            if !id && !title && !alias && !source && !filename {
                continue;
            }
            let group = f
                .groups
                .iter()
                .any(|g| byline.unwrap_or(&lower).contains(&g.to_lowercase()));
            let version = f
                .versions
                .iter()
                .any(|v| versions.contains(&v.trim_start_matches(['v', 'V']).to_lowercase()));
            let platform = f
                .platforms
                .iter()
                .any(|p| lower.contains(&p.to_lowercase()));
            let published = day.as_ref().is_some_and(|d| f.dates.contains(d));
            let conflict = (!ids.is_empty() && !id)
                || (!f.versions.is_empty() && !versions.is_empty() && !version)
                || (byline.is_some() && !f.groups.is_empty() && !group);
            let signals = [
                (id, 6, "VNDB ID"),
                (title, 4, "作品标题"),
                (alias, 3, "作品别名"),
                (source, 5, "已审作品来源链接"),
                (filename, 10, "完整文件名"),
                (group, 3, "汉化组"),
                (version, 2, "版本"),
                (platform, 1, "平台"),
                (published, 2, "消息日期与汉化日"),
                (conflict, -6, "ID、署名或版本冲突"),
            ];
            let reasons = signals
                .iter()
                .filter(|s| s.0)
                .map(|s| s.2)
                .collect::<Vec<_>>();
            let score = signals.iter().filter(|s| s.0).map(|s| s.1).sum::<i32>();
            let strong = !conflict
                && (filename
                    || ((id || source) && group && (version || title || alias || published)));
            matches.push((score,strong,json!({"entry_id":r.id,"file_name":r.name,"source":r.source,"line_no":r.line,"score":score,"reasons":reasons})));
        }
        matches.sort_by_key(|m| std::cmp::Reverse(m.0));
        let status = match matches.first() {
            None => "unmatched",
            Some((score, true, _)) if matches.get(1).is_none_or(|m| score - m.0 >= 2) => "clear",
            _ => "candidate",
        };
        json!({"status":status,"total":matches.len(),"candidates":matches.into_iter().take(20).map(|m|m.2).collect::<Vec<_>>()})
    }
}

const MESSAGES:&str="SELECT h.id,h.evidence_id,h.original_date,h.links_json,r.content,r.url,e.external_id,
    d.id event_id,d.entry_id,d.reason,f.file_name FROM telegram_history h JOIN evidence e ON e.id=h.evidence_id
    JOIN evidence_revisions r ON r.evidence_id=h.evidence_id AND r.revision=h.revision
    LEFT JOIN history_link_events d ON d.id=(SELECT max(id) FROM history_link_events WHERE message_id=h.id)
    LEFT JOIN history_entries f ON f.id=d.entry_id
    WHERE h.id=(SELECT max(id) FROM telegram_history WHERE evidence_id=h.evidence_id)";

fn describe(catalog: &Catalog, row: &sqlx::sqlite::SqliteRow) -> Result<Value, Error> {
    let links: Vec<String> =
        serde_json::from_str(row.get("links_json")).map_err(|_| bad("链接字段无效"))?;
    let date = row.get::<Option<&str>, _>("original_date");
    let text = row.get::<&str, _>("content");
    let analysis = catalog.match_message(text, date, &links);
    Ok(
        json!({"id":row.get::<i64,_>("id"),"evidence_id":row.get::<&str,_>("evidence_id"),"external_id":row.get::<&str,_>("external_id"),"url":row.get::<Option<&str>,_>("url"),"text":text,"date":date,"links":links,"analysis":analysis,
        "event_id":row.get::<Option<i64>,_>("event_id").unwrap_or(0),"entry_id":row.get::<Option<i64>,_>("entry_id"),"file_name":row.get::<Option<&str>,_>("file_name"),"reason":row.get::<Option<&str>,_>("reason")}),
    )
}

pub async fn list(
    State(state): State<AppState>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, Error> {
    let mut tx = state.db.begin().await.map_err(db_error)?;
    let sql=format!("SELECT *,count(*) OVER () total FROM ({MESSAGES}) WHERE instr(lower(content),lower(?1)) OR instr(url,?1) ORDER BY id DESC LIMIT ?2 OFFSET ?3");
    let rows = sqlx::query(&sql)
        .bind(page.q.unwrap_or_default())
        .bind(page.limit.unwrap_or(10).clamp(1, 30))
        .bind(page.offset.unwrap_or(0).max(0))
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let total = rows.first().map_or(0, |r| r.get::<i64, _>("total"));
    let mut items = vec![];
    if total > 0 {
        let catalog = Catalog::read(&mut tx).await?;
        for row in &rows {
            items.push(describe(&catalog, row)?);
        }
    }
    tx.commit().await.map_err(db_error)?;
    Ok(Json(json!({"items":items,"total":total})))
}

#[derive(Deserialize)]
pub struct Decision {
    message_id: i64,
    event_id: i64,
    entry_id: Option<i64>,
    reason: String,
}
pub async fn decide(
    State(state): State<AppState>,
    Json(d): Json<Decision>,
) -> Result<Json<Value>, Error> {
    if d.reason.trim().is_empty() || d.reason.len() > 2000 {
        return Err(bad("请填写关联、修正或解除的理由"));
    }
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let stale = || {
        (
            StatusCode::CONFLICT,
            Json(json!({"error":"消息或人工决定已改变，请刷新"})),
        )
    };
    let row = sqlx::query(&format!("{MESSAGES} AND h.id=?"))
        .bind(d.message_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(stale)?;
    if row.get::<Option<i64>, _>("event_id").unwrap_or_default() != d.event_id {
        return Err(stale());
    }
    if row.get::<Option<i64>, _>("entry_id") == d.entry_id {
        return Err(bad("关联未改变"));
    }
    if let Some(id) = d.entry_id {
        if sqlx::query("SELECT id FROM history_entries WHERE id=? AND format IN ('rar','zip','7z')")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .is_none()
        {
            return Err(bad("未找到对应压缩文件记录"));
        }
    }
    let basis = describe(&Catalog::read(&mut tx).await?, &row)?;
    let id:i64=sqlx::query_scalar("INSERT INTO history_link_events(message_id,entry_id,reason,basis_json) VALUES(?,?,?,?) RETURNING id").bind(d.message_id).bind(d.entry_id).bind(d.reason.trim()).bind(basis["analysis"].to_string()).fetch_one(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(json!({"event_id":id,"entry_id":d.entry_id})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{archive_index, history::import_telegram_export, state::test_support};

    #[test]
    fn work_numbers_do_not_imply_versions_or_override_the_byline() {
        let name = "[社][20000101]月之歌[v100][Windows][甲组&V1.2][20210101][CHS].rar";
        let catalog = Catalog {
            records: vec![Record {
                id: 1,
                name: name.into(),
                source: "测试".into(),
                line: 1,
                fields: archive_index::parser::parse(1, name).fields,
            }],
            ..Default::default()
        };
        for text in [
            "【甲组】月之歌 https://vndb.org/v100",
            "【甲组】月之歌 [v99&V100]",
            "【甲组】月之歌 VNDB: v100",
        ] {
            let analysis = catalog.match_message(text, None, &[]);
            assert_eq!(analysis["status"], "clear");
            assert_eq!(
                analysis["candidates"][0]["reasons"],
                json!(["VNDB ID", "作品标题", "汉化组"])
            );
        }
        for text in [
            "【乙组】月之歌 [v100] 参考甲组",
            "【甲组】月之歌 [v100] 版本 V2.0",
        ] {
            assert_eq!(
                catalog.match_message(text, None, &[])["status"],
                "candidate"
            );
        }
        assert_eq!(
            catalog.match_message("[V1.2]", None, &[])["status"],
            "unmatched"
        );
    }

    #[tokio::test]
    async fn revisions_links_ambiguity_and_human_decisions() {
        let env = test_support::env(None).await;
        let state = &env.state;
        let mut export = json!({"messages":[
            {"id":1,"date":"2025-02-03T12:20:30","text":["【译组】月之歌\n版本 V1.2 Windows ",{"text":"作品","href":"https://vndb.org/v100"}],"text_entities":[{"href":"https://example.org/song"}]},
            {"id":2,"text":"月之歌"},{"id":3,"text":"频道通知 V100"},{"id":4,"text":"Song of the Moon"},
            {"id":5,"text":"【译组】月之歌 V2.1 https://vndb.org/v100"},{"id":6,"type":"service"}
        ]});
        let result = import_telegram_export(state, "@Example", &export)
            .await
            .unwrap();
        assert_eq!((result.imported, result.skipped), (5, 1));
        assert_eq!(
            import_telegram_export(state, "example", &export)
                .await
                .unwrap()
                .imported,
            0
        );
        let input=serde_json::from_value(json!({"dry_run":false,"lists":[{"source":"测试","batch":"样本","content":"[甲][20200102]月之歌[v100][Windows][译组&V1.2][20250203][CHS].rar\n[乙][20200102]月之歌[v200][Windows][乙组][20251201][CHS].zip"}]})).unwrap();
        let _data = archive_index::import(State(state.clone()), Json(input))
            .await
            .unwrap();
        let db = &state.db;
        for table in [
            "patch_projects",
            "patch_versions",
            "telegram_publications",
            "archives",
            "agent_tasks",
        ] {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(&format!("SELECT count(*) FROM {table}"))
                    .fetch_one(db)
                    .await
                    .unwrap(),
                0
            );
        }
        sqlx::raw_sql("INSERT INTO works(id,vndb_id,aliases_json) VALUES ('w','v100','[\"Song of the Moon\"]');
        INSERT INTO patch_projects(id,work_id,canonical_name,status) VALUES('p','w','测试','approved');
        INSERT INTO patch_versions(id,project_id,source_url,content_hash,visible) VALUES('v','p','https://example.org/song','example',1);").execute(db).await.unwrap();
        let Json(data) = list(State(state.clone()), Query(Page::default()))
            .await
            .unwrap();
        let items = data["items"].as_array().unwrap();
        assert_eq!(items[0]["analysis"]["status"], "candidate");
        assert_eq!(
            items[1]["analysis"]["candidates"][0]["reasons"][0],
            "作品别名"
        );
        assert_eq!(items[2]["analysis"]["status"], "unmatched");
        assert_eq!(items[3]["analysis"]["status"], "candidate");
        assert_eq!(items[4]["analysis"]["status"], "clear");
        assert_eq!(
            items[4]["analysis"]["candidates"][0]["reasons"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
        assert!(items[4]["entry_id"].is_null());
        let save = |event_id, entry_id| {
            decide(
                State(state.clone()),
                Json(Decision {
                    message_id: 1,
                    event_id,
                    entry_id,
                    reason: "对照原帖".into(),
                }),
            )
        };
        let (a, b) = tokio::join!(save(0, Some(1)), save(0, Some(1)));
        assert_ne!(a.is_ok(), b.is_ok());
        assert!(save(1, Some(2)).await.is_ok());
        assert!(save(2, None).await.is_ok());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history_link_events")
                .fetch_one(db)
                .await
                .unwrap(),
            3
        );
        export["messages"][0]["text"][1]["href"] = json!("https://vndb.org/v200");
        assert_eq!(
            import_telegram_export(state, "example", &export)
                .await
                .unwrap()
                .imported,
            1
        );
        assert_eq!(save(3, Some(2)).await.unwrap_err().0, StatusCode::CONFLICT);
    }
}
