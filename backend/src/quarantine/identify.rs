// SPDX-License-Identifier: MPL-2.0
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

pub fn safe_entry_path(name: &str) -> bool {
    // Japanese titles often contain full-width punctuation. Preserve it as data.
    // Check the normalized form for traversal, drive paths and device names too.
    let normalized = name.nfkc().collect::<String>();
    let normalized = normalized.strip_suffix('/').unwrap_or(&normalized);
    name.len() <= 2048
        && !name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        && name
            .split('/')
            .all(|part| part.encode_utf16().count() <= 255)
        && normalized.split('/').count() <= 64
        && normalized.split('/').all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase();
            !part.is_empty()
                && !part.ends_with([' ', '.'])
                && !part.contains('\\')
                && !(part.as_bytes().get(1) == Some(&b':')
                    && part.as_bytes()[0].is_ascii_alphabetic())
                && !part.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
                && !matches!(
                    stem.as_str(),
                    "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
                )
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
        })
}

pub fn archive(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"Rar!\x1a\x07\x01\0") {
        Some("rar5")
    } else if b.starts_with(b"Rar!\x1a\x07\0") {
        Some("rar4")
    } else if b.starts_with(b"7z\xbc\xaf\x27\x1c") {
        Some("7z")
    } else if b.starts_with(b"PK\x03\x04")
        || b.starts_with(b"PK\x05\x06")
        || b.starts_with(b"PK\x07\x08")
    {
        Some("zip")
    } else if b.get(257..262) == Some(b"ustar") {
        Some("tar")
    } else if b.starts_with(&[31, 139]) {
        Some("tar.gz")
    } else if b.starts_with(b"BZh") {
        Some("tar.bz2")
    } else if b.starts_with(b"\xfd7zXZ\0") {
        Some("tar.xz")
    } else {
        None
    }
}

/// Remove explicit credential declarations before sending untrusted prose to a model.
pub fn redact(text: &str) -> String {
    static MARKER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(密码|密碼|解压码|解壓碼|password|passphrase|パスワード|解凍パス|\b(?:pwd|pass|token|credential|api[_-]?key|secret)["']?\s*[:=：])"#).unwrap()
    });
    if !MARKER.is_match(text) {
        return text.into();
    }
    let mut next = false;
    text.lines()
        .map(|line| {
            let matched = MARKER.is_match(line);
            let hide = next || matched;
            if matched {
                next = line.trim_end().ends_with([':', '：', '='])
                    || line.trim().chars().count() <= 10;
            } else if !line.trim().is_empty() {
                next = false;
            }
            if hide {
                "[凭据行已隐藏]"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn text(bytes: &[u8]) -> Value {
    use encoding_rs::*;
    let (encoding, skip, confidence) = if let Some((enc, n)) = Encoding::for_bom(bytes) {
        (enc, n, "bom")
    } else if bytes.len() > 4
        && bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count() > bytes.len() / 4
    {
        (UTF_16LE, 0, "heuristic")
    } else if bytes.len() > 4
        && bytes.iter().step_by(2).filter(|b| **b == 0).count() > bytes.len() / 4
    {
        (UTF_16BE, 0, "heuristic")
    } else if std::str::from_utf8(bytes).is_ok() {
        (UTF_8, 0, "valid_utf8")
    } else {
        let mut d = chardetng::EncodingDetector::new();
        d.feed(bytes, true);
        let (enc, confident) = d.guess_assess(None, true);
        (
            if enc == GBK { GB18030 } else { enc },
            0,
            if confident && bytes.len() >= 64 {
                "heuristic"
            } else {
                "low"
            },
        )
    };
    let (decoded, errors) = encoding.decode_without_bom_handling(&bytes[skip..]);
    let lower = decoded.to_lowercase();
    let deps = [
        "前置",
        "需要",
        "依赖",
        "require",
        "directx",
        "vc++",
        "visual c++",
        ".net",
        "基于",
        "安装原版",
        "要先",
        "本体",
    ]
    .into_iter()
    .filter(|k| lower.contains(k))
    .collect::<Vec<_>>();
    // Keep bytes in the immutable object. Do not echo lines advertising credentials.
    let preview = redact(&decoded);
    json!({"encoding":encoding.name(),"confidence":if errors{"lossy"}else{confidence},"preview":preview.chars().take(8192).collect::<String>(),"redacted":preview!=decoded,"dependencies":deps,"untrusted":true})
}

fn find(b: &[u8], pattern: &[u8]) -> Option<usize> {
    b.windows(pattern.len()).position(|w| w == pattern)
}
fn pe(b: &[u8], len: u64) -> Option<Value> {
    let u16_at = |p: usize| Some(u16::from_le_bytes(b.get(p..p + 2)?.try_into().ok()?));
    let u32_at = |p: usize| Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?));
    let p = u32_at(60)? as usize;
    if b.get(p..p + 4)? != b"PE\0\0" {
        return None;
    }
    let arch = match u16_at(p + 4)? {
        0x14c => "x86",
        0x8664 => "x64",
        0xaa64 => "arm64",
        _ => "unknown",
    };
    let data = p
        + 24
        + match u16_at(p + 24)? {
            0x10b => 96,
            0x20b => 112,
            _ => return None,
        };
    let cert = u32_at(data + 32)? as u64;
    let size = u32_at(data + 36)? as u64;
    let signed = if size == 0 && cert == 0 {
        "absent"
    } else if size >= 8 && cert > 0 && cert + size <= len {
        "present_unverified"
    } else {
        "invalid_range"
    };
    let version = find(b, b"\xbd\x04\xef\xfe").and_then(|v| {
        Some(format!(
            "{}.{}.{}.{}",
            u16_at(v + 10)?,
            u16_at(v + 8)?,
            u16_at(v + 14)?,
            u16_at(v + 12)?
        ))
    });
    let installer = [
        "NullsoftInst",
        "Inno Setup",
        "InstallShield",
        "Windows Installer",
        "NSIS",
    ]
    .into_iter()
    .find(|s| find(b, s.as_bytes()).is_some());
    Some(
        json!({"architecture":arch,"dll":u16_at(p+22)?&0x2000!=0,"sections":u16_at(p+6)?,"signature":signed,"version_hint":version,"resource_rva":u32_at(data+16)?,"installer_hint":installer}),
    )
}

pub fn classify(name: &str, b: &[u8], size: u64) -> (String, Value, bool) {
    let lower = name.to_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or_default();
    let mut meta = json!({"prefix_bytes":b.len()});
    let mut active = matches!(
        ext,
        "exe"
            | "dll"
            | "sys"
            | "ocx"
            | "com"
            | "scr"
            | "lnk"
            | "url"
            | "msi"
            | "bat"
            | "cmd"
            | "ps1"
            | "vbs"
            | "js"
            | "hta"
            | "wsf"
            | "sh"
            | "py"
            | "lua"
            | "rpy"
            | "rpyc"
            | "jar"
            | "apk"
            | "so"
            | "reg"
            | "vbe"
            | "jse"
            | "psm1"
            | "tjs"
            | "pif"
            | "msp"
            | "cpl"
            | "chm"
            | "appimage"
    );
    let kind = if let Some(fmt) = archive(b) {
        meta["archive"] = json!(fmt);
        fmt
    } else if b.starts_with(b"MZ") {
        active = true;
        meta["pe"] = json!(pe(b, size));
        for marker in [&b"Rar!\x1a\x07"[..], b"7z\xbc\xaf\x27\x1c", b"PK\x03\x04"] {
            if let Some(off) = find(b, marker) {
                if let Some(fmt) = archive(&b[off..]) {
                    meta["archive"] = json!(fmt);
                    meta["offset"] = json!(off);
                    break;
                }
            }
        }
        if meta["archive"].is_string() {
            "sfx"
        } else if meta["pe"]["dll"] == true {
            "dll"
        } else {
            "exe"
        }
    } else if b.starts_with(b"\x7fELF") {
        active = true;
        "elf"
    } else if b.starts_with(b"#!") {
        active = true;
        "script"
    } else if b.starts_with(b"HDIFF") {
        "hdiff"
    } else if b.starts_with(b"XP3\r\n \n\x1a") || ext == "xp3" {
        "kirikiri_xp3"
    } else if b.starts_with(b"UnityFS")
        || lower.contains("_data/")
        || matches!(ext, "assets" | "unity3d" | "bundle")
    {
        "unity"
    } else if b.starts_with(b"RPA-") || matches!(ext, "rpa" | "rpy" | "rpyc") {
        "renpy"
    } else if b.starts_with(b"\xd0\xcf\x11\xe0") || ext == "msi" {
        active = true;
        "ole_installer"
    } else if active {
        if matches!(ext, "dll" | "exe" | "so" | "com" | "scr" | "sys") {
            "executable"
        } else {
            "script"
        }
    } else if matches!(
        ext,
        "rar" | "zip" | "7z" | "tar" | "gz" | "bz2" | "xz" | "tgz" | "cab" | "iso"
    ) {
        "unknown_archive"
    } else if matches!(ext, "ttf" | "otf" | "ttc" | "woff" | "woff2") {
        "font"
    } else if matches!(ext, "png" | "bmp" | "jpg" | "jpeg" | "webp" | "tlg" | "gif") {
        "image"
    } else if matches!(ext, "pak" | "arc" | "dat" | "bin") {
        ext
    } else if matches!(
        ext,
        "txt" | "md" | "ini" | "json" | "csv" | "ks" | "tjs" | "srt" | "po" | "xml" | "log"
    ) || ["readme", "说明", "更新", "changelog", "安装", "お読み"]
        .iter()
        .any(|x| lower.contains(x))
    {
        "text"
    } else {
        "unknown"
    };
    if kind == "text" {
        if [
            "password",
            "passphrase",
            "密码",
            "密碼",
            "解压码",
            "パスワード",
            "credential",
            "secret",
        ]
        .iter()
        .any(|s| lower.contains(s))
        {
            meta["sensitive"] = json!(true);
        } else {
            let n = b.len().min(65536);
            meta["text"] = text(&b[..n]);
            if meta["text"]["redacted"] == true {
                meta["sensitive"] = json!(true);
            }
            meta["text"]["truncated"] = json!(
                size > n as u64
                    || meta["text"]["preview"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .count()
                        == 8192
            );
        }
    }
    meta["active"] = json!(active);
    let mut risks = Vec::new();
    if active {
        risks.push("active_content");
    }
    if b.starts_with(b"MZ") && !matches!(ext, "exe" | "dll" | "sys" | "ocx" | "scr" | "cpl") {
        risks.push("disguised_pe");
    }
    if kind == "sfx" {
        risks.push("self_extracting");
    }
    if meta["pe"]["installer_hint"].is_string() || kind == "ole_installer" {
        risks.push("installer");
    }
    if lower.ends_with(".txt.exe") || lower.ends_with(".jpg.exe") || lower.ends_with(".png.scr") {
        risks.push("double_extension");
    }
    if matches!(kind, "unknown_archive" | "unknown") {
        risks.push("unknown_format");
    }
    meta["risks"] = json!(risks);
    (kind.into(), meta, active)
}
