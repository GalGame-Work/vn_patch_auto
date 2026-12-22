// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 下载、归档分析、清单、重复检测与 Binary-Patcher-Rs 调用。
//! 所有文件操作都在沙箱/只读 NAS 根目录内完成；绝不执行归档内携带的程序。

use super::{is_sha256_hex, new_id, opt_bool, opt_i64, opt_str, req_str, EvidenceRef, ToolOutcome};
use crate::{net, state::AppState};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::{
    fs::File,
    io::{BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};

const DEFAULT_MAX_DOWNLOAD: i64 = 256 * 1024 * 1024;
const MAX_TEXT_ENTRY: u64 = 128 * 1024;

pub async fn download(state: &AppState, args: &Value) -> ToolOutcome {
    let raw_url = match req_str(args, "url") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let url = match net::validate_public_link(&raw_url) {
        Ok(url) => url,
        Err(error) => return ToolOutcome::fail("invalid_url", error),
    };
    let max_bytes = opt_i64(
        args,
        "max_bytes",
        DEFAULT_MAX_DOWNLOAD,
        1024,
        DEFAULT_MAX_DOWNLOAD,
    ) as usize;
    let raw_name = opt_str(args, "file_name")
        .or_else(|| {
            url.path_segments()
                .and_then(|mut segments| segments.next_back())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "download.bin".into());
    let file_name = safe_file_name(&raw_name);
    let relative = format!("downloads/{}-{}", &new_id()[..8], file_name);
    let destination = match state.sandbox.resolve_write(&relative) {
        Ok(path) => path,
        Err(error) => return ToolOutcome::fail("invalid_path", error),
    };

    let (response, final_url) = match net::get_public(
        &url,
        Duration::from_secs(120),
        Duration::from_secs(10),
        "下载请求失败",
        "vn-patch-auto/0.2 (+archive downloader)",
    )
    .await
    {
        Ok(response) => response,
        Err(error) if error.contains("链接") || error.contains("公网") => {
            return ToolOutcome::fail("invalid_url", error)
        }
        Err(_) => {
            return ToolOutcome::fail_details("download_failed", "下载请求失败", true, Value::Null)
        }
    };
    let (written, hash) = match save_download(response, &destination, max_bytes).await {
        Ok(value) => value,
        Err(error) => return error,
    };
    ToolOutcome::ok(json!({
        "url": final_url.as_str(),"path":destination.display().to_string(),"storage_path":relative,
        "file_name":destination.file_name().map(|n| n.to_string_lossy().to_string()),
        "original_name":raw_name,"scan_status":"not_scanned",
        "size_bytes": written,"sha256":hash,"executed":false,
    }))
    .with_evidence(vec![EvidenceRef::file(relative, hash)])
}

async fn save_download(
    response: reqwest::Response,
    destination: &Path,
    max_bytes: usize,
) -> Result<(usize, String), ToolOutcome> {
    if response.status() != reqwest::StatusCode::OK
        || response
            .headers()
            .contains_key(reqwest::header::CONTENT_RANGE)
    {
        return Err(ToolOutcome::fail("download_failed", "未返回完整文件"));
    }
    let expected = response.content_length();
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(ToolOutcome::fail(
            "download_too_large",
            format!("文件超过 {} 字节限制", max_bytes),
        ));
    }
    let mut stream = response;
    let mut hasher = Sha256::new();
    let mut written = 0usize;
    let write_error =
        |_: std::io::Error| ToolOutcome::fail("sandbox_write_failed", "写入沙箱文件失败");
    let parent = destination
        .parent()
        .ok_or_else(|| ToolOutcome::fail("invalid_path", "目标路径无效"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(write_error)?;
    while let Some(chunk) = stream.chunk().await.map_err(|_| {
        ToolOutcome::fail_details("download_interrupted", "下载流中断", true, Value::Null)
    })? {
        if written.saturating_add(chunk.len()) > max_bytes {
            return Err(ToolOutcome::fail(
                "download_too_large",
                format!("文件超过 {} 字节限制", max_bytes),
            ));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(write_error)?;
        written += chunk.len();
    }
    if written == 0 || expected.is_some_and(|len| len != written as u64) {
        return Err(ToolOutcome::fail(
            "download_incomplete",
            "下载文件为空或长度不符",
        ));
    }
    file.flush().map_err(write_error)?;
    file.persist_noclobber(destination)
        .map_err(|e| write_error(e.error))?;
    Ok((written, format!("{:x}", hasher.finalize())))
}

pub async fn inspect(state: &AppState, args: &Value) -> ToolOutcome {
    let raw_path = match req_str(args, "path") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let path = match state.sandbox.resolve_read(&raw_path) {
        Ok(path) => path,
        Err(error) => return ToolOutcome::fail("invalid_path", error),
    };
    let max_entries = opt_i64(args, "max_entries", 2000, 1, 5000) as usize;
    let max_total = opt_i64(
        args,
        "max_total_uncompressed",
        8 * 1024 * 1024 * 1024,
        1024,
        16 * 1024 * 1024 * 1024,
    ) as u64;
    let read_texts = opt_bool(args, "read_text_files", true);
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(_) => return ToolOutcome::fail("invalid_path", "无法读取文件元数据"),
    };
    let mut magic = [0u8; 512];
    let read = {
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(_) => return ToolOutcome::fail("invalid_path", "无法打开文件"),
        };
        file.read(&mut magic).unwrap_or(0)
    };
    let magic = &magic[..read];
    let is_zip = magic.starts_with(b"PK\x03\x04")
        || magic.starts_with(b"PK\x05\x06")
        || magic.starts_with(b"PK\x07\x08");
    let is_gzip = read >= 2 && &magic[..2] == b"\x1f\x8b";
    let is_tar = read >= 262 && &magic[257..262] == b"ustar";
    let result = if is_zip {
        inspect_zip(&path, max_entries, max_total, read_texts)
    } else if is_gzip || is_tar {
        inspect_tar(&path, is_gzip, max_entries, max_total, read_texts)
    } else {
        return ToolOutcome::fail(
            "unsupported_archive",
            "只支持 ZIP、TAR、TAR.GZ；请确认文件不是重命名后的其他格式",
        );
    };
    let payload = match result {
        Ok(payload) => payload,
        Err(error) => return ToolOutcome::fail("archive_read_failed", error),
    };
    let size = metadata.len();
    ToolOutcome::ok(payload_with_base(payload, &raw_path, size)).with_evidence(vec![
        EvidenceRef::file(raw_path, file_sha256(&path).unwrap_or_default()),
    ])
}

fn payload_with_base(payload: Value, path: &str, size: u64) -> Value {
    let mut object = payload.as_object().cloned().unwrap_or_default();
    object.insert("path".into(), json!(path));
    object.insert("archive_size_bytes".into(), json!(size));
    Value::Object(object)
}

fn inspect_zip(
    path: &Path,
    max_entries: usize,
    max_total: u64,
    read_texts: bool,
) -> Result<Value, String> {
    let file = File::open(path).map_err(|_| "无法打开 ZIP".to_owned())?;
    let mut archive =
        zip::ZipArchive::new(BufReader::new(file)).map_err(|_| "ZIP 结构无效".to_owned())?;
    let mut entries = Vec::new();
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    let mut suspicious = Vec::new();
    let mut symlinks = Vec::new();
    let mut texts = serde_json::Map::new();
    for index in 0..archive.len() {
        if entries.len() >= max_entries {
            suspicious.push(format!("条目超过 {max_entries}，已截断"));
            break;
        }
        let mut entry = match archive.by_index(index) {
            Ok(entry) => entry,
            Err(_) => {
                suspicious.push(format!("第 {index} 个条目无法读取"));
                continue;
            }
        };
        let name = entry.name().to_owned();
        let size = entry.size();
        let compressed = entry.compressed_size();
        total_uncompressed = total_uncompressed.saturating_add(size);
        total_compressed = total_compressed.saturating_add(compressed);
        let safe = safe_entry_path(&name);
        if !safe {
            suspicious.push(format!("可疑路径：{name}"));
        }
        if entry.is_dir() {
            entries.push(
                json!({"path": name, "size": 0, "compressed_size": compressed, "is_dir": true}),
            );
            continue;
        }
        let is_link = entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000);
        if is_link {
            symlinks.push(name.clone());
        }
        if read_texts && is_text_candidate(&name) && size <= MAX_TEXT_ENTRY && size > 0 {
            let mut buffer = Vec::new();
            entry
                .by_ref()
                .take(MAX_TEXT_ENTRY)
                .read_to_end(&mut buffer)
                .map_err(|_| "读取 ZIP 文本条目失败")?;
            let text = String::from_utf8_lossy(&buffer);
            texts.insert(name.clone(), json!(truncate(&text, 60_000)));
        }
        entries.push(json!({
            "path": name,
            "size": size,
            "compressed_size": compressed,
            "is_dir": false,
            "is_symlink": is_link,
            "safe_path": safe,
        }));
        if total_uncompressed > max_total {
            suspicious.push("解压后总大小超过限制".into());
            break;
        }
    }
    let ratio = if total_compressed == 0 {
        0.0
    } else {
        total_uncompressed as f64 / total_compressed as f64
    };
    let bomb_risk = ratio > 200.0 && total_uncompressed > 64 * 1024 * 1024;
    Ok(json!({
        "format": "zip",
        "entries": entries,
        "entry_count": entries.len(),
        "total_uncompressed_bytes": total_uncompressed,
        "total_compressed_bytes": total_compressed,
        "compression_ratio": ratio,
        "symlinks": symlinks,
        "suspicious": suspicious,
        "safety": {
            "path_traversal": suspicious.iter().any(|item| item.starts_with("可疑路径")),
            "compression_bomb": bomb_risk,
            "symlinks": !symlinks.is_empty(),
        },
        "texts": texts,
        "extracted": false,
    }))
}

fn inspect_tar(
    path: &Path,
    gzip: bool,
    max_entries: usize,
    max_total: u64,
    read_texts: bool,
) -> Result<Value, String> {
    let file = File::open(path).map_err(|_| "无法打开 TAR".to_owned())?;
    let reader: Box<dyn Read> = if gzip {
        Box::new(flate2::read::GzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut archive = tar::Archive::new(reader);
    let entries_iter = archive.entries().map_err(|_| "TAR 结构无效".to_owned())?;
    let mut entries = Vec::new();
    let mut total_uncompressed = 0u64;
    let mut suspicious = Vec::new();
    let mut symlinks = Vec::new();
    let mut texts = serde_json::Map::new();
    for entry in entries_iter {
        if entries.len() >= max_entries {
            suspicious.push(format!("条目超过 {max_entries}，已截断"));
            break;
        }
        let mut entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                suspicious.push("TAR 条目无法读取".into());
                continue;
            }
        };
        let entry_type = entry.header().entry_type();
        let size = entry.header().size().unwrap_or(0);
        let path_value = match entry.path() {
            Ok(path) => path.to_string_lossy().to_string(),
            Err(_) => {
                suspicious.push("TAR 条目路径无效".into());
                continue;
            }
        };
        let safe = safe_entry_path(&path_value);
        if !safe {
            suspicious.push(format!("可疑路径：{path_value}"));
        }
        if entry_type.is_dir() {
            entries.push(json!({"path": path_value, "size": 0, "is_dir": true}));
            continue;
        }
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            symlinks.push(path_value.clone());
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        if read_texts && is_text_candidate(&path_value) && size <= MAX_TEXT_ENTRY && size > 0 {
            let mut buffer = Vec::new();
            entry
                .by_ref()
                .take(MAX_TEXT_ENTRY)
                .read_to_end(&mut buffer)
                .map_err(|_| "读取 TAR 文本条目失败")?;
            let text = String::from_utf8_lossy(&buffer);
            texts.insert(path_value.clone(), json!(truncate(&text, 60_000)));
        }
        entries.push(json!({
            "path": path_value,
            "size": size,
            "is_dir": false,
            "is_symlink": entry_type.is_symlink() || entry_type.is_hard_link(),
            "safe_path": safe,
        }));
        if total_uncompressed > max_total {
            suspicious.push("解压后总大小超过限制".into());
            break;
        }
    }
    let archive_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let ratio = if archive_size == 0 {
        0.0
    } else {
        total_uncompressed as f64 / archive_size as f64
    };
    let bomb_risk = ratio > 200.0 && total_uncompressed > 64 * 1024 * 1024;
    Ok(json!({
        "format": if gzip { "tar.gz" } else { "tar" },
        "entries": entries,
        "entry_count": entries.len(),
        "total_uncompressed_bytes": total_uncompressed,
        "compression_ratio": ratio,
        "symlinks": symlinks,
        "suspicious": suspicious,
        "safety": {
            "path_traversal": suspicious.iter().any(|item| item.starts_with("可疑路径")),
            "compression_bomb": bomb_risk,
            "symlinks": !symlinks.is_empty(),
        },
        "texts": texts,
        "extracted": false,
    }))
}

pub async fn manifest(state: &AppState, args: &Value) -> ToolOutcome {
    let raw_path = match req_str(args, "path") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let path = match state.sandbox.resolve_read(&raw_path) {
        Ok(path) => path,
        Err(error) => return ToolOutcome::fail("invalid_path", error),
    };
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return ToolOutcome::fail("invalid_path", "归档文件不存在或不是普通文件"),
    };
    let hash = match file_sha256(&path) {
        Ok(hash) => hash,
        Err(_) => return ToolOutcome::fail("hash_failed", "计算文件 SHA-256 失败"),
    };
    let entries = args
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let files = entries
        .iter()
        .filter_map(|entry| {
            let object = entry.as_object()?;
            let path = object.get("path").and_then(Value::as_str)?;
            Some(json!({
                "path": path,
                "size_bytes": object.get("size").and_then(Value::as_i64).unwrap_or(0),
                "is_symlink": object.get("is_symlink").and_then(Value::as_bool).unwrap_or(false),
            }))
        })
        .collect::<Vec<_>>();
    let manifest = json!({
        "schema": "vn_patch_archive_manifest/1",
        "file_name": path.file_name().map(|n| n.to_string_lossy().to_string()),
        "sha256": hash,
        "size_bytes": metadata.len(),
        "file_count": files.len(),
        "files": files,
        "generated_by": "archive.manifest",
    });
    ToolOutcome::ok(json!({
        "manifest": manifest,
        "sha256": hash,
        "size_bytes": metadata.len(),
        "file_name": path.file_name().map(|n| n.to_string_lossy().to_string()),
        "storage_path": relative_to_sandbox(state, &path),
    }))
    .with_evidence(vec![EvidenceRef::file(raw_path, hash)])
}

pub async fn duplicate_check(state: &AppState, args: &Value) -> ToolOutcome {
    let sha256 = opt_str(args, "sha256").filter(|value| is_sha256_hex(value));
    let content_hash = opt_str(args, "content_hash");
    let title = opt_str(args, "title");
    let work_title = opt_str(args, "work_title");
    let source_url = opt_str(args, "source_url");
    let mut matches = Vec::new();

    if let Some(sha256) = &sha256 {
        if let Ok(rows) = sqlx::query(
            "SELECT a.id AS archive_id,a.sha256,a.file_name,v.id AS version_id,v.version,p.id AS project_id,p.canonical_name,w.chinese_title,w.original_title
             FROM archives a JOIN patch_versions v ON v.id=a.patch_version_id
             JOIN patch_projects p ON p.id=v.project_id LEFT JOIN works w ON w.id=p.work_id
             WHERE a.sha256=?",
        )
        .bind(sha256)
        .fetch_all(&state.db)
        .await
        {
            for row in rows {
                matches.push(json!({
                    "kind": "archive_sha256",
                    "archive_id": row.get::<String, _>("archive_id"),
                    "project_id": row.get::<String, _>("project_id"),
                    "version_id": row.get::<String, _>("version_id"),
                    "title": row.get::<String, _>("canonical_name"),
                    "work_title": row.get::<Option<String>, _>("chinese_title").or(row.get::<Option<String>, _>("original_title")),
                }));
            }
        }
    }
    if let Some(hash) = &content_hash {
        if let Ok(rows) = sqlx::query(
            "SELECT v.id AS version_id,v.version,p.id AS project_id,p.canonical_name FROM patch_versions v JOIN patch_projects p ON p.id=v.project_id WHERE v.content_hash=?",
        )
        .bind(hash)
        .fetch_all(&state.db)
        .await
        {
            for row in rows {
                matches.push(json!({
                    "kind": "content_hash",
                    "version_id": row.get::<String, _>("version_id"),
                    "project_id": row.get::<String, _>("project_id"),
                    "title": row.get::<String, _>("canonical_name"),
                }));
            }
        }
    }
    for (label, value) in [("title", &title), ("work_title", &work_title)] {
        if let Some(value) = value {
            let pattern = format!("%{}%", value);
            if let Ok(rows) = sqlx::query(
                "SELECT p.id AS project_id,p.canonical_name,w.chinese_title,w.original_title FROM patch_projects p LEFT JOIN works w ON w.id=p.work_id
                 WHERE p.canonical_name LIKE ? COLLATE NOCASE OR w.chinese_title LIKE ? COLLATE NOCASE OR w.original_title LIKE ? COLLATE NOCASE OR w.english_title LIKE ? COLLATE NOCASE LIMIT 10",
            )
            .bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern)
            .fetch_all(&state.db).await {
                for row in rows {
                    matches.push(json!({
                        "kind": format!("{label}_similar"),
                        "project_id": row.get::<String, _>("project_id"),
                        "title": row.get::<String, _>("canonical_name"),
                        "work_title": row.get::<Option<String>, _>("chinese_title").or(row.get::<Option<String>, _>("original_title")),
                    }));
                }
            }
        }
    }
    if let Some(url) = &source_url {
        if let Ok(rows) = sqlx::query(
            "SELECT v.id AS version_id,p.id AS project_id,p.canonical_name FROM patch_versions v JOIN patch_projects p ON p.id=v.project_id WHERE v.source_url=?",
        )
        .bind(url)
        .fetch_all(&state.db)
        .await
        {
            for row in rows {
                matches.push(json!({
                    "kind": "source_url",
                    "version_id": row.get::<String, _>("version_id"),
                    "project_id": row.get::<String, _>("project_id"),
                    "title": row.get::<String, _>("canonical_name"),
                }));
            }
        }
    }
    let more = matches.len() > 20;
    matches.truncate(20);
    ToolOutcome::ok(json!({
        "duplicate": !matches.is_empty(),
        "matches": matches,
        "truncated": more,
    }))
}

pub async fn binary_patcher(state: &AppState, args: &Value) -> ToolOutcome {
    let Some(binary) = state.cfg.agent_binary_patcher.as_deref() else {
        return ToolOutcome::fail(
            "tool_not_configured",
            "未配置 AGENT_BINARY_PATCHER_BIN，无法调用 Binary-Patcher-Rs",
        );
    };
    if !binary.is_file() {
        return ToolOutcome::fail(
            "tool_not_configured",
            "配置的 Binary-Patcher-Rs 可执行文件不存在",
        );
    }
    let action = match req_str(args, "action") {
        Ok(value) if value == "apply" || value == "info" => value,
        Ok(_) => return ToolOutcome::fail("invalid_arguments", "action 只能为 apply 或 info"),
        Err(error) => return error,
    };
    let patch_path = match req_str(args, "patch_path") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let patch = match state.sandbox.resolve_read(&patch_path) {
        Ok(path) => path,
        Err(error) => return ToolOutcome::fail("invalid_path", format!("补丁路径无效：{error}")),
    };
    let mut command = tokio::process::Command::new(binary);
    command.arg(action.as_str()).arg("--patch").arg(&patch);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    command.env_clear();
    command.env("PATH", "/usr/bin:/bin");
    if action == "apply" {
        let target_path = match req_str(args, "target_path") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let target = match state.sandbox.resolve_read(&target_path) {
            Ok(path) => path,
            Err(error) => {
                return ToolOutcome::fail("invalid_path", format!("目标路径无效：{error}"))
            }
        };
        let output_path =
            opt_str(args, "output_path").unwrap_or_else(|| "results/patched.bin".into());
        let output = match state.sandbox.resolve_write(&output_path) {
            Ok(path) => path,
            Err(error) => {
                return ToolOutcome::fail("invalid_path", format!("输出路径无效：{error}"))
            }
        };
        command
            .arg("--target")
            .arg(&target)
            .arg("--output")
            .arg(&output);
    }
    let child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return ToolOutcome::fail("process_failed", "启动 Binary-Patcher-Rs 失败"),
    };
    let output =
        match tokio::time::timeout(Duration::from_secs(180), child.wait_with_output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(_)) => return ToolOutcome::fail("process_failed", "Binary-Patcher-Rs 运行失败"),
            Err(_) => return ToolOutcome::fail("process_timeout", "Binary-Patcher-Rs 超时"),
        };
    let stdout = truncate(&String::from_utf8_lossy(&output.stdout), 20_000);
    let stderr = truncate(&String::from_utf8_lossy(&output.stderr), 8_000);
    if !output.status.success() {
        return ToolOutcome::fail_details(
            "binary_patcher_failed",
            "Binary-Patcher-Rs 返回非零状态",
            false,
            json!({"status": output.status.code(), "stdout": stdout, "stderr": stderr}),
        );
    }
    ToolOutcome::ok(json!({
        "action": action,
        "status": output.status.code(),
        "stdout": stdout,
        "stderr": stderr,
    }))
}

fn relative_to_sandbox(state: &AppState, path: &Path) -> String {
    path.strip_prefix(state.sandbox.root())
        .unwrap_or(path)
        .display()
        .to_string()
}

fn file_sha256(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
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

fn safe_file_name(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric()
                || matches!(ch, '.' | '-' | '_' | ' ' | '(' | ')' | '[' | ']')
            {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    let limited: String = trimmed.chars().take(160).collect();
    if limited.is_empty() {
        "download.bin".into()
    } else {
        limited
    }
}

pub fn safe_entry_path(name: &str) -> bool {
    if name.contains('\0') || name.contains('\\') {
        return false;
    }
    let path = PathBuf::from(name);
    if path.is_absolute() {
        return false;
    }
    !path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn is_text_candidate(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    (base.contains("readme")
        || base.contains("changelog")
        || base.contains("changes")
        || base.contains("更新")
        || base.contains("说明")
        || base.contains("版本")
        || base.ends_with(".txt")
        || base.ends_with(".md"))
        && base.len() <= 200
}

fn truncate(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let mut out: String = value.chars().take(limit).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_download_never_commits_partial_bytes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 200\r\n\r\nabc")
                .await
                .unwrap();
            socket.shutdown().await.unwrap();
        });
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap();
        let outcome = save_download(response, &dir.path().join("a.zip"), 1024)
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(outcome.error_code(), Some("download_interrupted"));
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn entry_path_safety_rejects_traversal() {
        assert!(safe_entry_path("patch/readme.txt"));
        assert!(!safe_entry_path("../etc/passwd"));
        assert!(!safe_entry_path("/etc/passwd"));
        assert!(!safe_entry_path("a/../../b"));
        assert!(!safe_entry_path("a\\b"));
    }

    #[test]
    fn zip_inspection_detects_traversal_and_reads_readme() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.zip");
        {
            let file = File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("README.md", options).unwrap();
            zip.write_all(b"# Demo\n\n\xe6\x9b\xb4\xe6\x96\xb0\xe6\x97\xa5\xe5\xbf\x97")
                .unwrap();
            zip.start_file("../escape.txt", options).unwrap();
            zip.write_all(b"bad").unwrap();
            zip.finish().unwrap();
        }
        let result = inspect_zip(&path, 100, 1024 * 1024, true).unwrap();
        assert_eq!(result["format"], "zip");
        assert_eq!(result["safety"]["path_traversal"], true);
        assert!(result["texts"]["README.md"]
            .as_str()
            .unwrap()
            .contains("Demo"));
        assert_eq!(result["extracted"], false);
    }
}
