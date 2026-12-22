// SPDX-License-Identifier: MPL-2.0
//! One durable, rate-limited workflow per provider and measured digest.
use super::storage::Object;
use crate::{agent::journal, state::AppState};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{
    multipart::{Form, Part},
    Client, Url,
};
use serde_json::{json, Value};
use sqlx::Row;
use std::time::Duration;
use tokio_util::io::ReaderStream;

const BASE: &str = "https://www.virustotal.com/api/v3";
const LARGE: u64 = 32_000_000;
const MAX: u64 = 650_000_000;
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub async fn status(s: &AppState, id: &str) -> Result<String> {
    Ok(sqlx::query_scalar("SELECT CASE WHEN a.sha256 IS NULL THEN 'directory'
        WHEN a.requested=1 AND a.permission='none' THEN 'authorization_required'
        WHEN a.permission='none' THEN 'not_scanned'
        WHEN j.state='done' AND r.expires<=unixepoch() THEN 'expired'
        WHEN j.state='done' THEN coalesce(r.verdict,'invalid_response')
        WHEN j.state IS NOT NULL THEN j.state WHEN a.requested=1 THEN 'unconfigured' ELSE 'not_scanned' END
        FROM artifacts a LEFT JOIN scan_jobs j ON j.provider='vt' AND j.sha256=a.sha256
        LEFT JOIN scan_reports r ON r.id=j.report_id AND r.sha256=a.sha256 AND r.provider=j.provider WHERE a.id=?")
        .bind(id).fetch_one(&s.db).await?)
}
pub async fn report(s: &AppState, id: &str, admin: bool) -> Result<Value> {
    let mut data = json!({"state":status(s,id).await?,"provider":"virustotal","configured":s.cfg.vt_key.is_some()});
    if let Some(r)=sqlx::query("SELECT j.*,r.raw,r.expires,r.created_at FROM scan_jobs j JOIN artifacts a ON a.sha256=j.sha256 LEFT JOIN scan_reports r ON j.report_id=r.id AND r.sha256=a.sha256 AND r.provider=j.provider WHERE j.provider='vt' AND a.id=? AND a.permission!='none'").bind(id).fetch_optional(&s.db).await? {
        data["sha256"]=json!(r.get::<String,_>("sha256"));data["stage"]=json!(r.get::<String,_>("stage"));data["attempts"]=json!(r.get::<i64,_>("attempts"));data["error"]=json!(r.get::<Option<String>,_>("error"));data["next_at"]=json!(r.get::<i64,_>("next_at"));data["analysis_id"]=json!(r.get::<Option<String>,_>("analysis_id"));
        if let Some(raw)=r.get::<Option<&str>,_>("raw"){
            let mut evidence:Value=serde_json::from_str(raw)?;
            if !admin {if let Some(map)=evidence["engines"].as_object_mut(){map.retain(|_,v|matches!(v["category"].as_str(),Some("suspicious"|"malicious")));}}
            data["evidence"]=evidence;data["expires"]=json!(r.get::<i64,_>("expires"));data["received"]=json!(r.get::<i64,_>("created_at"));
        }
    }
    Ok(data)
}

// Validate inside the same write transaction as the grant or its consumption.
// An uninspected container might still hide credentials or other private data.
async fn public_allowed(db: &mut sqlx::SqliteConnection, id: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM artifacts a JOIN artifact_jobs j ON j.id=a.analysis_id
         WHERE a.id=? AND a.size_bytes<=? AND j.task_id=a.task_id AND j.operation='inspect'
         AND j.state='complete' AND json_extract(j.result,'$.integrity')=1
         AND json_extract(j.result,'$.complete')=1 AND NOT EXISTS(
           SELECT 1 FROM artifacts b WHERE b.analysis_id=a.analysis_id
           AND json_extract(b.metadata,'$.sensitive')=1))",
    )
    .bind(id)
    .bind(MAX as i64)
    .fetch_one(db)
    .await?)
}

pub async fn decide(s: &AppState, id: &str, v: &Value) -> Result<Value> {
    let action = v["action"].as_str().context("操作缺失")?;
    if action == "retry" {
        return request(s, id, None).await;
    }
    let mut tx = s.db.begin_with("BEGIN IMMEDIATE").await?;
    let (task, hash): (String, String) =
        sqlx::query_as("SELECT task_id,sha256 FROM artifacts WHERE id=? AND sha256 IS NOT NULL")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    ensure!(v["sha256"] == hash, "请核对操作对象的实测哈希");
    let reason = v["reason"].as_str().unwrap_or_default().trim();
    ensure!(!reason.is_empty() && reason.len() <= 1024, "请填写原因");
    match action {
        "hash" | "public" | "none" => {
            ensure!(
                action != "public" || v["confirm_public_upload"] == true,
                "必须单独确认公开上传"
            );
            if action == "public" {
                ensure!(s.cfg.vt_key.is_some(), "未配置扫描服务");
                ensure!(
                    public_allowed(&mut tx, id).await?,
                    "分析不完整、超限或含疑似凭据，禁止公开送检"
                );
            }
            sqlx::query("UPDATE artifacts SET permission=?,requested=0 WHERE id=?")
                .bind(action)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE scan_jobs SET state='revoked' WHERE artifact_id=? AND state IN ('queued','retry','polling')").bind(id).execute(&mut *tx).await?;
        }
        "hold" | "reject" | "reviewed" => {
            sqlx::query("UPDATE artifacts SET review=? WHERE id=?")
                .bind(action)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        _ => bail!("无效的复核操作"),
    }
    journal::append_event(
        &mut *tx,
        &task,
        "scan_decision",
        &json!({"id":id,"sha256":hash,"action":action,"reason":reason,"actor":"admin"}),
    )
    .await?;
    tx.commit().await?;
    if matches!(action, "hash" | "public") {
        request(s, id, None).await
    } else {
        report(s, id, true).await
    }
}
pub async fn request(s: &AppState, id: &str, run: Option<&str>) -> Result<Value> {
    let mut tx = s.db.begin_with("BEGIN IMMEDIATE").await?;
    let (task,hash,permission):(String,String,String)=sqlx::query_as("UPDATE artifacts SET requested=1 WHERE id=? AND sha256 IS NOT NULL AND (? IS NULL OR EXISTS(SELECT 1 FROM agent_tasks WHERE id=artifacts.task_id AND run_id=? AND state='running')) RETURNING task_id,sha256,permission").bind(id).bind(run).bind(run).fetch_one(&mut *tx).await?;
    if s.cfg.vt_key.is_some() && permission != "none" {
        sqlx::query("INSERT INTO scan_jobs(provider,sha256,artifact_id,state,stage) VALUES('vt',?,?,'queued','lookup') ON CONFLICT(provider,sha256) DO UPDATE SET state='queued',stage='lookup',artifact_id=excluded.artifact_id,analysis_id=NULL,next_at=0,attempts=0,error=NULL,updated_at=unixepoch() WHERE state NOT IN ('running','queued','polling','retry') AND (state!='done' OR NOT EXISTS(SELECT 1 FROM scan_reports WHERE id=scan_jobs.report_id AND expires>unixepoch()))").bind(&hash).bind(id).execute(&mut *tx).await?;
    }
    journal::append_event(
        &mut *tx,
        &task,
        "scan_requested",
        &json!({"id":id,"permission":permission,"actor":if run.is_some(){"agent"}else{"admin"}}),
    )
    .await?;
    tx.commit().await?;
    report(s, id, false).await
}

struct Work {
    object: Object,
    task: String,
    hash: String,
    stage: String,
    analysis: Option<String>,
    attempts: i64,
}
enum Outcome {
    Quota,
    Report(Value),
    Next(&'static str, Option<String>),
    Stop(&'static str),
    Retry(i64),
}
#[async_trait::async_trait]
trait Provider: Send + Sync {
    async fn perform(
        &self,
        s: &AppState,
        w: &Work,
        file: std::fs::File,
        public: bool,
    ) -> Result<Outcome>;
}
struct VirusTotal {
    client: Client,
    base: String,
}
impl VirusTotal {
    async fn call(
        &self,
        s: &AppState,
        url: &str,
        upload: Option<(std::fs::File, u64)>,
    ) -> Result<(u16, Value)> {
        let req = if let Some((f, n)) = upload {
            let part = Part::stream_with_length(
                reqwest::Body::wrap_stream(ReaderStream::new(tokio::fs::File::from_std(f))),
                n,
            )
            .file_name("sample.bin");
            self.client
                .post(url)
                .multipart(Form::new().part("file", part))
        } else {
            self.client.get(url)
        };
        let mut res = req
            .header("x-apikey", s.cfg.vt_key.as_deref().context("未配置")?)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("VT 连接失败"))?;
        let status = res.status().as_u16();
        if status != 200 {
            return Ok((
                status,
                json!(res
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()?.parse::<i64>().ok())
                    .unwrap_or(60)
                    .clamp(60, 86400)),
            ));
        }
        let mut data = Vec::new();
        while let Some(chunk) = res.chunk().await? {
            ensure!(data.len() + chunk.len() <= 4 << 20);
            data.extend_from_slice(&chunk);
        }
        Ok((status, serde_json::from_slice(&data)?))
    }
}
fn checked_upload(input: &str) -> Result<Url> {
    let url = Url::parse(input)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("www.virustotal.com")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path().starts_with("/api/v3/")
            && url.fragment().is_none()
    );
    Ok(url)
}
#[async_trait::async_trait]
impl Provider for VirusTotal {
    async fn perform(
        &self,
        s: &AppState,
        w: &Work,
        file: std::fs::File,
        public: bool,
    ) -> Result<Outcome> {
        let base = &self.base;
        let (code, v) = match w.stage.as_str() {
            "lookup" | "final" => {
                self.call(s, &format!("{base}/files/{}", w.hash), None)
                    .await?
            }
            "poll" => {
                self.call(
                    s,
                    &format!(
                        "{base}/analyses/{}",
                        w.analysis.as_deref().context("分析编号缺失")?
                    ),
                    None,
                )
                .await?
            }
            "upload" if public && w.object.size <= MAX => {
                let url = if w.object.size > LARGE {
                    let (code, v) = self
                        .call(s, &format!("{base}/files/upload_url"), None)
                        .await?;
                    if code != 200 {
                        return Ok(http_error(code, &v));
                    }
                    let url = checked_upload(v["data"].as_str().context("缺少上传地址")?)?;
                    if !reserve(s, 1).await? {
                        return Ok(Outcome::Quota);
                    }
                    url.to_string()
                } else {
                    format!("{base}/files")
                };
                if !authorized(s, w, true).await? {
                    return Ok(Outcome::Stop("revoked"));
                }
                // Public upload is a one-shot grant. A crash must not replay an ambiguous POST.
                let mut tx = s.db.begin_with("BEGIN IMMEDIATE").await?;
                if !public_allowed(&mut tx, &w.object.id).await? {
                    return Ok(Outcome::Stop("upload_denied"));
                }
                let changed=sqlx::query("UPDATE artifacts SET permission='hash' WHERE id=? AND sha256=? AND permission='public' AND requested=1
                    AND EXISTS(SELECT 1 FROM agent_tasks t WHERE t.id=artifacts.task_id AND t.state NOT IN ('cancelled','rejected'))")
                    .bind(&w.object.id).bind(&w.hash).execute(&mut *tx).await?;
                if changed.rows_affected() != 1 {
                    return Ok(Outcome::Stop("revoked"));
                }
                journal::append_event(&mut *tx, &w.task,"scan_upload_authorized", &json!({"id":w.object.id,"sha256":w.hash,"bytes":w.object.size,"consumed":true})).await?;
                tx.commit().await?;
                self.call(s, &url, Some((file, w.object.size))).await?
            }
            _ => return Ok(Outcome::Stop("upload_denied")),
        };
        if code == 404 && w.stage == "lookup" {
            return Ok(if !public {
                Outcome::Stop("unknown_hash")
            } else if w.object.size > MAX {
                Outcome::Stop("oversize")
            } else {
                Outcome::Next("upload", None)
            });
        }
        if code == 404 && w.stage == "final" {
            return Ok(Outcome::Retry(30));
        }
        if code != 200 {
            return Ok(http_error(code, &v));
        }
        let data = &v["data"];
        match w.stage.as_str() {
            "upload" => {
                let id = data["id"].as_str().context("错误的分析编号")?;
                ensure!(
                    data["type"] == "analysis"
                        && !id.is_empty()
                        && id.len() < 512
                        && id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_=".contains(&c))
                );
                Ok(Outcome::Next("poll", Some(id.into())))
            }
            "poll" => {
                ensure!(
                    data["type"] == "analysis"
                        && data["id"] == w.analysis.as_deref().unwrap_or_default()
                );
                match data["attributes"]["status"].as_str() {
                    Some("completed") => {
                        ensure!(v["meta"]["file_info"]["sha256"] == w.hash);
                        Ok(Outcome::Next("final", None))
                    }
                    Some("queued" | "in-progress") => Ok(Outcome::Next("poll", None)),
                    _ => Ok(Outcome::Stop("invalid_response")),
                }
            }
            _ => Ok(Outcome::Report(v)),
        }
    }
}
fn http_error(code: u16, v: &Value) -> Outcome {
    match code {
        429 => Outcome::Retry(v.as_i64().unwrap_or(60)),
        500..=599 => Outcome::Retry(60),
        401 | 403 => Outcome::Stop("access_denied"),
        _ => Outcome::Stop("http_error"),
    }
}

fn evaluate(data: &Value, hash: &str, ttl: i64) -> Result<(&'static str, Value, i64)> {
    let d = &data["data"];
    let a = &d["attributes"];
    ensure!(
        d["type"] == "file" && d["id"] == hash && a["sha256"] == hash,
        "报告哈希不符"
    );
    let date = a["last_analysis_date"].as_i64().context("缺检测日期")?;
    ensure!(date <= now() + 60 && date > 0);
    let engines = a["last_analysis_results"].as_object().context("缺引擎")?;
    let stats = a["last_analysis_stats"].as_object().context("缺统计")?;
    let mut counts = std::collections::BTreeMap::new();
    let mut suspicious = false;
    let mut partial = engines.is_empty();
    for (key, e) in engines {
        let category = e["category"].as_str().context("缺引擎分类")?;
        *counts.entry(category).or_insert(0_u64) += 1;
        if key.is_empty() || e["engine_name"].as_str().is_none_or(str::is_empty) {
            partial = true;
        }
        match category {
            "malicious" | "suspicious" => suspicious = true,
            "harmless" | "undetected" if e.get("result").is_some_and(Value::is_null) => (),
            _ => partial = true,
        }
    }
    if !stats
        .iter()
        .all(|(k, v)| v.as_u64() == Some(*counts.get(k.as_str()).unwrap_or(&0)))
        || !counts.keys().all(|k| stats.contains_key(*k))
    {
        partial = true;
    }
    let verdict = if suspicious
        || a["reputation"].as_i64().is_some_and(|v| v < 0)
        || a["popular_threat_classification"]["suggested_threat_label"].is_string()
    {
        "investigate"
    } else if partial {
        "partial"
    } else {
        "no_detection"
    };
    Ok((
        verdict,
        json!({"sha256":hash,"analysis_date":date,"stats":stats,"engines":engines,"reputation":a["reputation"],"classification":a["popular_threat_classification"],"link":format!("https://www.virustotal.com/gui/file/{hash}")}),
        date + ttl,
    ))
}
async fn reserve(s: &AppState, n: i64) -> Result<bool> {
    let mut tx = s.db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("DELETE FROM scan_requests WHERE requested_at<=unixepoch()-86400")
        .execute(&mut *tx)
        .await?;
    let (day, minute): (i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER(WHERE requested_at>unixepoch()-60) FROM scan_requests",
    )
    .fetch_one(&mut *tx)
    .await?;
    if day + n > 500 || minute + n > 4 {
        return Ok(false);
    }
    sqlx::query("INSERT INTO scan_requests DEFAULT VALUES")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}
async fn authorized(s: &AppState, w: &Work, upload: bool) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM artifacts a JOIN agent_tasks t ON t.id=a.task_id WHERE a.id=? AND a.sha256=? AND a.requested=1 AND t.state NOT IN ('cancelled','rejected') AND (a.permission='public' OR (?=0 AND a.permission='hash')))").bind(&w.object.id).bind(&w.hash).bind(upload).fetch_one(&s.db).await?)
}
async fn step(s: &AppState, provider: &dyn Provider) -> Result<()> {
    let Some(row)=sqlx::query("UPDATE scan_jobs SET state='running',updated_at=unixepoch() WHERE rowid=(SELECT rowid FROM scan_jobs WHERE provider='vt' AND state IN ('queued','retry','polling') AND next_at<=unixepoch() ORDER BY next_at,updated_at LIMIT 1) RETURNING *").fetch_optional(&s.db).await? else{return Ok(())};
    let hash: String = row.get("sha256");
    let id: String = row.get("artifact_id");
    let task: String = sqlx::query_scalar("SELECT task_id FROM artifacts WHERE id=?")
        .bind(&id)
        .fetch_one(&s.db)
        .await?;
    let w = Work {
        object: Object::find(s, &task, &id).await?,
        task,
        hash,
        stage: row.get("stage"),
        analysis: row.get("analysis_id"),
        attempts: row.get("attempts"),
    };
    let attempt = async {
        if !authorized(s, &w, false).await? {
            return Ok(Outcome::Stop("revoked"));
        }
        let Ok(f) = w.object.verify(s).await else {
            return Ok(Outcome::Stop("invalidated"));
        };
        if !reserve(
            s,
            if w.stage == "upload" && w.object.size > LARGE {
                2
            } else {
                1
            },
        )
        .await?
        {
            return Ok(Outcome::Quota);
        }
        let public = authorized(s, &w, true).await?;
        if !public && !authorized(s, &w, false).await? {
            return Ok(Outcome::Stop("revoked"));
        }
        provider.perform(s, &w, f, public).await
    }
    .await;
    let mut tx = s.db.begin_with("BEGIN IMMEDIATE").await?;
    let mut stage = w.stage.as_str();
    let mut analysis = w.analysis.clone();
    let mut report_id = None;
    let mut delay = 0;
    let still_authorized:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM artifacts a JOIN agent_tasks t ON t.id=a.task_id WHERE a.id=? AND a.requested=1 AND a.permission!='none' AND t.state NOT IN ('cancelled','rejected'))").bind(&id).fetch_one(&mut *tx).await?;
    let outcome = if still_authorized {
        attempt.unwrap_or(Outcome::Retry(30))
    } else {
        Outcome::Stop("revoked")
    };
    let state = match outcome {
        Outcome::Quota => {
            sqlx::query("UPDATE scan_jobs SET state='retry',error='quota',next_at=unixepoch()+60 WHERE provider='vt' AND sha256=?").bind(&w.hash).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(());
        }
        Outcome::Report(v) => match evaluate(&v, &w.hash, s.cfg.vt_ttl) {
            Ok((verdict, raw, expires)) => {
                report_id=Some(sqlx::query("INSERT INTO scan_reports(provider,sha256,verdict,raw,expires) VALUES('vt',?,?,?,?)").bind(&w.hash).bind(verdict).bind(raw.to_string()).bind(expires).execute(&mut *tx).await?.last_insert_rowid());
                "done"
            }
            Err(_) => "invalid_response",
        },
        Outcome::Next(next, a) => {
            stage = next;
            analysis = a.or(analysis);
            delay = if next == "poll" { 20 } else { 0 };
            if w.attempts >= 60 {
                "timeout"
            } else {
                "polling"
            }
        }
        Outcome::Stop(reason) => reason,
        Outcome::Retry(_) if w.stage == "upload" => "upload_uncertain",
        Outcome::Retry(seconds) => {
            delay = seconds.max(1_i64 << w.attempts.min(10));
            if w.attempts >= 12 {
                "timeout"
            } else {
                "retry"
            }
        }
    };
    sqlx::query("UPDATE scan_jobs SET state=?,stage=?,analysis_id=?,attempts=attempts+1,next_at=unixepoch()+?,updated_at=unixepoch(),report_id=coalesce(?,report_id),error=? WHERE provider='vt' AND sha256=?").bind(state).bind(stage).bind(analysis).bind(delay).bind(report_id).bind((!matches!(state,"done"|"polling")).then_some(state)).bind(&w.hash).execute(&mut *tx).await?;
    journal::append_event(
        &mut *tx,
        &w.task,
        "scan_result",
        &json!({"id":id,"sha256":w.hash,"stage":w.stage,"state":state,"report":report_id}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
async fn recover(s: &AppState) -> Result<()> {
    sqlx::query("UPDATE scan_jobs SET state=CASE stage WHEN 'upload' THEN 'upload_uncertain' ELSE 'queued' END WHERE state='running'").execute(&s.db).await?;
    Ok(())
}
pub async fn start(s: AppState) -> Result<()> {
    recover(&s).await?;
    if s.cfg.vt_key.is_none() {
        return Ok(());
    }
    let vt = VirusTotal {
        base: BASE.into(),
        client: Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .build()?,
    };
    tokio::spawn(async move {
        loop {
            if step(&s, &vt).await.is_err() {
                tracing::warn!("扫描队列处理失败");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        quarantine::tests::{task, upload},
        state::test_support,
    };
    use axum::{routing::get, Json, Router};
    fn fixture(h: &str, category: &str) -> Value {
        json!({"data":{"type":"file","id":h,"attributes":{"sha256":h,"last_analysis_date":now(),"last_analysis_stats":{(category):1},"last_analysis_results":{"Demo":{"engine_name":"Demo","engine_update":"20260101","category":category,"result":null}}}}})
    }
    #[test]
    fn report_is_bound_to_identity_engines_and_date() {
        let h = "0".repeat(64);
        for (category, verdict) in [
            ("undetected", "no_detection"),
            ("malicious", "investigate"),
            ("suspicious", "investigate"),
            ("failure", "partial"),
            ("type-unsupported", "partial"),
            ("timeout", "partial"),
        ] {
            let data = fixture(&h, category);
            assert_eq!(evaluate(&data, &h, 100).unwrap().0, verdict);
            assert!(evaluate(&data, "wrong", 100).is_err());
        }
        let mut v = fixture(&h, "undetected");
        v["data"]["attributes"]["last_analysis_results"]["Demo"]
            .as_object_mut()
            .unwrap()
            .remove("result");
        assert_eq!(evaluate(&v, &h, 100).unwrap().0, "partial");
        let mut v = fixture(&h, "undetected");
        v["data"]["attributes"]["last_analysis_stats"]["malicious"] = json!(2);
        assert_eq!(evaluate(&v, &h, 100).unwrap().0, "partial");
        for url in [
            "http://www.virustotal.com/api/v3/files",
            "https://www.virustotal.com.invalid/api/v3/files",
            "https://example.org/a",
            "https://www.virustotal.com:444/api/v3/a",
        ] {
            assert!(checked_upload(url).is_err());
        }
        assert!(checked_upload("https://www.virustotal.com/api/v3/files/upload/one-time").is_ok());
        assert!(matches!(http_error(429, &json!(120)), Outcome::Retry(120)));
    }
    #[tokio::test]
    async fn mock_http_approval_cache_poll_restart_and_expiry() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let mut env = test_support::env(None).await;
        let s = &mut env.state;
        s.cfg.vt_key = Some("local-test".into());
        let t = task(s).await;
        let obj = upload(s, &t, "sample.dat", b"only synthetic".to_vec()).await;
        let id = obj["id"].as_str().unwrap();
        let hash = obj["sha256"].as_str().unwrap();
        let public = json!({"action":"public","sha256":hash,"confirm_public_upload":true,"reason":"fixture"});
        assert!(decide(s, id, &public).await.is_err());
        crate::quarantine::tests::inspect(s, &t, json!([id]), "")
            .await
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let h = hash.to_string();
        let poll = h.clone();
        let app=Router::new().route("/files/{hash}",get(move||async move {
            if counter.fetch_add(1,Ordering::SeqCst)<2 {(axum::http::StatusCode::NOT_FOUND,Json(json!({})))}else{(axum::http::StatusCode::OK,Json(fixture(&h,"undetected")))}
        })).route("/files",axum::routing::post(|body:axum::body::Bytes|async move{
            assert!(String::from_utf8_lossy(&body).contains("only synthetic"));Json(json!({"data":{"id":"a1","type":"analysis"}}))
        })).route("/analyses/a1",get(move||async move{Json(json!({"meta":{"file_info":{"sha256":poll}},"data":{"type":"analysis","id":"a1","attributes":{"status":"completed"}}}))}));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let vt = VirusTotal {
            base: format!("http://{}", listener.local_addr().unwrap()),
            client: s.http.clone(),
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        request(s, id, None).await.unwrap();
        step(s, &vt).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        for action in ["hash", "public"] {
            decide(s,id,&json!({"action":action,"sha256":hash,"confirm_public_upload":true,"reason":"fixture"})).await.unwrap();
            let (a, b) = tokio::join!(request(s, id, None), request(s, id, None));
            assert!(a.is_ok() && b.is_ok());
            step(s, &vt).await.unwrap();
            if action == "hash" {
                assert_eq!(status(s, id).await.unwrap(), "unknown_hash");
            }
        }
        step(s, &vt).await.unwrap();
        assert_eq!(report(s, id, true).await.unwrap()["stage"], "poll");
        sqlx::query("UPDATE scan_jobs SET state='running',next_at=0")
            .execute(&s.db)
            .await
            .unwrap();
        recover(s).await.unwrap();
        step(s, &vt).await.unwrap();
        assert!(!reserve(s, 1).await.unwrap());
        sqlx::query("DELETE FROM scan_requests")
            .execute(&s.db)
            .await
            .unwrap();
        step(s, &vt).await.unwrap();
        assert_eq!(status(s, id).await.unwrap(), "no_detection");
        request(s, id, None).await.unwrap();
        step(s, &vt).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        sqlx::query("UPDATE scan_reports SET expires=unixepoch()-1")
            .execute(&s.db)
            .await
            .unwrap();
        assert_eq!(status(s, id).await.unwrap(), "expired");
        request(s, id, None).await.unwrap();
        step(s, &vt).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        let other = task(s).await;
        let duplicate = upload(s, &other, "duplicate.bin", b"only synthetic".to_vec()).await;
        let other_id = duplicate["id"].as_str().unwrap();
        assert_eq!(status(s, other_id).await.unwrap(), "not_scanned");
        assert!(report(s, other_id, false).await.unwrap()["evidence"].is_null());
        decide(
            s,
            other_id,
            &json!({"action":"hash","sha256":hash,"reason":"consent"}),
        )
        .await
        .unwrap();
        assert_eq!(status(s, other_id).await.unwrap(), "no_detection");
        decide(
            s,
            id,
            &json!({"action":"none","sha256":hash,"reason":"revoke"}),
        )
        .await
        .unwrap();
        assert_eq!(status(s, id).await.unwrap(), "not_scanned");
        assert_eq!(status(s, other_id).await.unwrap(), "no_detection");
        let sensitive = upload(s, &other, "README.txt", b"password: private".to_vec()).await;
        assert!(decide(s,sensitive["id"].as_str().unwrap(),&json!({"action":"public","confirm_public_upload":true,"sha256":sensitive["sha256"],"reason":"sensitive"})).await.is_err());
        step(s, &vt).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        let audit: String =
            sqlx::query_scalar("SELECT group_concat(payload_json) FROM agent_events")
                .fetch_one(&s.db)
                .await
                .unwrap();
        assert!(!audit.contains("local-test"));
        server.abort();
    }
}
