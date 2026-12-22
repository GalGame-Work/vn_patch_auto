// SPDX-License-Identifier: MPL-2.0
//! 候选按当前索引计算，允许先导入任一来源。只有人工事件使关联生效。
use crate::{
    archive_index::{
        bad, db_error,
        parser::{self, fold_width, Fields},
        Error,
    },
    state::AppState,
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
use unicode_normalization::UnicodeNormalization;

fn normalize(s: &str) -> String {
    s.nfkc()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

struct Attachment {
    title: String,
    volume: Option<u32>,
}

impl Attachment {
    fn parse(name: &str) -> Option<Self> {
        static SUFFIX: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)(?:[._]part([0-9]+))?\.(?:rar|zip|7z)$").unwrap());
        let suffix = SUFFIX.captures(name)?;
        let stem = &name[..suffix.get(0)?.start()];
        let title = stem
            .strip_prefix('【')
            .and_then(|s| s.split_once('】'))
            .map_or(stem, |p| p.1);
        Some(Self {
            title: normalize(title),
            volume: suffix.get(1).and_then(|v| v.as_str().parse().ok()),
        })
    }

    fn supports(&self, title: &str) -> bool {
        !title.is_empty()
            && !self.title.is_empty()
            && (title == self.title
                || (title.chars().count() >= 5
                    && self.title.chars().count() >= 5
                    && (title.contains(&self.title) || self.title.contains(title))))
    }
}

#[derive(Deserialize, Default)]
pub struct Page {
    q: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
}

struct Record {
    id: i64,
    name: String,
    name_key: String,
    stem: String,
    stem_key: String,
    title: String,
    volume: Option<u32>,
    source: String,
    line: i64,
    fields: Fields,
}

struct Caption<'a> {
    line: &'a str,
    key: String,
    title: String,
    fields: Fields,
}

impl Caption<'_> {
    fn conflicts_with(&self, f: &Fields, title_matches: bool) -> bool {
        let c = &self.fields;
        !title_matches
            || c.vndb_ids != f.vndb_ids
            || c.groups != f.groups
            || c.versions != f.versions
            || c.platforms != f.platforms
            || c.languages != f.languages
            || c.released != f.released
            || c.dates != f.dates
            || c.editions != f.editions
            || c.extra != f.extra
    }
}

struct Post<'a> {
    text: String,
    links: &'a [String],
    day: Option<String>,
    torrent: bool,
    attachment: Option<Attachment>,
    captions: Vec<Caption<'a>>,
    notice: bool,
    filenames: HashSet<&'a str>,
    filename_keys: HashSet<String>,
    ids: HashSet<String>,
    plain: String,
    lower: String,
    versions: HashSet<String>,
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
        let rows=sqlx::query("SELECT e.id,e.file_name,e.fields_json,l.source,e.line_no,e.volume_no,COALESCE(e.volume_set,e.file_name) base FROM history_entries e JOIN history_lists l ON l.id=e.list_id WHERE e.format IN ('rar','zip','7z') ORDER BY e.id").fetch_all(&mut *db).await.map_err(db_error)?;
        for row in rows {
            let name = row.get::<&str, _>("file_name");
            let stem = row
                .get::<&str, _>("base")
                .rsplit_once(['.', '．'])
                .map_or("", |p| p.0);
            let stem_key = fold_width(stem);
            // 在内存中与频道标题按同一规则解析，既有清单无需重导，原始字段不改写。
            let fields: Fields = if stem_key == stem {
                serde_json::from_str(row.get("fields_json")).map_err(|_| bad("清单字段无效"))?
            } else {
                let mut fields = Fields::default();
                parser::parse_fields(&stem_key, &mut fields);
                fields
            };
            let title = fields.title.as_deref().map(normalize).unwrap_or_default();
            if fields.vndb_ids.len() == 1 && !title.is_empty() {
                catalog
                    .aliases
                    .entry(fields.vndb_ids[0].clone())
                    .or_default()
                    .insert(title.clone());
            }
            catalog.records.push(Record {
                id: row.get("id"),
                name: name.to_owned(),
                name_key: fold_width(name),
                title,
                stem: stem.to_owned(),
                stem_key,
                volume: row.get("volume_no"),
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

    fn match_message(
        &self,
        text: &str,
        date: Option<&str>,
        links: &[String],
        attachment_name: Option<&str>,
    ) -> Value {
        let post = Post::read(text, date, links, attachment_name);
        // 种子分发说明可能引用合集内的文件名。没有独立作品线索时不生成单补丁候选。
        if post.torrent && post.captions.is_empty() && post.ids.is_empty() {
            return json!({"status":"unmatched", "total":0, "candidates":[],
                "note":"种子分发说明，未标明独立作品编号。保留原帖，不按文中提及的文件关联单个补丁。"});
        }
        let mut matches = self
            .records
            .iter()
            .filter_map(|record| post.score(record, self))
            .collect::<Vec<_>>();
        matches.sort_by_key(|m| std::cmp::Reverse(m.0));
        let status = match matches.first() {
            None => "unmatched",
            Some((score, true, _)) if matches.get(1).is_none_or(|m| score - m.0 >= 2) => "clear",
            _ => "candidate",
        };
        json!({"status":status,"total":matches.len(),"candidates":matches.into_iter().take(20).map(|m|m.2).collect::<Vec<_>>()})
    }
}

impl<'a> Post<'a> {
    fn read(
        text: &'a str,
        date: Option<&str>,
        links: &'a [String],
        attachment_name: Option<&'a str>,
    ) -> Self {
        // 裸 V1 和 V1.2 常为补丁版本。只有标准 VNDB 链接、标注或完整 [v编号] 字段可作为 ID。
        static ID: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(?:https?://(?:www\.)?vndb\.org/|\bvndb\s*[:：]?\s*)(v[0-9]+)\b|[\[［](v[0-9]+(?:\s*[&＆,，、+]\s*v[0-9]+)*)[\]］]").unwrap()
        });
        static VER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(?:版本\s*[:：]?\s*v?|\bV)([0-9]+(?:\.[0-9]+)*[a-z]?)\b").unwrap()
        });
        let attachment_key = attachment_name.map(fold_width);
        let attachment = attachment_key.as_deref().and_then(Attachment::parse);
        let torrent =
            attachment_key.is_some_and(|name| name.to_ascii_lowercase().ends_with(".torrent"));
        let captions = text
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with(['[', '［']))
            .filter_map(|line| {
                let key = fold_width(line);
                let fields = parser::caption(&key)?;
                Some(Caption {
                    line,
                    key,
                    title: normalize(fields.title.as_deref()?),
                    fields,
                })
            })
            .collect::<Vec<_>>();
        let filenames = text
            .lines()
            .map(str::trim)
            .filter(|line| line.contains(['.', '．']))
            .chain(attachment_name)
            .collect::<HashSet<_>>();
        let filename_keys = filenames.iter().map(|name| fold_width(name)).collect();
        let text = fold_width(text);
        // 多行改名说明、合集或删除通知只能提供候选。标题外的引用不能覆盖正式字段。
        let notice = captions.len() > 1
            || ["已删除", "已撤回", "TODO"]
                .iter()
                .any(|s| text.trim_start().starts_with(s))
            || attachment_name.is_some() && attachment.is_none();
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
        let version_text = ID.replace_all(&text, " ");
        let day = date.and_then(|s| s.get(..10)).map(|s| s.replace('-', ""));
        let plain = normalize(&text);
        let lower = text.to_lowercase();
        let versions: HashSet<_> = VER
            .captures_iter(&version_text)
            .map(|c| c[1].to_lowercase())
            .collect();
        Self {
            text,
            links,
            day,
            torrent,
            attachment,
            captions,
            notice,
            filenames,
            filename_keys,
            ids,
            plain,
            lower,
            versions,
        }
    }

    fn mentions(&self, name: &str) -> bool {
        if name.chars().count() < 2 || !self.plain.contains(name) {
            return false;
        }
        // 短英文名在程序路径和正文中歧义很大，单独出现时只检索标题行。
        !name.is_ascii()
            || name.len() > 4
            || self.lower.lines().next().is_some_and(|line| {
                line.split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
                    .any(|s| s.trim_end_matches('.') == name)
            })
    }

    fn score(&self, r: &Record, catalog: &Catalog) -> Option<(i32, bool, Value)> {
        let byline = self
            .lower
            .trim_start()
            .strip_prefix('【')
            .and_then(|s| s.split_once('】'))
            .map(|(name, _)| name);
        let attachment = self.attachment.as_ref();
        let volume = attachment.and_then(|a| a.volume);
        let f = &r.fields;
        let caption = self
            .captions
            .iter()
            .find(|c| c.key == r.stem_key)
            .or_else(|| {
                self.captions
                    .iter()
                    .find(|c| c.fields.vndb_ids.iter().any(|id| f.vndb_ids.contains(id)))
            });
        let id = if self.captions.is_empty() {
            f.vndb_ids.iter().any(|v| self.ids.contains(v))
        } else {
            caption.is_some()
        };
        let filename = self.filename_keys.contains(&r.name_key);
        if !self.captions.is_empty() && !id && !filename {
            return None;
        }
        let quoted = !filename && self.captions.is_empty() && self.text.contains(&r.name_key);
        let structured = caption.map(|c| &c.fields);
        let matching_stem = caption.filter(|c| c.key == r.stem_key);
        let first = self.captions.first().is_some_and(|c| c.key == r.stem_key);
        let width_stem = matching_stem.is_some_and(|c| c.line != r.stem);
        let width_filename = filename && !self.filenames.contains(r.name.as_str());
        let title = caption.map_or_else(
            || self.mentions(&r.title),
            |c| !c.title.is_empty() && c.title == r.title,
        );
        let attached_title = attachment.is_some_and(|a| a.supports(&r.title));
        let volume_match = volume.is_some() && volume == r.volume;
        let alias = !title
            && f.vndb_ids
                .iter()
                .filter_map(|v| catalog.aliases.get(v))
                .flatten()
                .any(|s| {
                    caption.map_or_else(
                        || self.mentions(s),
                        |c| !c.title.is_empty() && s == &c.title,
                    )
                });
        let source = f
            .vndb_ids
            .iter()
            .filter_map(|v| catalog.urls.get(v))
            .any(|urls| self.links.iter().any(|u| urls.contains(u)));
        let attachment_only =
            attached_title && attachment.is_some_and(|a| a.title == r.title || volume_match);
        if !id
            && !source
            && !filename
            && (!self.ids.is_empty() || (!title && !alias && !attachment_only))
        {
            return None;
        }
        let group = structured.map_or_else(
            || {
                f.groups
                    .iter()
                    .any(|g| byline.unwrap_or(&self.lower).contains(&g.to_lowercase()))
            },
            |c| !c.groups.is_empty() && c.groups == f.groups,
        );
        let version = structured.map_or_else(
            || {
                f.versions.iter().any(|v| {
                    self.versions
                        .contains(&v.trim_start_matches(['v', 'V']).to_lowercase())
                })
            },
            |c| !c.versions.is_empty() && c.versions == f.versions,
        );
        let platform = structured.map_or_else(
            || {
                f.platforms
                    .iter()
                    .any(|p| self.lower.contains(&p.to_lowercase()))
            },
            |c| !c.platforms.is_empty() && c.platforms == f.platforms,
        );
        let published = self.day.as_ref().is_some_and(|d| f.dates.contains(d));
        let release = structured.is_some_and(|c| c.released.is_some() && c.released == f.released);
        let translated = structured.is_some_and(|c| !c.dates.is_empty() && c.dates == f.dates);
        let language =
            structured.is_some_and(|c| !c.languages.is_empty() && c.languages == f.languages);
        let metadata_conflict = (!self.ids.is_empty() && !id)
            || caption.map_or_else(
                || {
                    (!f.versions.is_empty() && !self.versions.is_empty() && !version)
                        || (byline.is_some() && !f.groups.is_empty() && !group)
                },
                |c| c.conflicts_with(f, title),
            );
        let attachment_conflict =
            !filename && attachment.is_some() && (!attached_title || volume != r.volume);
        let signals = [
            (id, 6, "VNDB ID"),
            (title, 4, "作品标题"),
            (alias, 3, "作品别名"),
            (source, 5, "已审作品来源链接"),
            (
                filename,
                10,
                if width_filename {
                    "完整文件名全半角统一后一致"
                } else {
                    "完整文件名"
                },
            ),
            (quoted, 0, "正文引用文件名，需核对上下文"),
            (group, 3, "汉化组"),
            (version, 2, "版本"),
            (platform, 1, "平台"),
            (published, 2, "消息日期与汉化日"),
            (
                first,
                12,
                if width_stem {
                    "首条归档标题全半角统一后一致"
                } else {
                    "首条归档标题与清单去卷号、扩展名后完全一致"
                },
            ),
            (
                matching_stem.is_some() && !first,
                6,
                if width_stem {
                    "另一个归档标题全半角统一后一致"
                } else {
                    "另一个归档标题完全一致"
                },
            ),
            (release, 2, "发售日"),
            (translated, 3, "标题标注汉化日"),
            (language, 1, "语言"),
            (attached_title, 2, "附件标题"),
            (volume_match, 4, "附件卷号"),
            (metadata_conflict, -6, "作品或补丁字段冲突"),
            (attachment_conflict, -4, "附件标题或卷号待核对"),
            (self.notice, 0, "多条归档标题或通知，需人工判断"),
        ];
        let reasons = signals
            .iter()
            .filter(|s| s.0)
            .map(|s| s.2)
            .collect::<Vec<_>>();
        // 全名和标题同时存在宽度差异也只扣一分，避免仅凭字形差异跨过两分的明确匹配门槛。
        let score = signals.iter().filter(|s| s.0).map(|s| s.1).sum::<i32>()
            - i32::from(width_stem || width_filename);
        let strong = !metadata_conflict
            && !attachment_conflict
            && !self.notice
            && !quoted
            && ((filename && !f.vndb_ids.is_empty())
                || ((id || source) && group && (version || title || alias || published)));
        Some((
            score,
            strong,
            json!({"entry_id":r.id,"file_name":r.name,"source":r.source,"line_no":r.line,"score":score,"reasons":reasons}),
        ))
    }
}

const MESSAGES:&str="SELECT h.id,h.evidence_id,h.original_date,h.links_json,r.content,r.url,e.external_id,
    CASE WHEN json_type(h.raw_json,'$.file_name')='text' THEN json_extract(h.raw_json,'$.file_name') END attachment_name,
    CASE WHEN json_type(h.raw_json,'$.reply_to_message_id')='integer' THEN json_extract(h.raw_json,'$.reply_to_message_id') END reply_to,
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
    let attachment = row.get::<Option<&str>, _>("attachment_name");
    let analysis = catalog.match_message(text, date, &links, attachment);
    Ok(
        json!({"id":row.get::<i64,_>("id"),"evidence_id":row.get::<&str,_>("evidence_id"),"external_id":row.get::<&str,_>("external_id"),"url":row.get::<Option<&str>,_>("url"),"text":text,"date":date,"links":links,"analysis":analysis,
        "attachment_name":attachment,"reply_to_message_id":row.get::<Option<i64>,_>("reply_to"),
        "event_id":row.get::<Option<i64>,_>("event_id").unwrap_or(0),"entry_id":row.get::<Option<i64>,_>("entry_id"),"file_name":row.get::<Option<&str>,_>("file_name"),"reason":row.get::<Option<&str>,_>("reason")}),
    )
}

pub async fn list(
    State(state): State<AppState>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, Error> {
    let mut tx = state.db.begin().await.map_err(db_error)?;
    let sql=format!("SELECT *,count(*) OVER () total FROM ({MESSAGES}) WHERE instr(lower(content),lower(?1)) OR instr(url,?1) OR instr(lower(attachment_name),lower(?1)) ORDER BY id DESC LIMIT ?2 OFFSET ?3");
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

    async fn index(state: &AppState, names: &[String]) -> Catalog {
        let input = serde_json::from_value(json!({"dry_run":false,"lists":[{
            "source":"Filelist.txt", "batch":"频道回归", "content":names.join("\n")
        }]}))
        .unwrap();
        let _ = archive_index::import(State(state.clone()), Json(input))
            .await
            .unwrap();
        Catalog::read(&mut state.db.acquire().await.unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn width_equivalence_resolves_credits_without_overriding_conflicts() {
        let env = test_support::env(None).await;
        // @vn_patch #2532。频道署名用半角斜线，清单用全角斜线。
        let post =
            "[インテグラル][20251231]カタネガイ[v55892][Windows][Can/need&V1.03][20260101][CHS]";
        let file = "【Can／need】カタネガイ.rar";
        let name = format!("{}.rar", post.replace('/', "／"));
        let catalog = index(
            &env.state,
            &[name.clone(), name.replace("Can／need", "Canneed")],
        )
        .await;
        let result = catalog.match_message(post, None, &[], Some(file));
        assert_eq!(result["status"], "clear");
        let top = &result["candidates"][0];
        assert_eq!(top["file_name"], name);
        assert!(top["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("首条归档标题全半角统一后一致")));
        assert!(result["candidates"][1]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("作品或补丁字段冲突")));
        for conflict in [
            post.replace("1.03", "１．０４"),
            post.replace("Windows", "Ｌｉｎｕｘ"),
            post.replace("CHS", "ＣＨＴ"),
            format!("{post}\n->\n{post}"),
        ] {
            assert_eq!(
                catalog.match_message(&conflict, None, &[], Some(file))["status"],
                "candidate"
            );
        }
        assert_eq!(
            catalog.match_message(
                &post.replace("v55892", "ｖ５５８９３"),
                None,
                &[],
                Some(file)
            )["total"],
            0
        );
        let loose = "【Ｃａｎ／ｎｅｅｄ】ｶﾀﾈｶﾞｲ ［ｖ５５８９２］ 版本 Ｖ１．０３";
        assert_eq!(
            catalog.match_message(loose, None, &[], Some(file))["status"],
            "clear"
        );
        assert_eq!(
            catalog.match_message(&loose.replace('３', "４"), None, &[], Some(file))["status"],
            "candidate"
        );
    }

    #[tokio::test]
    async fn width_keys_match_both_directions_keep_volumes_and_prefer_verbatim_evidence() {
        let env = test_support::env(None).await;
        let wide = "［社］［２００１０１０１］ｶﾞｰﾙ　Ａ！［ｖ４２］［Ｗｉｎｄｏｗｓ］［甲組＆Ｖ１．２］［２０２５０１０１］［ＣＨＳ］";
        let plain = "[社][20010101]ガール A![v42][Windows][甲組&V1.2][20250101][CHS]";
        let catalog = index(
            &env.state,
            &[
                format!("{wide}.part1.rar"),
                format!("{wide}．ｐａｒｔ２．ｒａｒ"),
            ],
        )
        .await;
        let result = catalog.match_message(plain, None, &[], Some("【甲組】ガール A!.part2.rar"));
        assert_eq!(result["status"], "clear");
        assert_eq!(result["candidates"][0]["line_no"], 2);
        let result = catalog.match_message(
            wide,
            None,
            &[],
            Some("【甲組】ｶﾞｰﾙ　Ａ！．ｐａｒｔ３．ｒａｒ"),
        );
        assert_eq!(result["status"], "candidate");
        let name = format!("{plain}.part1.rar");
        let result = catalog.match_message("", None, &[], Some(&name));
        assert_eq!(result["status"], "clear");
        assert_eq!(result["candidates"][0]["line_no"], 1);
        assert!(result["candidates"][0]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("完整文件名全半角统一后一致")));
        assert_eq!(
            catalog.match_message(&format!("提到 {name}"), None, &[], None)["status"],
            "candidate"
        );
        assert_eq!(
            catalog.match_message("无作品编号", None, &[], Some("合集．ｔｏｒｒｅｎｔ"))["total"],
            0
        );

        let catalog = index(&env.state, std::slice::from_ref(&name)).await;
        for (text, file, expected) in [
            (plain, name.as_str(), 3),
            (wide, "【甲組】ｶﾞｰﾙ　Ａ！．ｐａｒｔ１．ｒａｒ", 1),
        ] {
            let result = catalog.match_message(text, None, &[], Some(file));
            assert_eq!(result["status"], "candidate");
            assert_eq!(result["candidates"][0]["entry_id"], expected);
        }
    }

    #[tokio::test]
    async fn channel_titles_separate_editions_credits_and_change_notices() {
        let env = test_support::env(None).await;
        // @vn_patch #39、#2702、#2667。正文引用的旧版署名不能填补 NO DATA。
        let original = "[Key][20100625]Rewrite[v751][Windows][A.T.Field汉化组&V2][20120420][CHS]";
        let plus = "[Key][20160729]Rewrite+[v751][Windows][A.T.Field汉化组&V2][20170709][CHS]";
        let remaster = "[0verflow（オーバーフロー）][20251219]School Days REMASTERED[v14][Windows][NO DATA][20260517][CHS]";
        let hq = "[0verflow（オーバーフロー）][20050428]SchoolDays HQ[v14][Windows][School Days汉化组×个人汉化][20110623][CHT]";
        let old = "[Key][20120727]Rewrite Harvest festa！[v8020][Windows][A.T.Field汉化组][20130305][CHS]";
        let new = old.replace("汉化组]", "汉化组&V2]");
        let catalog = index(
            &env.state,
            &[plus, original, hq, remaster, old, &new].map(|s| format!("{s}.rar")),
        )
        .await;
        let result =
            catalog.match_message(original, None, &[], Some("【A·T·Field汉化组】Rewrite.rar"));
        assert_eq!(result["status"], "clear");
        assert_eq!(result["candidates"][0]["line_no"], 2);
        let post = format!("{remaster}\n\nhttps://2dfan.com/downloads/43438\n\n汉化文本来自HQ版本官中使用的School Days汉化组×个人汉化补丁，修复部分bug");
        let result = catalog.match_message(&post, None, &[], Some("School Days REMASTERED.rar"));
        assert_eq!(result["status"], "candidate");
        assert_eq!(result["candidates"][0]["line_no"], 4);
        assert!(!result["candidates"][0]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("汉化组")));
        let update = format!("{old}\n->\n{new}\n\n更新V2补丁");
        let result = catalog.match_message(&update, None, &[], None);
        assert_eq!(result["status"], "candidate");
        assert_eq!(result["total"], 2);
        assert_eq!(result["candidates"][0]["line_no"], 5);
        assert_eq!(
            catalog.match_message(&format!("示例：'{original}.rar'"), None, &[], None)["status"],
            "candidate"
        );
    }

    #[tokio::test]
    async fn attachments_preserve_part_numbers_and_conflicts_without_inventing_text() {
        let env = test_support::env(None).await;
        let name = "[MAGES.×Nitroplus（ニトロプラス）][20160428]CHAOS;CHILD[v14018][Windows][科学社&V2.50][20170128][CHS]";
        let other =
            "[hibiki works][20140301]PRETTY×CATION[v14005][Windows][心愿屋汉化组][20210119][CHS]";
        let catalog = index(
            &env.state,
            &[
                format!("{name}.part1.rar"),
                format!("{name}.part2.rar"),
                format!("{name}.part3.rar"),
                format!("{other}.part2.rar"),
                "增量.rar".into(),
            ],
        )
        .await;
        let file = "【科学社】CHAOS;CHILD.part3.rar";
        let export = json!({"messages":[{"id":402,"text":"","file_name":file},
            {"id":403,"text":name,"file_name":"【科学社】CHAOS;CHILD.part1.rar"},
            {"id":1739,"text":"已更新1.10版本","reply_to_message_id":1593}]});
        import_telegram_export(&env.state, "@vn_patch", &export)
            .await
            .unwrap();
        let Json(page) = list(
            State(env.state.clone()),
            Query(Page {
                q: Some(file.into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 1);
        let message = &page["items"][0];
        assert_eq!(message["external_id"], "402");
        assert_eq!(message["text"], "");
        assert_eq!(message["attachment_name"], file);
        assert_eq!(message["analysis"]["status"], "candidate");
        assert_eq!(message["analysis"]["candidates"][0]["line_no"], 3);
        let search = crate::tools::evidence::telegram_search(
            &env.state,
            &json!({"query":"CHILD.part3","channel":"@vn_patch"}),
        )
        .await;
        assert!(search.ok);
        assert_eq!(search.data["items"][0]["attachment_name"], file);
        assert_eq!(search.data["items"][0]["url"], "https://t.me/vn_patch/402");
        let conflict = catalog.match_message(
            other,
            None,
            &[],
            Some("【心愿屋汉化组】PURELY×CATION.part2.rar"),
        );
        assert_eq!(conflict["status"], "candidate");
        assert!(conflict["candidates"][0]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("附件标题或卷号待核对")));
        let mention = catalog.match_message(
            "注：本次错误打包了一个“增量.rar”的文件，直接删除即可",
            None,
            &[],
            Some("VN合集归档增量5.torrent"),
        );
        assert_eq!(mention["status"], "unmatched");
        assert_eq!(mention["total"], 0);
        assert_eq!(mention["candidates"], json!([]));
        assert!(mention["note"].as_str().unwrap().contains("种子分发"));
        assert_eq!(
            catalog.match_message("增量.rar", None, &[], Some("collection.TORRENT"))["total"],
            0
        );
        assert_eq!(
            catalog.match_message(name, None, &[], Some("single.torrent"))["status"],
            "candidate"
        );
    }

    #[test]
    fn work_numbers_do_not_imply_versions_or_override_the_byline() {
        let name = "[社][20000101]月之歌[v100][Windows][甲组&V1.2][20210101][CHS].rar";
        let catalog = Catalog {
            records: vec![Record {
                id: 1,
                name: name.into(),
                name_key: fold_width(name),
                stem: name.trim_end_matches(".rar").into(),
                stem_key: fold_width(name.trim_end_matches(".rar")),
                title: "月之歌".into(),
                volume: None,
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
            let analysis = catalog.match_message(text, None, &[], None);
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
                catalog.match_message(text, None, &[], None)["status"],
                "candidate"
            );
        }
        assert_eq!(
            catalog.match_message("[V1.2]", None, &[], None)["status"],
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
