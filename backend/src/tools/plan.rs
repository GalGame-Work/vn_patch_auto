// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 发布文案组合与结构化归档方案提交。
//!
//! `plan.submit` 是 Agent 唯一允许的数据库写入边界：
//! 事务内保存方案和工具日志。作品、项目、版本与归档在审核通过时才写入。
//! 模型自报的 confidence 只记录、不参与发布决策。

use super::{artifacts::safe_entry_path, matching, new_id, opt_str, ToolOutcome};
use crate::{
    models::{ArchivePlan, ClassificationPlan},
    net,
    state::AppState,
};
use serde_json::{json, Value};
use sqlx::{Row, Sqlite, Transaction};
use std::path::Path;

const ALLOWED_PATCH_TYPES: &[&str] = &["full_text", "interface", "partial", "integrated", "other"];
const MAX_ARCHIVES: usize = 20;
const MAX_EVIDENCE: usize = 50;

pub async fn compose(args: &Value) -> ToolOutcome {
    let work_title = match super::req_str(args, "work_title") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let source_url = match super::req_str(args, "source_url") {
        Ok(value) => value,
        Err(error) => return error,
    };
    if let Err(error) = net::validate_public_link(&source_url) {
        return ToolOutcome::fail("invalid_url", error);
    }
    let limited = crate::agent::review::compose_preview(
        &work_title,
        opt_str(args, "group_name").as_deref(),
        opt_str(args, "version").as_deref(),
        opt_str(args, "platform").as_deref(),
        opt_str(args, "language").as_deref(),
        opt_str(args, "applies_to").as_deref(),
        opt_str(args, "patch_type").as_deref(),
        opt_str(args, "summary").as_deref(),
        &source_url,
    );
    ToolOutcome::ok(json!({
        "text": limited,
        "chars": limited.chars().count(),
        "limit": 4096,
        "sent": false,
        "note": "这只是预览文本；实际发送必须经过人工审核和发布提交接口。",
    }))
}

pub async fn submit(
    state: &AppState,
    task_id: &str,
    run_id: &str,
    args: &Value,
    started: std::time::Instant,
) -> ToolOutcome {
    match submit_inner(state, task_id, run_id, args, started).await {
        Ok(value) => ToolOutcome::ok(value),
        Err(outcome) => outcome,
    }
}

async fn submit_inner(
    state: &AppState,
    task_id: &str,
    run_id: &str,
    args: &Value,
    started: std::time::Instant,
) -> Result<Value, ToolOutcome> {
    let mut plan: ArchivePlan = serde_json::from_value(args.clone()).map_err(|error| {
        ToolOutcome::fail("invalid_arguments", format!("归档方案结构无效：{error}"))
    })?;
    normalize_plan(&mut plan);
    validate_plan(&plan)?;

    // 读取证据，既用于溯源，也参与确定性分类信号检查。
    let mut evidence_content = String::new();
    let mut revisions = json!({});
    let anchor = sqlx::query_scalar::<_, String>("SELECT input_json FROM agent_tasks WHERE id=?")
        .bind(task_id)
        .fetch_one(&state.db)
        .await
        .map_err(db_error)?;
    let anchor: Value =
        serde_json::from_str(&anchor).map_err(|_| ToolOutcome::fail("db_error", "任务输入损坏"))?;
    for evidence_id in plan.evidence_ids.iter().take(MAX_EVIDENCE) {
        let row = sqlx::query("SELECT r.title,r.content,r.revision FROM evidence_revisions r JOIN evidence e ON r.evidence_id=e.id WHERE e.id=? AND r.revision=COALESCE(?,e.revision)")
            .bind(evidence_id).bind(if anchor["evidence_id"]==*evidence_id{anchor["revision"].as_i64()}else{None})
            .fetch_optional(&state.db)
            .await
            .map_err(|_| ToolOutcome::fail("db_error", "读取证据失败"))?
            .ok_or_else(|| {
                ToolOutcome::fail(
                    "evidence_not_found",
                    format!("证据 {evidence_id} 不存在；请先导入或检索来源记录"),
                )
            })?;
        revisions[evidence_id] = json!(row.get::<i64, _>("revision"));
        evidence_content.push_str(&row.get::<String, _>("title"));
        evidence_content.push('\n');
        evidence_content.push_str(&row.get::<String, _>("content"));
        evidence_content.push('\n');
    }
    if plan.evidence_ids.is_empty() {
        return Err(ToolOutcome::fail(
            "evidence_required",
            "至少需要一条证据记录来锚定来源；请先写入来源记录或使用 evidence.search 查找",
        ));
    }

    let entries: Vec<String> =
        plan.archives
            .iter()
            .flat_map(|archive| {
                archive.entries.iter().filter_map(|entry| {
                    entry.get("path").and_then(Value::as_str).map(str::to_owned)
                })
            })
            .collect();
    let signal_title = plan.project.canonical_name.clone();
    let signal_text = format!(
        "{}\n{}\n{}",
        plan.project.summary.clone().unwrap_or_default(),
        plan.notes.clone().unwrap_or_default(),
        evidence_content
    );
    let (ai_signals, body_signals, trial_signals, suggested_type) =
        matching::policy_signals(&signal_title, &signal_text, "", &entries);
    if !ai_signals.is_empty() {
        return Err(ToolOutcome::fail_details(
            "policy_violation",
            "来源文本显示这可能是纯 AI 翻译 / 机翻补丁，不符合 vn_patch 收录标准",
            false,
            json!({"signals": ai_signals, "suggested_patch_type": suggested_type}),
        ));
    }
    if !body_signals.is_empty() {
        return Err(ToolOutcome::fail_details(
            "policy_violation",
            "来源或归档条目显示可能包含游戏本体；补丁归档不得包含游戏本体",
            false,
            json!({"signals": body_signals}),
        ));
    }
    if !trial_signals.is_empty() {
        return Err(ToolOutcome::fail_details(
            "policy_violation",
            "来源显示可能是体验版 / 试玩版内容，不在收录范围",
            false,
            json!({"signals": trial_signals}),
        ));
    }

    // 归档文件必须先落在沙箱内，并校验哈希；未提供哈希时以实际文件为准。
    let mut hashes = std::collections::HashSet::new();
    for archive in &mut plan.archives {
        let path = state
            .sandbox
            .resolve_read(&archive.storage_path)
            .map_err(|error| {
                ToolOutcome::fail(
                    "invalid_archive_path",
                    format!("归档路径 {} 无效：{error}", archive.storage_path),
                )
            })?;
        if !path.is_file() {
            return Err(ToolOutcome::fail(
                "invalid_archive_path",
                format!("归档文件不存在：{}", archive.storage_path),
            ));
        }
        let actual_hash = file_sha256(&path)
            .map_err(|_| ToolOutcome::fail("archive_hash_failed", "无法计算归档文件 SHA-256"))?;
        if let Some(expected) = &archive.sha256 {
            if !expected.eq_ignore_ascii_case(&actual_hash) {
                return Err(ToolOutcome::fail_details(
                    "archive_hash_mismatch",
                    "声明的 SHA-256 与实际文件不一致",
                    false,
                    json!({"expected": expected, "actual": actual_hash, "path": archive.storage_path}),
                ));
            }
        }
        archive.size_bytes = std::fs::metadata(&path)
            .map_err(|_| ToolOutcome::fail("metadata_error", "读取文件大小失败"))?
            .len() as i64;
        if !hashes.insert(actual_hash.clone()) {
            return Err(ToolOutcome::fail("duplicate_archive", "方案内归档重复"));
        }
        archive.sha256 = Some(actual_hash);
    }
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM agent_tasks WHERE id=? AND run_id=? AND state='running')",
    )
    .bind(task_id)
    .bind(run_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if !valid {
        return Err(ToolOutcome::fail("task_not_running", "任务运行已结束"));
    }
    if let Some(row) = sqlx::query("SELECT id,plan_json FROM agent_reviews WHERE task_id=?")
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
    {
        let previous: Value = serde_json::from_str(row.get("plan_json"))
            .map_err(|_| ToolOutcome::fail("db_error", "审核方案损坏"))?;
        if previous["planned_plan"] == *args {
            return Ok(json!({"status":"submitted","review_id":row.get::<String,_>("id")}));
        }
        return Err(ToolOutcome::fail(
            "already_submitted",
            "本轮已提交方案，请结束任务",
        ));
    }
    for hash in hashes {
        let duplicate:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM archives WHERE sha256=? AND state!='rejected') OR EXISTS(SELECT 1 FROM agent_reviews r,json_each(r.plan_json,'$.normalized.archives') a WHERE r.state='pending' AND json_extract(a.value,'$.sha256')=?)").bind(&hash).bind(&hash).fetch_one(&mut *tx).await.map_err(db_error)?;
        if duplicate {
            return Err(ToolOutcome::fail(
                "duplicate_archive",
                "已存在相同内容的归档或审核方案",
            ));
        }
    }
    let snapshot = json!({"schema":"vn_patch_archive_plan/2","evidence_ids":plan.evidence_ids,"revisions":revisions,"planned_plan":args,"normalized":plan,"policy":{"checked":true,"auto_publish_eligible":false,"model_confidence":plan.confidence}});
    let review_id = new_id();
    sqlx::query("INSERT INTO agent_reviews(id,task_id,plan_json) VALUES (?,?,?)")
        .bind(&review_id)
        .bind(task_id)
        .bind(snapshot.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let result = json!({"status":"submitted","review_id":review_id});
    sqlx::query("UPDATE agent_tasks SET result_json=? WHERE id=?")
        .bind(result.to_string())
        .bind(task_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    crate::agent::journal::record_tool_call(
        &mut *tx,
        task_id,
        "plan.submit",
        args,
        &ToolOutcome::ok(result.clone()).as_value(),
        true,
        None,
        started.elapsed().as_millis() as u64,
        None,
    )
    .await
    .map_err(db_error)?;
    crate::agent::journal::append_event(
        &mut *tx,
        task_id,
        "tool",
        &json!({"tool":"plan.submit","ok":true,"review_id":review_id}),
    )
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(result)
}

fn db_error(error: sqlx::Error) -> ToolOutcome {
    tracing::error!(%error,"方案事务失败");
    ToolOutcome::fail("db_error", "方案事务失败")
}

pub async fn materialize(
    state: &AppState,
    tx: &mut Transaction<'_, Sqlite>,
    snapshot: &mut Value,
) -> Result<(), ToolOutcome> {
    let plan: ArchivePlan = serde_json::from_value(snapshot["normalized"].clone())
        .map_err(|_| ToolOutcome::fail("invalid_plan", "方案字段无效"))?;
    validate_plan(&plan)?;
    let plan = &plan;
    let work_id = upsert_work(tx, plan).await?;
    let release_id = match plan.version.release_vndb_id.as_deref() {
        Some(release_vndb_id) => Some(upsert_release(tx, &work_id, release_vndb_id, plan).await?),
        None => None,
    };
    let project_id = upsert_project(tx, &work_id, plan).await?;
    let version_id = upsert_version(tx, &project_id, release_id.as_deref(), plan).await?;

    let mut archive_ids = Vec::new();
    for archive in &plan.archives {
        let sha256 = archive
            .sha256
            .as_deref()
            .ok_or_else(|| ToolOutcome::fail("missing_hash", "方案缺少实测哈希"))?;
        let path = state
            .sandbox
            .resolve_read(&archive.storage_path)
            .map_err(|e| ToolOutcome::fail("invalid_path", e))?;
        if file_sha256(&path).map_err(|_| ToolOutcome::fail("hash_error", "无法重新核验文件"))?
            != sha256
        {
            return Err(ToolOutcome::fail("hash_error", "审核前文件已变化"));
        }
        let (file_name, size, storage_path, manifest, entries) = (
            &archive.file_name,
            archive.size_bytes,
            &archive.storage_path,
            &archive.manifest,
            &archive.entries,
        );
        let existing = sqlx::query(
            "SELECT a.id,v.id AS version_id,v.project_id FROM archives a JOIN patch_versions v ON v.id=a.patch_version_id WHERE a.sha256=? AND a.state!='rejected' LIMIT 1",
        )
        .bind(sha256)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| ToolOutcome::fail("db_error", "检查重复归档失败"))?;
        if let Some(row) = existing {
            let existing_version: String = row.get("version_id");
            let existing_project: String = row.get("project_id");
            if existing_project == project_id && existing_version == version_id {
                archive_ids.push(row.get::<String, _>("id"));
                continue;
            }
            return Err(ToolOutcome::fail_details(
                "duplicate_archive",
                "该归档内容已经存在，不能重复归档为另一个补丁版本",
                false,
                json!({
                    "sha256": sha256,
                    "existing_archive_id": row.get::<String, _>("id"),
                    "existing_project_id": existing_project,
                    "existing_version_id": existing_version,
                }),
            ));
        }
        let archive_id = new_id();
        sqlx::query(
            "INSERT INTO archives(id,patch_version_id,sha256,size_bytes,file_name,storage_path,manifest_json,state)
             VALUES (?,?,?,?,?,?,?,'pending_review')",
        )
        .bind(&archive_id)
        .bind(&version_id)
        .bind(sha256)
        .bind(size)
        .bind(file_name)
        .bind(storage_path)
        .bind(manifest.to_string())
        .execute(&mut **tx)
        .await
        .map_err(|_| ToolOutcome::fail("db_error", "写入归档记录失败"))?;
        for entry in entries.iter().take(5000) {
            let Some(path) = entry.get("path").and_then(Value::as_str) else {
                continue;
            };
            if !safe_entry_path(path) {
                continue;
            }
            let kind = if entry
                .get("is_dir")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "directory"
            } else if entry
                .get("is_symlink")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "symlink"
            } else {
                "file"
            };
            sqlx::query("INSERT INTO archive_files(id,archive_id,path,size_bytes,sha256,kind) VALUES (?,?,?,?,NULL,?)")
                .bind(new_id())
                .bind(&archive_id)
                .bind(path)
                .bind(entry.get("size").and_then(Value::as_i64).unwrap_or(0))
                .bind(kind)
                .execute(&mut **tx)
                .await
                .map_err(|_| ToolOutcome::fail("db_error", "写入归档文件清单失败"))?;
        }
        archive_ids.push(archive_id);
    }

    snapshot["work_id"] = json!(work_id);
    snapshot["release_id"] = json!(release_id);
    snapshot["project_id"] = json!(project_id);
    snapshot["version_id"] = json!(version_id);
    snapshot["archive_ids"] = json!(archive_ids);
    Ok(())
}

async fn upsert_work(
    tx: &mut Transaction<'_, Sqlite>,
    plan: &ArchivePlan,
) -> Result<String, ToolOutcome> {
    let mut work_id: Option<String> = None;
    if let Some(vndb_id) = plan.work.vndb_id.as_deref() {
        work_id = sqlx::query_scalar("SELECT id FROM works WHERE vndb_id=?")
            .bind(vndb_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| ToolOutcome::fail("db_error", "查询作品失败"))?;
    }
    let names: Vec<&str> = [
        plan.work.original_title.as_deref(),
        plan.work.chinese_title.as_deref(),
        plan.work.english_title.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|name| !name.trim().is_empty())
    .collect();
    for name in &names {
        if work_id.is_some() || plan.work.vndb_id.is_some() {
            break;
        }
        work_id = sqlx::query_scalar(
            "SELECT id FROM works WHERE lower(original_title)=lower(?) OR lower(chinese_title)=lower(?) OR lower(english_title)=lower(?) LIMIT 1",
        )
        .bind(name).bind(name).bind(name)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| ToolOutcome::fail("db_error", "匹配作品失败"))?;
    }
    let aliases = merge_aliases(&plan.work.aliases, &names);
    let aliases_json = serde_json::to_string(&aliases).unwrap_or_else(|_| "[]".into());
    match work_id {
        Some(id) => {
            sqlx::query(
                "UPDATE works SET original_title=COALESCE(?,original_title),chinese_title=COALESCE(?,chinese_title),
                 english_title=COALESCE(?,english_title),developer=COALESCE(?,developer),release_date=COALESCE(?,release_date),
                 cover_url=COALESCE(?,cover_url),vndb_id=COALESCE(?,vndb_id),aliases_json=?,
                 updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
            )
            .bind(&plan.work.original_title)
            .bind(&plan.work.chinese_title)
            .bind(&plan.work.english_title)
            .bind(&plan.work.developer)
            .bind(&plan.work.release_date)
            .bind(&plan.work.cover_url)
            .bind(&plan.work.vndb_id)
            .bind(&aliases_json)
            .bind(&id)
            .execute(&mut **tx)
            .await
            .map_err(|_| ToolOutcome::fail("db_error", "更新作品失败"))?;
            Ok(id)
        }
        None => {
            let id = new_id();
            sqlx::query(
                "INSERT INTO works(id,original_title,chinese_title,english_title,developer,release_date,cover_url,vndb_id,aliases_json)
                 VALUES (?,?,?,?,?,?,?,?,?)",
            )
            .bind(&id)
            .bind(&plan.work.original_title)
            .bind(&plan.work.chinese_title)
            .bind(&plan.work.english_title)
            .bind(&plan.work.developer)
            .bind(&plan.work.release_date)
            .bind(&plan.work.cover_url)
            .bind(&plan.work.vndb_id)
            .bind(&aliases_json)
            .execute(&mut **tx)
            .await
            .map_err(|_| ToolOutcome::fail("db_error", "创建作品失败"))?;
            Ok(id)
        }
    }
}

async fn upsert_release(
    tx: &mut Transaction<'_, Sqlite>,
    work_id: &str,
    release_vndb_id: &str,
    plan: &ArchivePlan,
) -> Result<String, ToolOutcome> {
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT id FROM releases WHERE vndb_release_id=? AND work_id=?",
    )
    .bind(release_vndb_id)
    .bind(work_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| ToolOutcome::fail("db_error", "查询发行版本失败"))?
    {
        return Ok(id);
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO releases(id,work_id,vndb_release_id,title,released,edition_kind) VALUES (?,?,?,?,?,'standard')",
    )
    .bind(&id)
    .bind(work_id)
    .bind(release_vndb_id)
    .bind(&plan.version.applies_to)
    .bind(&plan.work.release_date)
    .execute(&mut **tx)
    .await
    .map_err(|_| ToolOutcome::fail("db_error", "创建发行版本失败"))?;
    Ok(id)
}

async fn upsert_project(
    tx: &mut Transaction<'_, Sqlite>,
    work_id: &str,
    plan: &ArchivePlan,
) -> Result<String, ToolOutcome> {
    let existing = sqlx::query("SELECT id,status FROM patch_projects WHERE lower(canonical_name)=lower(?) AND work_id=? LIMIT 1")
        .bind(&plan.project.canonical_name)
        .bind(work_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| ToolOutcome::fail("db_error", "查询补丁项目失败"))?;
    if let Some(row) = existing {
        let id: String = row.get("id");
        let status: String = row.get("status");
        let next_status = if matches!(status.as_str(), "approved" | "archived") {
            status
        } else {
            "pending_review".to_owned()
        };
        sqlx::query(
            "UPDATE patch_projects SET group_name=COALESCE(?,group_name),patch_type=COALESCE(?,patch_type),summary=COALESCE(?,summary),status=?,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(&plan.project.group_name)
        .bind(&plan.project.patch_type)
        .bind(&plan.project.summary)
        .bind(&next_status)
        .bind(&id)
        .execute(&mut **tx)
        .await
        .map_err(|_| ToolOutcome::fail("db_error", "更新补丁项目失败"))?;
        return Ok(id);
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO patch_projects(id,work_id,canonical_name,group_name,patch_type,status,summary)
         VALUES (?,?,?,?,?,'pending_review',?)",
    )
    .bind(&id)
    .bind(work_id)
    .bind(&plan.project.canonical_name)
    .bind(&plan.project.group_name)
    .bind(&plan.project.patch_type)
    .bind(&plan.project.summary)
    .execute(&mut **tx)
    .await
    .map_err(|_| ToolOutcome::fail("db_error", "创建补丁项目失败"))?;
    Ok(id)
}

async fn upsert_version(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    release_id: Option<&str>,
    plan: &ArchivePlan,
) -> Result<String, ToolOutcome> {
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT id FROM patch_versions WHERE project_id=? AND content_hash=?",
    )
    .bind(project_id)
    .bind(&plan.version.content_hash)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| ToolOutcome::fail("db_error", "查询补丁版本失败"))?
    {
        return Err(ToolOutcome::fail(
            "duplicate_version",
            format!("版本已存在：{id}"),
        ));
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO patch_versions(id,project_id,version,applies_to,release_id,source_url,content_hash,evidence_id)
         VALUES (?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(&plan.version.version)
    .bind(&plan.version.applies_to)
    .bind(release_id)
    .bind(&plan.version.source_url)
    .bind(&plan.version.content_hash)
    .bind(plan.evidence_ids.first())
    .execute(&mut **tx)
    .await
    .map_err(|_| ToolOutcome::fail("db_error", "创建补丁版本失败"))?;
    Ok(id)
}

fn normalize_plan(plan: &mut ArchivePlan) {
    for value in [
        &mut plan.work.original_title,
        &mut plan.work.chinese_title,
        &mut plan.work.english_title,
        &mut plan.work.developer,
        &mut plan.work.release_date,
        &mut plan.work.cover_url,
        &mut plan.work.vndb_id,
    ] {
        *value = value
            .as_ref()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
    }
    plan.project.canonical_name = plan.project.canonical_name.trim().to_owned();
    plan.project.group_name = plan
        .project
        .group_name
        .as_ref()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    plan.project.patch_type = plan.project.patch_type.trim().to_ascii_lowercase();
    plan.project.summary = plan
        .project
        .summary
        .as_ref()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    plan.version.source_url = plan.version.source_url.trim().to_owned();
    plan.version.content_hash = plan.version.content_hash.trim().to_owned();
    for archive in &mut plan.archives {
        archive.file_name = archive.file_name.trim().to_owned();
        archive.storage_path = archive.storage_path.trim().to_owned();
        if let Some(hash) = &mut archive.sha256 {
            *hash = hash.trim().to_ascii_lowercase();
        }
    }
    plan.evidence_ids.retain(|id| !id.trim().is_empty());
    plan.evidence_ids.sort();
    plan.evidence_ids.dedup();
}

fn validate_plan(plan: &ArchivePlan) -> Result<(), ToolOutcome> {
    let classification: &ClassificationPlan = &plan.classification;
    if !classification.is_patch {
        return Err(ToolOutcome::fail(
            "policy_violation",
            "方案声明这不是补丁，未通过收录范围检查",
        ));
    }
    if !classification.excludes_game_body
        || !classification.excludes_trial
        || !classification.excludes_ai_only
    {
        return Err(ToolOutcome::fail(
            "policy_violation",
            "方案必须明确排除游戏本体、体验版和纯 AI 翻译补丁；未声明则不得归档",
        ));
    }
    if !ALLOWED_PATCH_TYPES.contains(&plan.project.patch_type.as_str()) {
        return Err(ToolOutcome::fail_details(
            "invalid_patch_type",
            "patch_type 不在允许范围内",
            false,
            json!({"allowed": ALLOWED_PATCH_TYPES}),
        ));
    }
    if plan.project.canonical_name.is_empty() {
        return Err(ToolOutcome::fail("invalid_arguments", "补丁项目名不能为空"));
    }
    if plan.project.canonical_name.chars().count() > 200
        || plan
            .project
            .summary
            .as_deref()
            .is_some_and(|text| text.chars().count() > 4000)
        || plan
            .project
            .group_name
            .as_deref()
            .is_some_and(|text| text.chars().count() > 120)
    {
        return Err(ToolOutcome::fail(
            "invalid_arguments",
            "项目名、汉化组或摘要超出长度限制",
        ));
    }
    if let Some(vndb_id) = &plan.work.vndb_id {
        if !crate::vndb::valid_id(vndb_id) {
            return Err(ToolOutcome::fail(
                "invalid_vndb_id",
                "VNDB 作品 ID 必须形如 v17",
            ));
        }
    }
    if let Some(cover_url) = &plan.work.cover_url {
        net::validate_public_link(cover_url)
            .map_err(|error| ToolOutcome::fail("invalid_url", format!("封面链接无效：{error}")))?;
    }
    if plan.work.original_title.is_none()
        && plan.work.chinese_title.is_none()
        && plan.work.english_title.is_none()
    {
        return Err(ToolOutcome::fail(
            "invalid_arguments",
            "作品至少需要一个原文名、中文名或英文名",
        ));
    }
    net::validate_public_link(&plan.version.source_url)
        .map_err(|error| ToolOutcome::fail("invalid_url", format!("来源链接无效：{error}")))?;
    if plan.version.content_hash.is_empty() || plan.version.content_hash.len() > 128 {
        return Err(ToolOutcome::fail(
            "invalid_arguments",
            "content_hash 长度必须在 1..=128 之间",
        ));
    }
    if plan
        .version
        .version
        .as_deref()
        .is_some_and(|v| v.chars().count() > 80)
        || plan
            .version
            .applies_to
            .as_deref()
            .is_some_and(|v| v.chars().count() > 200)
    {
        return Err(ToolOutcome::fail(
            "invalid_arguments",
            "版本号或适用版本过长",
        ));
    }
    if let Some(release_id) = &plan.version.release_vndb_id {
        if !release_id.starts_with('r') || !release_id[1..].chars().all(|c| c.is_ascii_digit()) {
            return Err(ToolOutcome::fail(
                "invalid_vndb_id",
                "VNDB 发行版本 ID 必须形如 r12345",
            ));
        }
    }
    if plan.evidence_ids.len() > MAX_EVIDENCE {
        return Err(ToolOutcome::fail("too_many_evidence", "证据超过上限"));
    }
    if plan.archives.len() > MAX_ARCHIVES {
        return Err(ToolOutcome::fail(
            "too_many_archives",
            format!("单个方案最多 {MAX_ARCHIVES} 个归档文件"),
        ));
    }
    for archive in &plan.archives {
        if archive.file_name.is_empty() || archive.file_name.chars().count() > 200 {
            return Err(ToolOutcome::fail("invalid_arguments", "归档文件名无效"));
        }
        if archive.storage_path.is_empty() || archive.storage_path.starts_with('/') {
            return Err(ToolOutcome::fail(
                "invalid_archive_path",
                "归档 storage_path 必须是沙箱内相对路径",
            ));
        }
        if archive
            .sha256
            .as_ref()
            .is_some_and(|hash| !super::is_sha256_hex(hash))
        {
            return Err(ToolOutcome::fail(
                "invalid_arguments",
                "归档 sha256 必须是 64 位十六进制",
            ));
        }
        for entry in &archive.entries {
            if let Some(path) = entry.get("path").and_then(Value::as_str) {
                if !safe_entry_path(path) {
                    return Err(ToolOutcome::fail_details(
                        "unsafe_archive_entry",
                        "归档条目包含不安全路径",
                        false,
                        json!({"entry": path}),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn merge_aliases(provided: &[String], names: &[&str]) -> Vec<String> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for alias in provided
        .iter()
        .map(String::as_str)
        .chain(names.iter().copied())
    {
        let trimmed = alias.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = crate::vndb::normalize(trimmed);
        if normalized.is_empty() || seen.contains(&normalized) {
            continue;
        }
        seen.push(normalized);
        out.push(trimmed.to_owned());
        if out.len() >= 40 {
            break;
        }
    }
    out
}

fn file_sha256(path: &Path) -> Result<String, std::io::Error> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn compose_generates_preview_without_sending() {
        let outcome = compose(&json!({
            "work_title": "示例作品",
            "version": "1.0",
            "source_url": "https://example.org/patch",
            "summary": "<不能注入>"
        }))
        .await;
        assert!(outcome.ok);
        assert_eq!(outcome.data["sent"], false);
        let text = outcome.data["text"].as_str().unwrap();
        assert!(text.contains("&lt;不能注入&gt;"));
        assert!(text.chars().count() <= 4096);
    }

    #[test]
    fn validation_rejects_missing_exclusions() {
        let mut plan: ArchivePlan = serde_json::from_value(json!({
            "evidence_ids": ["e1"],
            "work": {"original_title": "作品"},
            "project": {"canonical_name": "作品汉化", "patch_type": "full_text"},
            "version": {"source_url": "https://example.org/p", "content_hash": "abc"},
            "classification": {
                "is_patch": true,
                "excludes_game_body": true,
                "excludes_trial": true,
                "excludes_ai_only": false
            }
        }))
        .unwrap();
        normalize_plan(&mut plan);
        assert!(validate_plan(&plan).is_err());
    }
}
