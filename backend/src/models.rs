// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extraction {
    pub original_title: Option<String>,
    pub chinese_title: Option<String>,
    pub english_title: Option<String>,
    pub group_name: Option<String>,
    pub patch_title: Option<String>,
    pub version: Option<String>,
    pub applies_to: Option<String>,
    pub patch_type: Option<String>,
    pub summary_zh: Option<String>,
    pub install_instructions: Option<String>,
    pub cover_url: Option<String>,
    pub vndb_id: Option<String>,
    pub is_update: bool,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceInput {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub config: serde_json::Value,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}
fn default_enabled() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct SubmissionInput {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Serialize)]
pub struct ApiError {
    pub error: String,
}

#[derive(Debug, Serialize)]
pub struct SourceView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub config: serde_json::Value,
    pub enabled: bool,
    pub last_checked_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ReviewView {
    pub id: String,
    pub raw_item_id: String,
    pub patch_id: Option<String>,
    pub title: String,
    pub url: String,
    pub content: String,
    pub source_name: String,
    pub extraction: serde_json::Value,
    pub confidence: f32,
    pub error: Option<String>,
    pub created_at: String,
}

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
