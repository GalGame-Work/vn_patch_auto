// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 可版本化的处理经验（Skills）。
//!
//! 每个 Skill 是一个目录，包含 `SKILL.md`：
//! ```markdown
//! ---
//! name: vndb-matching
//! description: 如何把补丁来源匹配到 VNDB 作品
//! when_to_use: 需要确认作品身份时
//! version: 1
//! ---
//! 正文……
//! ```
//! Agent 只看到索引，按需通过 `skill.load` 加载正文，避免把全部知识塞进上下文。
//! 人工纠正只生成“知识更新建议”，不会直接改写这些文件。

use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub when_to_use: String,
    pub version: String,
    #[serde(skip)]
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillDocument {
    pub name: String,
    pub description: String,
    pub when_to_use: String,
    pub version: String,
    pub body: String,
}

#[derive(Debug, Default)]
pub struct SkillCatalog {
    skills: Vec<SkillSummary>,
}

impl SkillCatalog {
    pub fn from_dir(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        let mut skills = Vec::new();
        let Ok(entries) = std::fs::read_dir(root) else {
            return Self { skills };
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let file = dir.join("SKILL.md");
            let Ok(raw) = std::fs::read_to_string(&file) else {
                continue;
            };
            let (meta, _) = parse_frontmatter(&raw);
            let name = meta
                .get("name")
                .cloned()
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| {
                    dir.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("unnamed")
                        .to_owned()
                });
            skills.push(SkillSummary {
                name,
                description: meta.get("description").cloned().unwrap_or_default(),
                when_to_use: meta.get("when_to_use").cloned().unwrap_or_default(),
                version: meta.get("version").cloned().unwrap_or_else(|| "1".into()),
                path: file,
            });
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        Self { skills }
    }

    pub fn summaries(&self) -> &[SkillSummary] {
        &self.skills
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// 生成给模型看的紧凑索引（只含名称、用途与触发条件）。
    pub fn index_prompt(&self) -> String {
        if self.skills.is_empty() {
            return String::new();
        }
        let mut out = String::from("可用技能（需要时调用 skill.load 加载正文）：\n");
        for skill in &self.skills {
            out.push_str(&format!(
                "- {}（v{}）：{}",
                skill.name, skill.version, skill.description
            ));
            if !skill.when_to_use.is_empty() {
                out.push_str(&format!("；适用：{}", skill.when_to_use));
            }
            out.push('\n');
        }
        out
    }

    pub fn load(&self, name: &str) -> Option<SkillDocument> {
        let skill = self.skills.iter().find(|skill| skill.name == name)?;
        let raw = std::fs::read_to_string(&skill.path).ok()?;
        let (_, body) = parse_frontmatter(&raw);
        Some(SkillDocument {
            name: skill.name.clone(),
            description: skill.description.clone(),
            when_to_use: skill.when_to_use.clone(),
            version: skill.version.clone(),
            body: body.trim().to_owned(),
        })
    }
}

fn parse_frontmatter(raw: &str) -> (std::collections::HashMap<String, String>, &str) {
    let mut meta = std::collections::HashMap::new();
    let trimmed = raw.trim_start_matches('\u{feff}');
    if !trimmed.starts_with("---") {
        return (meta, trimmed);
    }
    let Some(rest) = trimmed.strip_prefix("---") else {
        return (meta, trimmed);
    };
    let Some((front, body)) = rest.split_once("\n---") else {
        return (meta, trimmed);
    };
    for line in front.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim().trim_matches('"').trim_matches('\'').to_owned();
            meta.insert(key.trim().to_owned(), value);
        }
    }
    (meta, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_skill_with_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join("demo");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: 示例\nwhen_to_use: 测试\nversion: 2\n---\n\n正文内容\n",
        )
        .unwrap();
        let catalog = SkillCatalog::from_dir(dir.path());
        assert_eq!(catalog.summaries().len(), 1);
        let doc = catalog.load("demo-skill").unwrap();
        assert_eq!(doc.version, "2");
        assert_eq!(doc.body, "正文内容");
        assert!(catalog.index_prompt().contains("demo-skill"));
    }
}
