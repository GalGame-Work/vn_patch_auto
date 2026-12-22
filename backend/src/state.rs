// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use crate::{config::Config, skills::SkillCatalog};
use sqlx::SqlitePool;
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

const SUBMISSION_WINDOW: Duration = Duration::from_secs(60 * 60);
const SUBMISSIONS_PER_IP: usize = 10;
const SUBMISSIONS_GLOBAL: usize = 100;
const MAX_TRACKED_IPS: usize = 1024;

#[derive(Clone, Default)]
pub struct SubmissionLimiter {
    buckets: Arc<Mutex<SubmissionBuckets>>,
}

#[derive(Default)]
struct SubmissionBuckets {
    by_ip: HashMap<IpAddr, VecDeque<Instant>>,
    global: VecDeque<Instant>,
}

impl SubmissionLimiter {
    pub fn try_acquire(&self, ip: IpAddr) -> Result<(), u64> {
        self.try_acquire_at(ip, Instant::now())
    }

    fn try_acquire_at(&self, ip: IpAddr, now: Instant) -> Result<(), u64> {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune(&mut buckets.global, now);
        if buckets.global.len() >= SUBMISSIONS_GLOBAL {
            return Err(retry_after(&buckets.global, now));
        }

        if buckets.by_ip.len() >= MAX_TRACKED_IPS && !buckets.by_ip.contains_key(&ip) {
            buckets.by_ip.retain(|_, times| {
                prune(times, now);
                !times.is_empty()
            });
        }
        if buckets.by_ip.len() >= MAX_TRACKED_IPS && !buckets.by_ip.contains_key(&ip) {
            return Err(SUBMISSION_WINDOW.as_secs());
        }

        let times = buckets.by_ip.entry(ip).or_default();
        prune(times, now);
        if times.len() >= SUBMISSIONS_PER_IP {
            return Err(retry_after(times, now));
        }

        times.push_back(now);
        buckets.global.push_back(now);
        Ok(())
    }
}

fn prune(times: &mut VecDeque<Instant>, now: Instant) {
    while times
        .front()
        .is_some_and(|time| now.saturating_duration_since(*time) >= SUBMISSION_WINDOW)
    {
        times.pop_front();
    }
}

fn retry_after(times: &VecDeque<Instant>, now: Instant) -> u64 {
    times
        .front()
        .map(|first| {
            // 向上取整：剩余 3599.x 秒时返回 3600，避免 Retry-After 比实际窗口少 1 秒。
            let remaining = first
                .checked_add(SUBMISSION_WINDOW)
                .unwrap_or(now)
                .saturating_duration_since(now);
            (remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)).max(1)
        })
        .unwrap_or(SUBMISSION_WINDOW.as_secs())
}

/// 隔离文件系统：读操作只允许沙箱目录和显式配置的 NAS 根目录，
/// 写操作只允许沙箱目录。所有路径先 canonicalize，符号链接不能逃逸。
#[derive(Debug, Clone)]
pub struct Sandbox {
    root: PathBuf,
    nas_roots: Vec<PathBuf>,
}

impl Sandbox {
    pub fn new(root: impl AsRef<Path>, nas_roots: Vec<PathBuf>) -> std::io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&root)?;
        let root = root.canonicalize()?;
        let mut roots = Vec::new();
        for candidate in nas_roots {
            if let Ok(canonical) = candidate.canonicalize() {
                roots.push(canonical);
            }
        }
        Ok(Self {
            root,
            nas_roots: roots,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn nas_roots(&self) -> &[PathBuf] {
        &self.nas_roots
    }

    /// 解析只读路径。相对路径以沙箱为基准；绝对路径必须位于沙箱或 NAS 根目录。
    #[cfg(test)]
    pub fn resolve_read(&self, input: &str) -> Result<PathBuf, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("路径为空".into());
        }
        if trimmed.contains('\0') {
            return Err("路径包含非法字符".into());
        }
        let raw = PathBuf::from(trimmed);
        if raw
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err("路径不得包含 ..".into());
        }
        let candidate = if raw.is_absolute() {
            raw
        } else {
            self.root.join(raw)
        };
        let canonical = candidate
            .canonicalize()
            .map_err(|_| "路径不存在或无法访问".to_owned())?;
        if self.allowed_read(&canonical) {
            Ok(canonical)
        } else {
            Err("路径不在允许的沙箱或 NAS 根目录内".into())
        }
    }

    /// 解析写入路径。只允许沙箱内；父目录会被创建并 canonicalize，防止符号链接逃逸。
    #[cfg(test)]
    pub fn resolve_write(&self, input: &str) -> Result<PathBuf, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("路径为空".into());
        }
        if trimmed.contains('\0') {
            return Err("路径包含非法字符".into());
        }
        let raw = PathBuf::from(trimmed);
        if raw.is_absolute()
            || raw
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err("写入路径必须是沙箱内的相对路径，且不得包含 ..".into());
        }
        let candidate = self.root.join(raw);
        let file_name = candidate
            .file_name()
            .ok_or_else(|| "写入路径缺少文件名".to_owned())?
            .to_owned();
        let parent = candidate
            .parent()
            .ok_or_else(|| "写入路径缺少父目录".to_owned())?;
        std::fs::create_dir_all(parent).map_err(|_| "无法创建目标目录".to_owned())?;
        let parent = parent
            .canonicalize()
            .map_err(|_| "无法解析目标目录".to_owned())?;
        if !parent.starts_with(&self.root) {
            return Err("写入路径逃逸沙箱".into());
        }
        Ok(parent.join(file_name))
    }

    #[cfg(test)]
    pub fn allowed_read(&self, path: &Path) -> bool {
        path.starts_with(&self.root) || self.nas_roots.iter().any(|root| path.starts_with(root))
    }
}

/// 运行中任务的取消标志。暂停/取消的权威状态仍在数据库，
/// 这里只是让正在等待模型或 IO 的任务尽快退出。
#[derive(Clone)]
pub struct TaskManager {
    permits: Arc<Semaphore>,
    cancels: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl TaskManager {
    pub fn new(max_parallel: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_parallel.max(1))),
            cancels: Default::default(),
        }
    }

    pub fn begin(&self, task_id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(task_id.to_owned(), flag.clone());
        flag
    }

    pub fn flag(&self, run_id: &str) -> Option<Arc<AtomicBool>> {
        self.cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned()
    }
    pub fn finish(&self, task_id: &str) {
        self.cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(task_id);
    }

    pub fn cancel(&self, task_id: &str) {
        if let Some(flag) = self
            .cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(task_id)
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn is_cancelled(&self, task_id: &str) -> bool {
        self.cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(task_id)
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    pub async fn acquire(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.permits
            .clone()
            .acquire_owned()
            .await
            .expect("任务信号量不会关闭")
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub http: reqwest::Client,
    pub cfg: Config,
    pub submissions: SubmissionLimiter,
    pub tasks: TaskManager,
    pub skills: Arc<SkillCatalog>,
    pub sandbox: Arc<Sandbox>,
}

/// 集成测试用的临时环境。测试数据库放在临时目录，避免污染开发库。
#[cfg(test)]
pub mod test_support {
    use super::*;
    use crate::config::{sqlite_options, Config};
    use sqlx::sqlite::SqlitePoolOptions;
    use std::path::PathBuf;

    pub struct TestEnv {
        pub state: AppState,
        pub _dir: tempfile::TempDir,
    }

    pub async fn env(base_url: Option<String>) -> TestEnv {
        let dir = tempfile::tempdir().expect("创建临时目录失败");
        let database_url = format!("sqlite:{}/test.db", dir.path().display());
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(sqlite_options(&database_url).expect("数据库配置失败"))
            .await
            .expect("连接测试数据库失败");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("运行迁移失败");

        let cfg = Config {
            database_url,
            host: "127.0.0.1".into(),
            port: 0,
            admin_token: Some("test-admin-token-at-least-32-characters".into()),
            sandbox_dir: dir.path().join("agent_sandbox"),
            skills_dir: PathBuf::from("skills"),
            mcp_token: Some("test-mcp-token".into()),
            trusted_source_kinds: vec!["github_releases".into()],
            agent: crate::config::AgentConfig {
                runtime: crate::config::RuntimeKind::Native,
                base_url,
                api_key: Some("test-key".into()),
                model: Some("test-model".into()),
                fallback_models: Vec::new(),
                temperature: 0.2,
                max_output_tokens: 4096,
                context_window: 65536,
                max_steps: 6,
                max_tool_calls: 8,
                max_tool_result_chars: 12_000,
                token_budget: 1_000_000,
                max_seconds: 15,
                max_cost_usd: 0.0,
                max_parallel: 2,
                auto_publish: false,
                opencode: crate::config::OpenCodeConfig::default(),
            },
            ..Default::default()
        };

        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("创建 HTTP 客户端失败");
        let sandbox = Arc::new(Sandbox::new(&cfg.sandbox_dir, Vec::new()).expect("创建沙箱失败"));
        let state = AppState {
            db: pool,
            http,
            cfg,
            submissions: SubmissionLimiter::default(),
            tasks: TaskManager::new(2),
            skills: Arc::new(crate::skills::SkillCatalog::from_dir("skills")),
            sandbox,
        };
        TestEnv { state, _dir: dir }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_limiter_enforces_per_ip_and_global_windows() {
        let limiter = SubmissionLimiter::default();
        let now = Instant::now();
        let ip = "192.0.2.1".parse().unwrap();
        for _ in 0..SUBMISSIONS_PER_IP {
            assert!(limiter.try_acquire_at(ip, now).is_ok());
        }
        assert!(limiter.try_acquire_at(ip, now).is_err());

        let global_limiter = SubmissionLimiter::default();
        for index in 0..SUBMISSIONS_GLOBAL {
            let ip = IpAddr::V4(std::net::Ipv4Addr::new(
                10,
                0,
                (index / 250) as u8,
                (index % 250 + 1) as u8,
            ));
            assert!(global_limiter.try_acquire_at(ip, now).is_ok());
        }
        let next_ip = IpAddr::V4(std::net::Ipv4Addr::new(10, 1, 0, 1));
        assert!(global_limiter.try_acquire_at(next_ip, now).is_err());
    }

    #[test]
    fn submission_limiter_expires_old_entries() {
        let limiter = SubmissionLimiter::default();
        let now = Instant::now();
        let ip = "192.0.2.2".parse().unwrap();
        for _ in 0..SUBMISSIONS_PER_IP {
            assert!(limiter.try_acquire_at(ip, now).is_ok());
        }
        assert!(limiter
            .try_acquire_at(ip, now + SUBMISSION_WINDOW + Duration::from_secs(1))
            .is_ok());
    }

    #[test]
    fn sandbox_rejects_parent_traversal_and_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = Sandbox::new(dir.path().join("root"), vec![]).unwrap();
        assert!(sandbox.resolve_write("../escape").is_err());
        assert!(sandbox.resolve_write("/etc/passwd").is_err());
        let inside = sandbox.resolve_write("downloads/file.zip").unwrap();
        assert!(inside.starts_with(sandbox.root()));
        std::fs::write(&inside, b"x").unwrap();
        assert!(sandbox.resolve_read("downloads/file.zip").is_ok());
        assert!(sandbox.resolve_read("/etc/passwd").is_err());
    }
}
