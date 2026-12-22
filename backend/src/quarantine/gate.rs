// SPDX-License-Identifier: MPL-2.0
//! Only immutable, task-local measurements can become formal archives.
use super::storage::Object;
use crate::{models::ArchiveEntryPlan, state::AppState};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sqlx::{Row, SqliteConnection};
use std::collections::HashSet;

pub async fn check(
    s: &AppState,
    db: &mut SqliteConnection,
    task: &str,
    archives: &mut [ArchiveEntryPlan],
) -> Result<Vec<String>> {
    ensure!(!archives.is_empty(), "没有已核验原件，仅可人工调查");
    let mut submitted = HashSet::new();
    let mut groups = HashSet::new();
    let mut expected = HashSet::new();
    let mut paths = vec![];
    for a in archives {
        let row=sqlx::query("SELECT a.*,j.result FROM artifacts a JOIN artifact_jobs j ON a.analysis_id=j.id AND j.state='complete' AND j.operation='inspect' WHERE a.task_id=? AND a.storage_path=? AND a.depth=0").bind(task).bind(&a.storage_path).fetch_optional(&mut *db).await?.context("原件不属于当前任务或未完成分析")?;
        let analysis: String = row.get("analysis_id");
        let report: Value = serde_json::from_str(row.get("result"))?;
        ensure!(
            report["integrity"] == true
                && report["complete"] == true
                && report["analysis_id"] == analysis,
            "分析不完整，需要人工调查"
        );
        let o = Object::from_row(row)?;
        ensure!(
            submitted.insert(o.id.clone())
                && a.sha256.as_ref().is_none_or(|v| Some(v) == o.hash.as_ref()),
            "重复原件或哈希不符"
        );
        a.sha256 = o.hash;
        a.size_bytes = o.size as i64;
        a.file_name = o.name;
        a.manifest = report.clone();
        a.entries.clear();
        a.manifest["artifact_id"] = Value::String(o.id);
        if !groups.insert(analysis.clone()) {
            continue;
        }
        let mut count = 0;
        let mut offset = 0;
        loop {
            let rows=sqlx::query("SELECT * FROM artifacts WHERE analysis_id=? AND task_id=? ORDER BY rowid LIMIT 200 OFFSET ?").bind(&analysis).bind(task).bind(offset).fetch_all(&mut *db).await?;
            if rows.is_empty() {
                break;
            }
            offset += rows.len() as i64;
            for row in rows {
                let o = Object::from_row(row)?;
                if o.depth == 0 {
                    expected.insert(o.id.clone());
                } else {
                    count += 1;
                    paths.push(o.name.clone());
                }
                if o.path.is_some() {
                    o.verify(s).await?;
                }
            }
        }
        ensure!(report["entry_count"] == count, "清单条数发生变化");
        let volumes: Vec<String> = serde_json::from_value(report["volumes"].clone())?;
        ensure!(
            !volumes.is_empty() && volumes.iter().all(|v| expected.contains(v)),
            "原始分卷记录发生变化"
        );
    }
    ensure!(expected == submitted, "必须提交整组分卷");
    for id in groups {
        let blocked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM artifacts a WHERE a.analysis_id=? AND (
            a.review IN ('hold','reject') OR (a.storage_path IS NOT NULL AND (
                a.permission='none' OR a.requested=0 OR EXISTS(
                    SELECT 1 FROM artifacts b WHERE b.task_id=a.task_id AND b.sha256=a.sha256 AND b.review IN ('hold','reject')
                ) OR NOT EXISTS(
                    SELECT 1 FROM scan_jobs j JOIN scan_reports r ON j.report_id=r.id WHERE j.provider='vt'
                    AND j.state='done' AND j.sha256=a.sha256 AND r.provider=j.provider AND r.sha256=a.sha256
                    AND r.verdict='no_detection' AND r.expires>unixepoch() AND json_extract(r.raw,'$.sha256')=a.sha256
                )
            ))))").bind(id).fetch_one(&mut *db).await?;
        ensure!(!blocked, "扫描缺失、过期、异常或复核阻止放行，仅可人工调查");
    }
    Ok(paths)
}

pub async fn publish(
    s: &AppState,
    db: &mut SqliteConnection,
    version: &str,
    first: Option<&str>,
) -> Result<()> {
    let row=sqlx::query("SELECT task_id,plan_json FROM agent_reviews WHERE state='approved' AND json_extract(plan_json,'$.version_id')=? AND json_extract(plan_json,'$.schema')='vn_patch_archive_plan/3'").bind(version).fetch_optional(&mut *db).await?.context("旧版审核缺少文件证据，禁止发布")?;
    let snap: Value = serde_json::from_str(row.get("plan_json"))?;
    let mut archives: Vec<ArchiveEntryPlan> =
        serde_json::from_value(snap["normalized"]["archives"].clone())?;
    let ids: Vec<String> = serde_json::from_value(snap["archive_ids"].clone())?;
    ensure!(
        first.is_some() && first == ids.first().map(String::as_str) && ids.len() == archives.len(),
        "发布归档不完整"
    );
    check(s, db, row.get("task_id"), &mut archives).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM archives WHERE patch_version_id=? AND state!='rejected'",
    )
    .bind(version)
    .fetch_one(&mut *db)
    .await?;
    ensure!(count == ids.len() as i64, "版本归档已变化");
    for (id, a) in ids.iter().zip(archives) {
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM archives WHERE id=? AND patch_version_id=? AND artifact_id=? AND storage_path=? AND sha256=? AND state='approved')").bind(id).bind(version).bind(a.manifest["artifact_id"].as_str()).bind(a.storage_path).bind(a.sha256).fetch_one(&mut *db).await?;
        ensure!(ok, "归档缺失或状态不允许发布");
    }
    Ok(())
}
