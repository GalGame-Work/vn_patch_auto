// SPDX-License-Identifier: MPL-2.0
use super::{analyze, identify};
use crate::{agent::journal, net, state::AppState, tools::new_id};
use anyhow::{bail, ensure, Context, Result};
use futures_util::TryStreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::{
    fs::File,
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::io::StreamReader;
use zeroize::Zeroizing;

const STEP: u64 = 8 << 20;
pub const PREFIX: usize = 1 << 20;
pub struct Object {
    pub id: String,
    pub name: String,
    pub path: Option<String>,
    pub source: String,
    pub hash: Option<String>,
    pub size: u64,
    pub parent: Option<String>,
    pub depth: usize,
    pub kind: String,
    pub meta: Value,
    pub required: bool,
}
impl Object {
    pub fn file(name: &str, source: &str, parent: Option<String>, depth: usize) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            path: None,
            source: source.into(),
            hash: None,
            size: 0,
            parent,
            depth,
            kind: "directory".into(),
            meta: json!({}),
            required: false,
        }
    }
    pub fn from_row(row: sqlx::sqlite::SqliteRow) -> Result<Self> {
        Ok(Self {
            id: row.get("id"),
            name: row.get("original_name"),
            path: row.get("storage_path"),
            source: row.get("source"),
            hash: row.get("sha256"),
            size: row.get::<i64, _>("size_bytes") as u64,
            parent: row.get("parent_id"),
            depth: row.get::<i64, _>("depth") as usize,
            kind: row.get("kind"),
            meta: serde_json::from_str(row.get("metadata"))?,
            required: row.get("required"),
        })
    }
    pub async fn find(s: &AppState, task: &str, id: &str) -> Result<Self> {
        Self::from_row(
            sqlx::query("SELECT * FROM artifacts WHERE task_id=? AND (id=? OR storage_path=?)")
                .bind(task)
                .bind(id)
                .bind(id)
                .fetch_one(&s.db)
                .await
                .context("文件不属于当前任务")?,
        )
    }
    pub fn summary(&self) -> Value {
        json!({"id":self.id,"storage_path":self.path,"path":self.path,"file_name":self.name,"original_name":self.name,"size_bytes":self.size,"sha256":self.hash,"kind":self.kind,"scan_status":"not_scanned","executed":false})
    }
    pub async fn verify(&self, s: &AppState) -> Result<File> {
        let root = s.sandbox.root().to_owned();
        let path = self.path.clone().context("无实体")?;
        let expected = self.hash.clone();
        let size = self.size;
        tokio::task::spawn_blocking(move || {
            let mut file = open_beneath(&root, &path)?;
            let before = file.metadata()?;
            let mut sha = Sha256::new();
            let mut buf = vec![0; 262144];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                sha.update(&buf[..n]);
            }
            let current = open_beneath(&root, &path)?.metadata()?;
            ensure!(
                size == before.len()
                    && same(&before, &current)
                    && Some(format!("{:x}", sha.finalize())) == expected,
                "文件内容已变化，原有报告失效"
            );
            std::io::Seek::rewind(&mut file)?;
            Ok(file)
        })
        .await?
    }
}
fn same(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.modified().ok() == b.modified().ok()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
pub fn open_beneath(root: &Path, relative: &str) -> Result<File> {
    use rustix::fs::{openat2, Mode, OFlags, ResolveFlags};
    let fd = openat2(
        File::open(root)?,
        relative,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?;
    let f = File::from(fd);
    ensure!(f.metadata()?.is_file(), "仅允许普通文件");
    Ok(f)
}
pub struct Job {
    pub state: AppState,
    pub id: String,
    pub task: String,
    pub op: String,
    pub req: Value,
    pub dir: PathBuf,
    pub objects: Vec<Object>,
    pub roots: Vec<String>,
    pub progress: u64,
    pub metadata_bytes: usize,
    pub reserved: u64,
    pub report: Value,
}
pub struct Sink {
    file: tokio::io::BufWriter<tokio::fs::File>,
    prefix: Vec<u8>,
    hash: Sha256,
    size: u64,
}
impl Sink {
    pub async fn open(j: &Job, o: &mut Object) -> Result<Self> {
        let path = j.dir.join(&o.id);
        o.path = Some(
            path.strip_prefix(j.state.sandbox.root())?
                .to_str()
                .context("路径编码")?
                .into(),
        );
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .await?;
        Ok(Self {
            file: tokio::io::BufWriter::with_capacity(262144, file),
            prefix: Vec::new(),
            hash: Sha256::new(),
            size: 0,
        })
    }
    pub async fn write(&mut self, j: &mut Job, b: &[u8]) -> Result<()> {
        self.size += b.len() as u64;
        ensure!(self.size <= j.state.cfg.limits.file, "单文件超过限制");
        j.charge(b.len() as u64).await?;
        self.prefix
            .extend_from_slice(&b[..b.len().min(PREFIX - self.prefix.len())]);
        self.hash.update(b);
        self.file.write_all(b).await?;
        Ok(())
    }
    pub async fn finish(mut self, o: &mut Object) -> Result<()> {
        self.file.flush().await?;
        self.file
            .get_ref()
            .set_permissions(std::fs::Permissions::from_mode(0o400))
            .await?;
        self.file.get_ref().sync_all().await?;
        o.size = self.size;
        o.hash = Some(format!("{:x}", self.hash.finalize()));
        let (kind, meta, active) = identify::classify(&o.name, &self.prefix, self.size);
        o.kind = kind;
        o.meta = meta;
        o.required = o.parent.is_none() || active || o.meta["archive"].is_string();
        Ok(())
    }
}

impl Job {
    pub async fn charge(&mut self, n: u64) -> Result<()> {
        let lim = &self.state.cfg.limits;
        let next = self.progress + n;
        let max = if self.op == "inspect" {
            lim.expanded
        } else {
            self.req["max_bytes"]
                .as_u64()
                .unwrap_or(lim.file)
                .min(lim.file)
        };
        ensure!(next <= max, "展开量或文件大小超过限制");
        if next > self.reserved {
            let mut tx = self.state.db.begin_with("BEGIN IMMEDIATE").await?;
            let (all,task):(i64,i64)=sqlx::query_as("SELECT coalesce(sum(n),0),coalesce(sum(n) FILTER(WHERE task_id=?),0) FROM (SELECT task_id,reserved n FROM artifact_jobs WHERE id<>? AND reserved>0 UNION ALL SELECT task_id,size_bytes FROM artifacts)").bind(&self.task).bind(&self.id).fetch_one(&mut *tx).await?;
            let free = lim
                .task
                .saturating_sub(task as u64)
                .min(lim.total.saturating_sub(all as u64));
            ensure!(next <= free, "任务或总存储超过限制");
            self.reserved = next.saturating_add(STEP).min(free).min(max);
            ensure!(sqlx::query("UPDATE artifact_jobs SET progress=?,reserved=?,updated_at=unixepoch() WHERE id=? AND state='running'").bind(self.progress as i64).bind(self.reserved as i64).bind(&self.id).execute(&mut *tx).await?.rows_affected()==1,"任务中止");
            tx.commit().await?;
        }
        self.progress = next;
        Ok(())
    }
    async fn receive(&mut self, body: Option<axum::body::Body>) -> Result<()> {
        let mut src = None;
        let mut name = self.req["name"].as_str().unwrap_or("").to_owned();
        let mut source = self.op.clone();
        let (mut input, expected): (Box<dyn tokio::io::AsyncRead + Unpin + Send>, Option<u64>) =
            match self.op.as_str() {
                "local" => (
                    Box::new(StreamReader::new(
                        body.context("请重新选择本地文件")?
                            .into_data_stream()
                            .map_err(std::io::Error::other),
                    )),
                    self.req["size"].as_u64(),
                ),
                "nas" => {
                    let root = self
                        .state
                        .sandbox
                        .nas_roots()
                        .get(self.req["root"].as_u64().unwrap_or(0) as usize)
                        .context("未配置只读根目录")?
                        .clone();
                    let path = self.req["path"]
                        .as_str()
                        .context("缺少 NAS 相对路径")?
                        .to_owned();
                    name = path.rsplit('/').next().unwrap_or_default().to_string();
                    source = format!("nas:{}/{}", self.req["root"], path);
                    ensure!(
                        std::path::Path::new(&path)
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_))),
                        "仅允许根目录内相对路径"
                    );
                    let origin = (root.clone(), path.clone());
                    let f =
                        tokio::task::spawn_blocking(move || open_beneath(&root, &path)).await??;
                    let meta = f.metadata()?;
                    let len = meta.len();
                    ensure!(meta.nlink() == 1, "拒绝 NAS 硬链接");
                    src = Some((origin, meta));
                    (Box::new(tokio::fs::File::from_std(f)), Some(len))
                }
                "download" => {
                    let url =
                        net::validate_public_link(self.req["url"].as_str().unwrap_or_default())
                            .map_err(anyhow::Error::msg)?;
                    let (response, mut final_url) = net::get_public(
                        &url,
                        Duration::from_secs(self.state.cfg.limits.seconds),
                        Duration::from_secs(10),
                        "下载请求失败",
                        "vn-patch-auto",
                    )
                    .await
                    .map_err(anyhow::Error::msg)?;
                    ensure!(
                        response.status() == 200
                            && !response
                                .headers()
                                .contains_key(reqwest::header::CONTENT_RANGE),
                        "未返回完整文件"
                    );
                    final_url.set_query(None);
                    final_url.set_fragment(None);
                    if name.is_empty() {
                        name = final_url
                            .path_segments()
                            .and_then(|mut it| it.next_back())
                            .unwrap_or("download.bin")
                            .into();
                    }
                    source = final_url.to_string();
                    let len = response.content_length();
                    (
                        Box::new(StreamReader::new(
                            response
                                .bytes_stream()
                                .map_err(|_| std::io::Error::other("下载流中断")),
                        )),
                        len,
                    )
                }
                _ => bail!("无效的接收方式"),
            };
        ensure!(
            !name.contains('/') && identify::safe_entry_path(&name),
            "文件名无效"
        );
        if let Some(n) = expected {
            ensure!(n > 0 && n <= self.state.cfg.limits.file, "文件为空或超限");
            sqlx::query("UPDATE artifact_jobs SET expected=? WHERE id=?")
                .bind(n as i64)
                .bind(&self.id)
                .execute(&self.state.db)
                .await?;
        }
        let mut obj = Object::file(&name, &source, None, 0);
        let mut out = Sink::open(self, &mut obj).await?;
        let mut buf = vec![0; 262144];
        loop {
            let n = input.read(&mut buf).await.context("接收流中断")?;
            if n == 0 {
                break;
            }
            out.write(self, &buf[..n]).await?;
        }
        ensure!(
            self.progress != 0 && expected.is_none_or(|len| len == self.progress),
            "文件为空或长度不符"
        );
        if let Some(((root, path), meta)) = src {
            let file = tokio::task::spawn_blocking(move || open_beneath(&root, &path)).await??;
            ensure!(same(&file.metadata()?, &meta), "源文件接收期间发生变化");
        }
        out.finish(&mut obj).await?;
        if self.op == "local" && self.req["patch_test"] == true {
            obj.meta["patch_authorized"] = json!(true);
        }
        self.report = obj.summary();
        self.objects.push(obj);
        Ok(())
    }
    async fn commit(&mut self) -> Result<()> {
        let mut tx = self.state.db.begin_with("BEGIN IMMEDIATE").await?;
        let changed=sqlx::query("UPDATE artifact_jobs SET state='complete',progress=?,reserved=0,result=?,updated_at=unixepoch()
             WHERE id=? AND state='running' AND EXISTS(SELECT 1 FROM agent_tasks t WHERE t.id=artifact_jobs.task_id
             AND t.state NOT IN ('cancelled','rejected','succeeded') AND (artifact_jobs.run_id IS NULL OR (t.state='running' AND t.run_id=artifact_jobs.run_id)))")
            .bind(self.progress as i64).bind(self.report.to_string()).bind(&self.id).execute(&mut *tx).await?;
        ensure!(changed.rows_affected() == 1, "任务已中止");
        for id in &self.roots {
            let row=sqlx::query("UPDATE artifacts SET analysis_id=? WHERE id=? AND task_id=? AND (analysis_id IS NULL OR EXISTS(
                SELECT 1 FROM artifact_jobs j WHERE j.id=artifacts.analysis_id AND json_extract(j.result,'$.complete')=0
                AND json_extract(j.result,'$.volumes')=?))").bind(&self.id).bind(id).bind(&self.task).bind(serde_json::to_string(&self.roots)?).execute(&mut *tx).await?;
            ensure!(row.rows_affected() == 1, "已分析或发生并发冲突");
        }
        for o in &self.objects {
            sqlx::query("INSERT INTO artifacts(id,task_id,job_id,parent_id,depth,original_name,storage_path,source,size_bytes,sha256,kind,metadata,analysis_id,required) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)").bind(&o.id).bind(&self.task).bind(&self.id).bind(&o.parent).bind(o.depth as i64).bind(&o.name).bind(&o.path).bind(&o.source).bind(o.size as i64).bind(&o.hash).bind(&o.kind).bind(o.meta.to_string()).bind((self.op=="inspect").then_some(&self.id)).bind(o.required).execute(&mut *tx).await?;
        }
        journal::append_event(
            &mut *tx,
            &self.task,
            "artifact",
            &json!({"job":self.id,"operation":self.op,"result":self.report}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

pub async fn start(
    s: &AppState,
    task: &str,
    run: Option<&str>,
    op: &str,
    mut req: Value,
    body: Option<axum::body::Body>,
    secret: Zeroizing<String>,
) -> Result<(String, tokio::task::JoinHandle<Result<Value>>)> {
    let id = new_id();
    uuid::Uuid::parse_str(task)?;
    ensure!(
        matches!(op, "nas" | "local" | "inspect" | "download" | "patch"),
        "操作无效"
    );
    ensure!(req.to_string().len() <= 65536, "请求过大");
    if op == "download" {
        let mut url = net::validate_public_link(req["url"].as_str().unwrap_or_default())
            .map_err(anyhow::Error::msg)?;
        url.set_fragment(None);
        ensure!(
            !url.query_pairs().any(|(k, _)| matches!(
                k.to_ascii_lowercase().as_str(),
                "password"
                    | "passphrase"
                    | "credential"
                    | "token"
                    | "key"
                    | "apikey"
                    | "api_key"
                    | "access_token"
                    | "signature"
                    | "x-amz-signature"
                    | "sig"
                    | "pwd"
            )),
            "只接收不含凭据的公开地址"
        );
        req["url"] = json!(url.as_str());
    }
    ensure!(sqlx::query("INSERT INTO artifact_jobs(id,task_id,run_id,operation,request,state) SELECT ?,id,?,?,?,'queued' FROM agent_tasks WHERE id=? AND state NOT IN ('cancelled','rejected','succeeded') AND (? IS NULL OR (run_id=? AND state='running'))").bind(&id).bind(run).bind(op).bind(req.to_string()).bind(task).bind(run).bind(run).execute(&s.db).await?.rows_affected()==1,"任务不存在或已结束");
    Ok((id.clone(), launch(s.clone(), id, body, secret)))
}

pub fn launch(
    s: AppState,
    id: String,
    body: Option<axum::body::Body>,
    secret: Zeroizing<String>,
) -> tokio::task::JoinHandle<Result<Value>> {
    tokio::spawn(async move {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _permit = SLOTS.acquire().await?;
        let row=sqlx::query("UPDATE artifact_jobs SET state='running',progress=0,error=NULL WHERE state='queued' AND id=? RETURNING *").bind(&id).fetch_one(&s.db).await?;
        let task: String = row.get("task_id");
        let op: String = row.get("operation");
        let req = serde_json::from_str(row.get("request"))?;
        let dir = s.sandbox.root().join("objects-v2").join(&task).join(&id);
        let mut j = Job {
            state: s.clone(),
            id: id.clone(),
            task: task.clone(),
            op,
            req,
            dir: dir.clone(),
            objects: vec![],
            roots: vec![],
            progress: 0,
            metadata_bytes: 0,
            reserved: 0,
            report: json!({}),
        };
        let work = async {
            let parent = dir.parent().unwrap();
            std::fs::create_dir_all(parent)?;
            ensure!(parent.canonicalize()? == parent, "沙箱路径异常");
            std::fs::create_dir(&dir)?;
            match j.op.as_str() {
                "inspect" => analyze::inspect(&mut j, &secret).await,
                "patch" => analyze::patch(&mut j).await,
                _ => j.receive(body).await,
            }
        };
        let stop = async {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM artifact_jobs j JOIN agent_tasks t ON t.id=j.task_id WHERE j.id=? AND j.state='running' AND t.state NOT IN ('cancelled','rejected','succeeded') AND (j.run_id IS NULL OR (t.state='running' AND j.run_id=t.run_id)))").bind(&id).fetch_one(&s.db).await?;
                if !active {
                    bail!("任务已暂停或取消")
                }
            }
        };
        let res = tokio::select! {result=work=>result,result=stop=>result,_=tokio::time::sleep(Duration::from_secs(s.cfg.limits.seconds))=>Err(anyhow::anyhow!("处理超时"))};
        let res = match res {
            Ok(()) => j.commit().await,
            err => err,
        };
        if let Err(err) = res {
            let message = err.to_string();
            if dir
                .parent()
                .is_some_and(|p| p.canonicalize().is_ok_and(|v| v == p))
                && dir.is_dir()
            {
                tokio::fs::remove_dir_all(&dir)
                    .await
                    .context("临时目录清理失败，保留配额等待重启清理")?;
            }
            let mut tx = s.db.begin_with("BEGIN IMMEDIATE").await?;
            sqlx::query("UPDATE artifact_jobs SET state=CASE state WHEN 'pausing' THEN 'paused' WHEN 'cancelling' THEN 'cancelled' ELSE 'failed' END,error=?,progress=?,result=?,reserved=0,updated_at=unixepoch() WHERE id=?").bind(&message).bind(j.progress as i64).bind(j.report.to_string()).bind(&id).execute(&mut *tx).await?;
            journal::append_event(
                &mut *tx,
                &task,
                "artifact_stopped",
                &json!({"job":id,"reason":message,"bytes":j.progress}),
            )
            .await?;
            tx.commit().await?;
            return Err(err);
        }
        Ok(j.report)
    })
}

pub async fn recover(s: &AppState) -> Result<()> {
    let root = s.sandbox.root().join("objects-v2");
    ensure!(!root.is_symlink(), "隔离目录不允许符号链接");
    std::fs::create_dir_all(&root)?;
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    for t in root.read_dir()? {
        let t = t?;
        if !t.file_type()?.is_dir()
            || uuid::Uuid::parse_str(&t.file_name().to_string_lossy()).is_err()
        {
            continue;
        }
        for d in t.path().read_dir()? {
            let d = d?;
            let id = d.file_name().to_string_lossy().to_string();
            if !d.file_type()?.is_dir() || uuid::Uuid::parse_str(&id).is_err() {
                continue;
            }
            let keep: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM artifact_jobs WHERE id=? AND state='complete')",
            )
            .bind(&id)
            .fetch_one(&s.db)
            .await?;
            if !keep {
                std::fs::remove_dir_all(d.path())?;
            }
        }
    }
    sqlx::query("UPDATE artifact_jobs SET reserved=0,state=CASE WHEN state='cancelling' THEN 'cancelled' WHEN state='pausing' THEN 'paused' WHEN operation='local' OR run_id IS NOT NULL THEN 'interrupted' ELSE 'queued' END WHERE state IN ('queued','running','pausing','cancelling')").execute(&s.db).await?;
    for id in sqlx::query_scalar::<_, String>("SELECT id FROM artifact_jobs WHERE state='queued'")
        .fetch_all(&s.db)
        .await?
    {
        launch(s.clone(), id, None, Default::default());
    }
    Ok(())
}
