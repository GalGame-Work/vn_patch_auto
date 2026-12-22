// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! VNDB 匹配、已有补丁检索、补丁分类与规范化命名。

use super::{opt_i64, opt_str, req_str, ToolOutcome};
use crate::{state::AppState, vndb};
use regex::Regex;
use serde_json::{json, Value};
use sqlx::Row;

pub async fn vndb_search(state: &AppState, args: &Value) -> ToolOutcome {
    let query = opt_str(args, "query").unwrap_or_default();
    let vndb_id = opt_str(args, "vndb_id");
    if query.is_empty() && vndb_id.is_none() {
        return ToolOutcome::fail("invalid_arguments", "需要 query 或 vndb_id");
    }
    let results = opt_i64(args, "results", 10, 1, 20) as usize;
    let candidates =
        match vndb::search_candidates(&state.http, &query, vndb_id.as_deref(), results).await {
            Ok(candidates) => candidates,
            Err(error) => {
                return ToolOutcome::fail_details(
                    "vndb_request_failed",
                    error,
                    true,
                    json!({"note": "VNDB 不可用时可保留人工确认字段，稍后重试"}),
                )
            }
        };
    let query_normalized = vndb::normalize(&query);
    let items = candidates
        .into_iter()
        .map(|game| {
            let titles = [&game.title, &game.title_jp]
                .into_iter()
                .filter_map(|value| value.as_ref())
                .collect::<Vec<_>>();
            let exact = titles
                .iter()
                .any(|title| vndb::normalize(title) == query_normalized)
                || game
                    .aliases
                    .iter()
                    .any(|alias| vndb::normalize(alias) == query_normalized);
            json!({
                "vndb_id": game.id,
                "title": game.title,
                "title_jp": game.title_jp,
                "aliases": game.aliases,
                "developer": game.developer,
                "released": game.released,
                "cover_url": game.image_url,
                "exact_match": exact,
            })
        })
        .collect::<Vec<_>>();
    ToolOutcome::ok(json!({
        "candidates": items,
        "query_normalized": query_normalized,
        "note": "精确匹配需要标题或别名规范化后完全相等；由 Agent 自行判断，提交时仍会校验 VNDB ID 格式。",
    }))
}

pub async fn vndb_releases(state: &AppState, args: &Value) -> ToolOutcome {
    let vndb_id = match req_str(args, "vndb_id") {
        Ok(value) => value,
        Err(error) => return error,
    };
    if !vndb::valid_id(&vndb_id) {
        return ToolOutcome::fail("invalid_vndb_id", "VNDB ID 必须形如 v17");
    }
    let results = opt_i64(args, "results", 20, 1, 50);
    match vndb::find_releases(&state.http, &vndb_id, results).await {
        Ok(releases) => ToolOutcome::ok(json!({
            "vndb_id": vndb_id,
            "releases": releases,
            "note": "trial / demo 发行版不进入补丁收录范围。",
        })),
        Err(error) => ToolOutcome::fail_details("vndb_request_failed", error, true, Value::Null),
    }
}

pub async fn patches_search(state: &AppState, args: &Value) -> ToolOutcome {
    let limit = opt_i64(args, "limit", 20, 1, 50);
    let query = opt_str(args, "query");
    let sha256 = opt_str(args, "sha256");
    let mut sql = String::from(
        "SELECT p.id AS project_id,p.canonical_name,p.group_name,p.patch_type,p.status,
                w.id AS work_id,w.vndb_id,w.chinese_title,w.original_title,w.english_title,
                (SELECT count(*) FROM patch_versions v WHERE v.project_id=p.id) AS version_count,
                (SELECT count(*) FROM patch_versions v JOIN archives a ON a.patch_version_id=v.id WHERE v.project_id=p.id) AS archive_count
         FROM patch_projects p LEFT JOIN works w ON w.id=p.work_id WHERE 1=1",
    );
    if query.is_some() {
        sql.push_str(" AND (p.canonical_name LIKE ? COLLATE NOCASE OR p.group_name LIKE ? COLLATE NOCASE OR w.chinese_title LIKE ? COLLATE NOCASE OR w.original_title LIKE ? COLLATE NOCASE OR w.english_title LIKE ? COLLATE NOCASE)");
    }
    if sha256.is_some() {
        sql.push_str(" AND p.id IN (SELECT v.project_id FROM patch_versions v JOIN archives a ON a.patch_version_id=v.id WHERE a.sha256=?)");
    }
    sql.push_str(" ORDER BY p.updated_at DESC LIMIT ?");
    let mut builder = sqlx::query(&sql);
    if let Some(query) = &query {
        let pattern = format!("%{}%", query);
        builder = builder
            .bind(pattern.clone())
            .bind(pattern.clone())
            .bind(pattern.clone())
            .bind(pattern.clone())
            .bind(pattern);
    }
    if let Some(sha256) = &sha256 {
        builder = builder.bind(sha256);
    }
    let rows = match builder.bind(limit).fetch_all(&state.db).await {
        Ok(rows) => rows,
        Err(_) => return ToolOutcome::fail("db_error", "检索已有补丁失败"),
    };
    let items: Vec<_> = rows
        .iter()
        .map(|row| {
            json!({
                "project_id": row.get::<String, _>("project_id"),
                "canonical_name": row.get::<String, _>("canonical_name"),
                "group_name": row.get::<Option<String>, _>("group_name"),
                "patch_type": row.get::<Option<String>, _>("patch_type"),
                "status": row.get::<String, _>("status"),
                "work_id": row.get::<Option<String>, _>("work_id"),
                "vndb_id": row.get::<Option<String>, _>("vndb_id"),
                "work_title": row.get::<Option<String>, _>("chinese_title")
                    .or(row.get::<Option<String>, _>("original_title"))
                    .or(row.get::<Option<String>, _>("english_title")),
                "version_count": row.get::<i64, _>("version_count"),
                "archive_count": row.get::<i64, _>("archive_count"),
            })
        })
        .collect();
    ToolOutcome::ok(json!({"items": items}))
}

const AI_ONLY_PATTERNS: &[&str] = &[
    "ai翻译",
    "ai 翻译",
    "ai汉化",
    "ai 汉化",
    "ai漢化",
    "机翻",
    "機器翻譯",
    "机器翻译",
    "机器翻译",
    "mtool",
    "mtrans",
    "gpt翻译",
    "gpt 翻译",
    "gpt-translated",
    "deepseek",
    "sakura",
    "galtransl",
    "ai-translated",
    "ai translated",
    "机翻补丁",
];
const GAME_BODY_PATTERNS: &[&str] = &[
    "游戏本体",
    "本体下载",
    "完整版游戏",
    "体验版",
    "体験版",
    "trial",
    "demo",
    "game body",
    "本体ファイル",
    "游戏安装包",
];
const TRIAL_PATTERNS: &[&str] = &["体验版", "体験版", "trial", "demo", "试玩版", "試玩版"];

/// 供 classify 与 plan.submit 共用的确定性信号检测。
pub fn policy_signals(
    title: &str,
    text: &str,
    readme: &str,
    entries: &[String],
) -> (Vec<String>, Vec<String>, Vec<String>, String) {
    let haystack = format!("{title}\n{text}\n{readme}").to_ascii_lowercase();
    let entry_haystack = entries.join("\n").to_ascii_lowercase();
    let ai_signals: Vec<String> = AI_ONLY_PATTERNS
        .iter()
        .filter(|pattern| positive_match(&haystack, pattern))
        .map(|pattern| (*pattern).to_owned())
        .collect();
    let trial_signals: Vec<String> = TRIAL_PATTERNS
        .iter()
        .filter(|pattern| positive_match(&haystack, pattern))
        .map(|pattern| (*pattern).to_owned())
        .collect();
    let mut game_body_signals: Vec<String> = GAME_BODY_PATTERNS
        .iter()
        .filter(|pattern| positive_match(&haystack, pattern))
        .map(|pattern| (*pattern).to_owned())
        .collect();
    if entry_haystack.contains("data.xp3") || entry_haystack.contains("game.exe") {
        game_body_signals.push("归档条目包含游戏本体文件".into());
    }
    let patch_type = if !ai_signals.is_empty() {
        "ai_translated"
    } else if haystack.contains("整合")
        || haystack.contains("集成")
        || haystack.contains("重制")
        || haystack.contains("重製")
    {
        "integrated"
    } else if haystack.contains("界面汉化")
        || haystack.contains("ui汉化")
        || haystack.contains("介面漢化")
    {
        "interface"
    } else if haystack.contains("全文本")
        || haystack.contains("完全汉化")
        || haystack.contains("完全翻譯")
    {
        "full_text"
    } else if haystack.contains("部分汉化") || haystack.contains("部分翻譯") {
        "partial"
    } else {
        "unknown"
    };
    (
        ai_signals,
        game_body_signals,
        trial_signals,
        patch_type.into(),
    )
}

/// 否定语境识别：来源常写“不含游戏本体”“不是体验版”“非 AI 翻译”。
/// 若否定词紧邻关键词之前，则不计为阳性信号。
fn positive_match(haystack: &str, pattern: &str) -> bool {
    const NEGATIONS: &[&str] = &[
        "不包含",
        "不含",
        "不带有",
        "不提供",
        "不包括",
        "没有",
        "无",
        "非",
        "并非",
        "不是",
        "排除",
        "去除",
        "删除",
        "移除",
        "無",
    ];
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(pattern) {
        let index = start + offset;
        let window: String = haystack[..index]
            .chars()
            .rev()
            .take(12)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let negated = NEGATIONS.iter().any(|negation| window.ends_with(negation));
        if !negated {
            return true;
        }
        start = index + pattern.len();
    }
    false
}

pub async fn classify(args: &Value) -> ToolOutcome {
    let title = opt_str(args, "title").unwrap_or_default();
    let text = opt_str(args, "text").unwrap_or_default();
    let readme = opt_str(args, "readme").unwrap_or_default();
    let entries: Vec<String> = args
        .get("entries")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let (ai_signals, game_body_signals, trial_signals, patch_type) =
        policy_signals(&title, &text, &readme, &entries);
    let version = Regex::new(r"(?i)(?:^|[\s\-_v])(v?\d+(?:\.\d+){1,3})")
        .ok()
        .and_then(|regex| regex.captures(&title))
        .and_then(|captures| captures.get(1))
        .map(|matched| matched.as_str().trim_start_matches(['v', 'V']).to_owned());
    ToolOutcome::ok(json!({
        "patch_type": patch_type,
        "version_hint": version,
        "signals": {
            "ai_only": ai_signals,
            "game_body": game_body_signals,
            "trial": trial_signals,
        },
        "suggested_exclusions": {
            "excludes_ai_only": !ai_signals.is_empty(),
            "excludes_game_body": !game_body_signals.is_empty(),
            "excludes_trial": !trial_signals.is_empty(),
        },
        "note": "这是确定性启发式信号，不是最终判断；Agent 需在 plan.submit 中明确声明收录范围。",
    }))
}

pub async fn name(args: &Value) -> ToolOutcome {
    let work_title = match req_str(args, "work_title") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let chinese_title = opt_str(args, "chinese_title").unwrap_or_default();
    let display_work = if chinese_title.is_empty() {
        work_title.clone()
    } else {
        format!("{chinese_title}（{work_title}）")
    };
    let group = opt_str(args, "group_name").unwrap_or_else(|| "未知汉化组".into());
    let patch_type = opt_str(args, "patch_type").unwrap_or_else(|| "汉化补丁".into());
    let version = opt_str(args, "version");
    let applies_to = opt_str(args, "applies_to");
    let type_label = match patch_type.as_str() {
        "full_text" => "全文本汉化补丁",
        "interface" => "界面汉化补丁",
        "partial" => "部分汉化补丁",
        "integrated" => "整合汉化补丁",
        "ai_translated" => "AI 汉化补丁",
        _ => "汉化补丁",
    };
    let version_part = version
        .as_ref()
        .map(|value| format!(" v{value}"))
        .unwrap_or_default();
    let display_name = format!("{display_work} {type_label}{version_part}");
    let raw_file = format!("暂存_[{group}] {display_work} {type_label}{version_part}");
    let file_name = sanitize_name(&raw_file);
    let mut warnings = Vec::new();
    if file_name.chars().count() >= 160 {
        warnings.push("文件名达到长度上限，建议缩短作品名或组名".into());
    }
    if let Some(applies) = &applies_to {
        if applies.contains("体验") || applies.to_ascii_lowercase().contains("trial") {
            warnings.push("适用版本疑似体验版，补丁收录范围可能不成立".into());
        }
    }
    let nas = nas_name(args);
    if nas.is_none() {
        warnings.push(
            "命名字段缺失、存在歧义或长度超限。file_name 仅供 ZIP 暂存，不得直接改原件或写入 NAS。"
                .into(),
        );
    }
    ToolOutcome::ok(json!({
        "display_name": display_name,
        "file_name": format!("{file_name}.zip"),
        "nas_file_name":nas,
        "plain_file_name": file_name,
        "convention": "[品牌][发售日]原题[v编号][平台][汉化组&V版本][汉化日][语言].partN.原格式（版本和分卷按证据选填）",
    }))
    .with_warnings(warnings)
}

fn nas_name(args: &Value) -> Option<String> {
    let field = |key: &str| {
        opt_str(args, key).filter(|s| !s.contains(['[', ']', '［', '］']) && sanitize_name(s) == *s)
    };
    let extension = field("format")?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "rar" | "zip" | "7z") {
        return None;
    }
    let mut credit = field("group_name")?;
    if let Some(v) = opt_str(args, "version") {
        credit.push_str(&format!("&V{}", v.trim_start_matches(['v', 'V'])));
    }
    let volume = match args.get("volume_no") {
        None => String::new(),
        Some(v) => format!(".part{}", v.as_u64().filter(|n| *n > 0)?),
    };
    let name = format!(
        "[{}][{}]{}[{}][{}][{}][{}][{}]{volume}.{extension}",
        field("brand")?,
        field("released")?,
        field("work_title")?,
        field("vndb_id")?,
        field("platform")?,
        credit,
        field("patch_date")?,
        field("language")?
    );
    let parsed = crate::archive_index::parser::parse(1, &name);
    (name.len() <= 255
        && sanitize_name(&name) == name
        && parsed.status == "parsed"
        && !parsed.fields.groups.is_empty()
        && parsed.fields.title == field("work_title"))
    .then_some(name)
}

fn sanitize_name(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            '\0'..='\u{1f}' => {}
            _ => out.push(ch),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn classify_detects_ai_and_trial() {
        let outcome = classify(&json!({
            "title": "机翻补丁 v1.2 体验版",
            "text": "AI 翻译，包含游戏本体"
        }))
        .await;
        assert!(outcome.ok);
        assert_eq!(outcome.data["patch_type"], "ai_translated");
        assert!(outcome.data["suggested_exclusions"]["excludes_trial"]
            .as_bool()
            .unwrap());
    }

    #[tokio::test]
    async fn naming_is_safe_and_stable() {
        let outcome = name(&json!({
            "work_title": "红之轨迹",
            "chinese_title": "红之轨迹",
            "group_name": "示例组/测试",
            "patch_type": "full_text",
            "version": "1.0"
        }))
        .await;
        assert!(outcome.ok);
        let file = outcome.data["file_name"].as_str().unwrap();
        assert!(file.ends_with(".zip"));
        assert!(!file.contains('/'));
        assert!(file.contains("示例组_测试"));
        assert!(outcome.data["nas_file_name"].is_null());
        let full=name(&json!({"brand":"品牌","released":"20010203","work_title":"原題","vndb_id":"v1&v2","platform":"Windows&Mac","group_name":"甲组×乙组","version":"1.0","patch_date":"20250203","language":"CHS&CHT","volume_no":2,"format":"rar"})).await;
        assert_eq!(
            full.data["nas_file_name"],
            "[品牌][20010203]原題[v1&v2][Windows&Mac][甲组×乙组&V1.0][20250203][CHS&CHT].part2.rar"
        );
    }
}
