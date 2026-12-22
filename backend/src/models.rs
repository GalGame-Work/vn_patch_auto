// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 领域模型与 API 输入/输出结构。
//! 数据库是唯一可信状态来源；这里的结构只负责边界序列化与校验。

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------
// 数据源与证据
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceInput {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub config: Value,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}
fn default_enabled() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct SourceView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub config: Value,
    pub enabled: bool,
    pub last_checked_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SubmissionInput {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
}

// ---------------------------------------------------------------------------
// 游戏 / 补丁视图（保持公开检索页兼容）
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct GameView {
    pub id: String,
    pub original_title: Option<String>,
    pub chinese_title: Option<String>,
    pub english_title: Option<String>,
    pub cover_url: Option<String>,
    pub developer: Option<String>,
    pub release_date: Option<String>,
    pub vndb_id: Option<String>,
    pub aliases: Vec<String>,
    pub patch_count: i64,
}

#[derive(Debug, Serialize)]
pub struct PatchView {
    pub id: String,
    pub game_id: Option<String>,
    pub game_title: Option<String>,
    pub title: String,
    pub group_name: Option<String>,
    pub version: Option<String>,
    pub applies_to: Option<String>,
    pub patch_type: Option<String>,
    pub summary: Option<String>,
    pub source_url: String,
    pub status: String,
    pub published_at: Option<String>,
    pub created_at: String,
}

// ---------------------------------------------------------------------------
// Agent 任务
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct CreateTaskInput {
    /// 任务类型；默认 ingest_source。
    #[serde(default = "default_task_kind")]
    pub kind: String,
    /// 人类给出的目标。省略时由输入自动生成。
    pub goal: Option<String>,
    /// 直接指定已有证据。
    pub evidence_id: Option<String>,
    /// 或直接提交一条来源记录（会先写入证据）。
    pub source: Option<SourceInput>,
    pub url: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub context: Value,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

fn default_task_kind() -> String {
    "ingest_source".into()
}

#[derive(Debug, Deserialize)]
pub struct InstructionInput {
    pub instruction: String,
}

#[derive(Debug, Deserialize)]
pub struct ReviewDecisionInput {
    /// 结构化纠正，仅允许计划字段，禁止任意 SQL。
    #[serde(default)]
    pub corrections: Value,
    pub instructions: Option<String>,
    pub reviewer: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TaskSummary {
    pub id: String,
    pub kind: String,
    pub goal: String,
    pub trigger: String,
    pub state: String,
    pub runtime: String,
    pub model: Option<String>,
    pub step: i64,
    pub error: Option<String>,
    pub review_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub usage: Value,
}

// ---------------------------------------------------------------------------
// 工具协议
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ApiError {
    pub error: String,
}

// ---------------------------------------------------------------------------
// 结构化归档方案读取辅助（由 tools/plan.rs 使用，不在此强制校验）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivePlan {
    #[serde(default)]
    pub evidence_ids: Vec<String>,
    pub work: WorkPlan,
    pub project: ProjectPlan,
    pub version: VersionPlan,
    #[serde(default)]
    pub archives: Vec<ArchiveEntryPlan>,
    pub classification: ClassificationPlan,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkPlan {
    #[serde(default)]
    pub vndb_id: Option<String>,
    #[serde(default)]
    pub original_title: Option<String>,
    #[serde(default)]
    pub chinese_title: Option<String>,
    #[serde(default)]
    pub english_title: Option<String>,
    #[serde(default)]
    pub developer: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectPlan {
    pub canonical_name: String,
    #[serde(default)]
    pub group_name: Option<String>,
    pub patch_type: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub patch_type_evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionPlan {
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub applies_to: Option<String>,
    #[serde(default)]
    pub release_vndb_id: Option<String>,
    pub source_url: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveEntryPlan {
    pub file_name: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub storage_path: String,
    #[serde(default)]
    pub manifest: Value,
    #[serde(default)]
    pub entries: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassificationPlan {
    pub is_patch: bool,
    pub excludes_game_body: bool,
    pub excludes_trial: bool,
    pub excludes_ai_only: bool,
    #[serde(default)]
    pub reasoning: String,
}
