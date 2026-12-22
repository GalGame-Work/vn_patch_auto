// SPDX-License-Identifier: MPL-2.0
use super::{
    scan,
    storage::{self, Object},
    volumes::volume,
};
use crate::{
    agent::journal,
    state::AppState,
    tools::{new_id, EvidenceRef, ToolOutcome},
};
use anyhow::{ensure, Context, Result};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use zeroize::Zeroizing;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/artifacts", get(list).post(task))
        .route("/artifacts/{id}", get(detail).post(decide))
        .route("/artifact-jobs", get(jobs).post(create))
        .route("/artifact-jobs/{id}/{action}", post(control))
        .route("/artifact-upload/{task}", post(upload))
        .route("/artifact-nas", get(nas))
}
type Response = Result<Json<Value>, (StatusCode, Json<Value>)>;
fn response(x: Result<Value>) -> Response {
    x.map(Json).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":e.to_string()})),
        )
    })
}

async fn task(State(s): State<AppState>, Json(v): Json<Value>) -> Response {
    response(async{
    let id=new_id();let goal=v["goal"].as_str().unwrap_or("隔离文件调查");ensure!(goal.len()<=1000);
    let runtime=v["runtime"].as_str().unwrap_or(s.cfg.agent.runtime.as_str());ensure!(matches!(runtime,"native"|"opencode"),"运行时无效");
    let mut tx=s.db.begin().await?;
    sqlx::query("INSERT INTO agent_tasks(id,kind,goal,state,runtime) VALUES(?,'artifact_investigation',?,'paused',?)").bind(&id).bind(goal).bind(runtime).execute(&mut *tx).await?;
    journal::append_event(&mut *tx,&id,"investigation",&json!({"action":"created"})).await?;tx.commit().await?;Ok(json!({"task_id":id}))
}.await)
}

#[derive(Deserialize, Default)]
struct Page {
    task_id: Option<String>,
    analysis_id: Option<String>,
    q: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    active: Option<bool>,
}
async fn page(s: &AppState, p: Page) -> Result<Value> {
    let limit = p.limit.unwrap_or(30).clamp(1, 200);
    let offset = p.offset.unwrap_or_default().max(0);
    let rows=sqlx::query("SELECT a.*,count(*) OVER() total FROM artifacts a WHERE (? IS NULL OR task_id=?) AND ((? IS NULL AND depth=0) OR job_id=?) AND instr(lower(original_name),lower(?)) AND (?=0 OR required=1) ORDER BY rowid DESC LIMIT ? OFFSET ?")
        .bind(&p.task_id).bind(&p.task_id).bind(&p.analysis_id).bind(&p.analysis_id).bind(p.q.unwrap_or_default()).bind(p.active.unwrap_or(false)).bind(limit).bind(offset).fetch_all(&s.db).await?;
    let total = rows.first().map_or(0, |r| r.get::<i64, _>("total"));
    let mut items = vec![];
    for row in rows {
        let mut item = json!({"task_id":row.get::<String,_>("task_id"),"analysis_id":row.get::<Option<String>,_>("analysis_id"),"received_at":row.get::<i64,_>("received_at"),"review":row.get::<Option<String>,_>("review")});
        let o = Object::from_row(row)?;
        let mut info = o.summary();
        info.as_object_mut()
            .unwrap()
            .extend(item.take().as_object().unwrap().clone());
        info["depth"] = json!(o.depth);
        info["parent_id"] = json!(o.parent);
        info["required"] = json!(o.required);
        info["active"] = o.meta["active"].clone();
        if let Ok(v) = volume(&o.name) {
            if v.style != "single" {
                info["volume"] = json!({"key":v.key,"number":if v.index==u32::MAX{json!("final")}else{json!(v.index)},"style":v.style});
            }
        }
        info["scan_status"] = json!(scan::status(s, &o.id).await?);
        items.push(info);
    }
    Ok(
        json!({"items":items,"total":total,"limit":limit,"offset":offset,"scanner":s.cfg.vt_key.is_some()}),
    )
}
async fn list(State(s): State<AppState>, Query(p): Query<Page>) -> Response {
    response(page(&s, p).await)
}
async fn nas(State(s): State<AppState>, Query(p): Query<Page>) -> Response {
    let result =
        crate::tools::evidence::nas_scan(&s, &json!({"name_contains":p.q,"max_entries":100})).await;
    Ok(Json(result.as_value()))
}

async fn info(s: &AppState, task: &str, id: &str, admin: bool) -> Result<Value> {
    let o = Object::find(s, task, id).await?;
    let mut data = o.summary();
    data["metadata"] = o.meta.clone();
    data["parent_id"] = json!(o.parent);
    data["source"] = json!(o.source);
    data["depth"] = json!(o.depth);
    data["task_id"] = json!(task);
    let row=sqlx::query("SELECT a.analysis_id,a.permission,a.review,a.received_at,j.result FROM artifacts a LEFT JOIN artifact_jobs j ON j.id=a.analysis_id WHERE a.id=?").bind(&o.id).fetch_one(&s.db).await?;
    data["received_at"] = json!(row.get::<i64, _>("received_at"));
    data["review"] = json!(row.get::<Option<&str>, _>("review"));
    data["permission"] = json!(row.get::<&str, _>("permission"));
    if let Some(analysis) = row.get::<Option<&str>, _>("analysis_id") {
        data["analysis_id"] = json!(analysis);
        data["manifest"] = serde_json::from_str(row.get("result"))?;
        let (all,needed,ok,checked):(i64,i64,i64,i64)=sqlx::query_as("SELECT count(*),coalesce(sum(a.required),0),
            count(*) FILTER(WHERE a.required=1 AND r.verdict='no_detection'),count(r.id) FROM artifacts a
            LEFT JOIN scan_jobs j ON j.sha256=a.sha256 AND j.provider='vt' AND j.state='done' AND a.permission!='none' AND a.requested=1
            LEFT JOIN scan_reports r ON r.id=j.report_id AND r.sha256=a.sha256 AND r.provider=j.provider AND r.expires>unixepoch()
            WHERE a.analysis_id=? AND a.sha256 IS NOT NULL").bind(analysis).fetch_one(&s.db).await?;
        data["coverage"] = json!({"files":all,"required":needed,"no_detection":ok,"scanned":checked,"status":if checked==0{"not_scanned"}else if checked<all{"partial"}else{"complete"}});
    }
    data["scan"] = scan::report(s, &o.id, admin).await?;
    data["scan_status"] = data["scan"]["state"].clone();
    if o.path.is_some() && o.verify(s).await.is_err() {
        data["scan_status"] = json!("invalidated");
        data["scan"]["valid"] = json!(false);
    }
    Ok(data)
}
async fn detail(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    response(
        async {
            let task: String = sqlx::query_scalar("SELECT task_id FROM artifacts WHERE id=?")
                .bind(&id)
                .fetch_one(&s.db)
                .await?;
            info(&s, &task, &id, true).await
        }
        .await,
    )
}
async fn decide(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(v): Json<Value>,
) -> Response {
    response(scan::decide(&s, &id, &v).await)
}

async fn jobs(State(s): State<AppState>, Query(p): Query<Page>) -> Response {
    response(async{
    let rows=sqlx::query("SELECT * FROM artifact_jobs WHERE ? IS NULL OR task_id=? ORDER BY rowid DESC LIMIT 100").bind(&p.task_id).bind(&p.task_id).fetch_all(&s.db).await?;
    Ok(json!(rows.into_iter().map(|r|json!({"id":r.get::<String,_>("id"),"task_id":r.get::<String,_>("task_id"),"operation":r.get::<String,_>("operation"),"state":r.get::<String,_>("state"),"progress":r.get::<i64,_>("progress"),"expected":r.get::<Option<i64>,_>("expected"),"error":r.get::<Option<String>,_>("error"),"result":r.get::<Option<&str>,_>("result").and_then(|v|serde_json::from_str::<Value>(v).ok())})).collect::<Vec<_>>()))
}.await)
}

#[derive(Deserialize)]
struct Upload {
    name: String,
    patch_test: Option<bool>,
}
async fn upload(
    State(s): State<AppState>,
    Path(task): Path<String>,
    Query(q): Query<Upload>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    response(
        async {
            ensure!(!headers.contains_key("content-range"), "拒绝部分响应");
            let len = headers
                .get("content-length")
                .context("缺少文件长度")?
                .to_str()?
                .parse::<u64>()?;
            let (id, handle) = storage::start(
                &s,
                &task,
                None,
                "local",
                json!({"name":q.name,"size":len,"patch_test":q.patch_test}),
                Some(body),
                Default::default(),
            )
            .await?;
            Ok(json!({"id":id,"result":handle.await??}))
        }
        .await,
    )
}

async fn create(State(s): State<AppState>, Json(mut v): Json<Value>) -> Response {
    response(async {
        ensure!(v.is_object(),"无效的请求");
        let secret = Zeroizing::new(match v["credential"].take() {
            Value::String(t)=>t,
            Value::Null=>String::new(),
            _=>anyhow::bail!("凭据格式错误"),
        });
        ensure!(secret.len()<=1024&&!secret.contains('\0'),"凭据长度或格式错误");
        let task=v["task_id"].as_str().context("缺少任务")?;
        let op=v["operation"].as_str().context("缺少操作")?;
        let args=match op {
            "nas"=>json!({"root":v["root"],"path":v["path"]}),
            "inspect"=>json!({"ids":v["ids"]}),
            "download"=>json!({"url":v["url"],"name":v["name"]}),
            "patch"=>json!({"action":v["action"],"target_path":v["target_path"],"patch_path":v["patch_path"],"expected_sha256":v["expected_sha256"]}),
            _=>anyhow::bail!("未知操作")
        };
        let (id,_)=storage::start(&s,task,None,op,args,None,secret).await?;
        Ok(json!({"id":id}))
    }.await)
}
async fn control(
    State(s): State<AppState>,
    Path((id, action)): Path<(String, String)>,
) -> Response {
    response(
        async {
            let mut tx = s.db.begin_with("BEGIN IMMEDIATE").await?;
            let row = sqlx::query("SELECT * FROM artifact_jobs WHERE id=?")
                .bind(&id)
                .fetch_one(&mut *tx)
                .await?;
            let next = match (action.as_str(), row.get::<&str, _>("state")) {
                ("pause", "running") => "pausing",
                ("pause", "queued") => "paused",
                ("cancel", "running" | "pausing") => "cancelling",
                ("cancel", "queued" | "paused" | "interrupted") => "cancelled",
                ("resume", "paused" | "interrupted" | "failed")
                    if row.get::<&str, _>("operation") != "local"
                        && row.get::<Option<&str>, _>("run_id").is_none() =>
                {
                    "queued"
                }
                _ => anyhow::bail!("状态不允许，请重新上传本地文件或重跑 Agent"),
            };
            sqlx::query("UPDATE artifact_jobs SET state=? WHERE id=?")
                .bind(next)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            journal::append_event(
                &mut *tx,
                row.get("task_id"),
                "artifact_control",
                &json!({"job":id,"action":action}),
            )
            .await?;
            tx.commit().await?;
            if next == "queued" {
                storage::launch(s, id, None, Default::default());
            }
            Ok(json!({"state":next}))
        }
        .await,
    )
}

pub async fn tool(s: &AppState, task: &str, run: &str, name: &str, args: &Value) -> ToolOutcome {
    let res:Result<Value>=async {
        let id=args["id"].as_str().or_else(||args["path"].as_str()).unwrap_or_default();
        let (op,req)=match name {
            "artifact.list"|"archive.entries"=>{
                let mut p:Page=serde_json::from_value(args.clone())?;p.task_id=Some(task.to_owned());p.limit=Some(p.limit.unwrap_or(8).min(12));return page(s,p).await;
            },
            "archive.manifest"|"artifact.detail"|"scan.report"=>return info(s,task,id,false).await,
            "scan.request"=>{let o=Object::find(s,task,id).await?;return scan::request(s,&o.id,Some(run)).await},
            "artifact.download"=>("download",json!({"url":args["url"],"name":args["file_name"],"max_bytes":args["max_bytes"]})),
            "archive.inspect"=>{
                if !id.is_empty() && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM artifacts WHERE (id=? OR storage_path=?) AND task_id=? AND analysis_id IS NOT NULL)").bind(id).bind(id).bind(task).fetch_one(&s.db).await?{return info(s,task,id,false).await;}
                ("inspect",json!({"ids":args.get("ids").cloned().unwrap_or_else(||json!([id]))}))
            },
            "binary_patcher.run" if args["action"]=="info"=>{let o=Object::find(s,task,args["patch_path"].as_str().unwrap_or_default()).await?;o.verify(s).await?;ensure!(o.kind=="hdiff","未识别 HDiff 头");return Ok(o.summary())},
            "binary_patcher.run"=>("patch",args.clone()),_=>anyhow::bail!("工具未注册")};
        let (_,handle)=storage::start(s,task,Some(run),op,req,None,Default::default()).await?;handle.await?
    }.await;
    match res {
        Ok(v) => {
            let evidence = v["storage_path"]
                .as_str()
                .zip(v["sha256"].as_str())
                .map(|(p, h)| EvidenceRef::file(p, h));
            ToolOutcome::ok(v).with_evidence(evidence.into_iter().collect())
        }
        Err(e) => ToolOutcome::fail_details(
            if name == "artifact.download" {
                "download_failed"
            } else {
                "artifact_error"
            },
            e.to_string(),
            name == "artifact.download",
            Value::Null,
        ),
    }
}
