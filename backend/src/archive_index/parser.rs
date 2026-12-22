// SPDX-License-Identifier: MPL-2.0
//! 只解释可辨识的字段。原始行、字段顺序和未知值始终可回看。
use chrono::NaiveDate;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use unicode_normalization::{char::decompose_compatible, UnicodeNormalization};

static FIELD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\[［]([^\[\]［］]*)[\]］]").unwrap());
static VOLUME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^part([0-9]+)$").unwrap());
static IDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^v[0-9]+(?:\s*[&＆,，、+]\s*v[0-9]+)*$").unwrap());
static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:v|beta)?[0-9]+(?:\.[0-9]+)*[a-z]?$").unwrap());
static JOINED_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+组)(V[0-9]+(?:\.[0-9]+)*)$").unwrap());
static PLATFORM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:windows(?: [0-9]+)?|win(?:32|64)?|pc|mac(?: ?os(?: x)?)?|linux|dos|android|ios|playstation (?:[1-5]|vita|portable)|ps(?:[1-5]|p|vita)|nintendo (?:switch|3?ds)|switch|ns|xbox(?: 360| one)?)$").unwrap()
});

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Fields {
    pub brand: Option<String>,
    pub released: Option<String>,
    pub title: Option<String>,
    pub vndb_ids: Vec<String>,
    pub platforms: Vec<String>,
    pub groups: Vec<String>,
    pub versions: Vec<String>,
    pub dates: Vec<String>,
    pub languages: Vec<String>,
    pub editions: Vec<String>,
    pub extra: Vec<String>,
    pub issues: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub line_no: usize,
    pub raw_line: String,
    pub file_name: String,
    pub format: String,
    pub status: &'static str,
    pub volume_set: Option<String>,
    pub volume_no: Option<u32>,
    pub fields: Fields,
}

/// 只展开全半角字符，再合成片假名浊音等组合字符。保留标点、圈号、罗马数字和大小写。
/// 仅用于比对或识别后缀，必须先切分原始路径，以免把署名中的 `／` 当成目录分隔符。
pub(crate) fn fold_width(value: &str) -> String {
    if value.is_ascii() {
        return value.to_owned();
    }
    let mut folded = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\u{3000}' | '\u{ff01}'..='\u{ffee}' => decompose_compatible(c, |ch| folded.push(ch)),
            _ => folded.push(c),
        }
    }
    folded.nfc().collect()
}

fn missing(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_uppercase().as_str(),
        "" | "NO DATA" | "NO NAME" | "UNKNOWN" | "未知" | "未知汉化组" | "不详" | "不明"
    )
}

fn date(value: &str, label: &str, f: &mut Fields) -> Option<String> {
    if missing(value)
        || value.len() != 8
        || !value.bytes().all(|c| c.is_ascii_digit())
        || NaiveDate::parse_from_str(value, "%Y%m%d").is_err()
    {
        f.issues.push(format!("{label}缺失或无效（{value}）"));
        return None;
    }
    Some(value.into())
}

fn parts(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(['&', '＆', ',', '，', '、', '+'])
        .map(str::trim)
}

fn credits(value: &str, f: &mut Fields) {
    for credit in value.split(['×', '＆', '&']).map(str::trim) {
        if missing(credit) {
            f.issues.push("汉化组未知".into());
        } else if let Some(pair) = JOINED_VERSION.captures(credit) {
            f.groups.push(pair[1].into());
            f.versions.push(pair[2].into());
            f.issues.push("署名和版本之间缺少分隔符".into());
        } else if credit.contains(',') && credit.split(',').all(|s| VERSION.is_match(s)) {
            f.versions.extend(credit.split(',').map(str::to_owned));
        } else if VERSION.is_match(credit)
            && (!f.groups.is_empty() || credit.starts_with(['V', 'v']))
        {
            f.versions.push(credit.to_owned());
        } else if f.groups.is_empty()
            || credit.ends_with(['组', '化', '植'])
            || value.contains('×') && !credit.starts_with(['v', 'V'])
        {
            f.groups.push(credit.into());
        } else {
            f.extra.push(credit.into());
            f.issues.push(format!("版本或署名待核对（{credit}）"));
        }
    }
    if f.versions.len() > 1 {
        f.issues.push("多个版本标记，需核对对应关系".into());
    }
}

pub(crate) fn parse_fields(stem: &str, f: &mut Fields) {
    let cleaned = stem.replace(['\u{200b}', '\u{feff}'], "");
    if cleaned != stem {
        f.issues.push("字段含不可见字符".into());
    }
    let fields = FIELD.captures_iter(&cleaned).collect::<Vec<_>>();
    let Some(anchor) = fields.iter().position(|cap| IDS.is_match(cap[1].trim())) else {
        f.issues.push("未找到标准 VNDB 字段".into());
        return;
    };
    for id in parts(&fields[anchor][1]) {
        let id = id.to_ascii_lowercase();
        if !f.vndb_ids.contains(&id) {
            f.vndb_ids.push(id);
        }
    }
    let mut title = String::new();
    if anchor >= 2 && fields[0].get(0).unwrap().start() == 0 {
        let brand = fields[0][1].trim();
        if !missing(brand) {
            f.brand = Some(brand.into());
        } else {
            f.issues.push("品牌未知".into());
        }
        f.released = date(fields[1][1].trim(), "发售日", f);
        title = cleaned[fields[1].get(0).unwrap().end()..fields[anchor].get(0).unwrap().start()]
            .trim()
            .into();
    } else {
        f.issues.push("缺少可辨识的品牌或发售日".into());
        let prefix = cleaned[..fields[anchor].get(0).unwrap().start()].trim();
        if !prefix.contains(['[', '［']) {
            title = prefix.into();
        }
    }
    let mut end = fields[anchor].get(0).unwrap().end();
    let mut rest = Vec::new();
    for cap in &fields[anchor + 1..] {
        let whole = cap.get(0).unwrap();
        let gap = cleaned[end..whole.start()].trim();
        if !gap.is_empty() {
            if title.is_empty() {
                title = gap.into();
            } else {
                f.extra.push(gap.into());
                f.issues.push("字段之间存在未识别文本".into());
            }
        }
        end = whole.end();
        let value = cap[1].trim();
        if value.eq_ignore_ascii_case("steam") {
            f.editions.push(value.into());
        } else if parts(value).all(|s| {
            matches!(
                s.to_ascii_uppercase().as_str(),
                "CHS" | "CHT" | "JPN" | "ENG" | "KOR" | "ZHS" | "ZHT"
            )
        }) {
            f.languages
                .extend(parts(value).map(str::to_ascii_uppercase));
        } else if value == "WindowsLinuxMac OS" {
            f.platforms
                .extend(["Windows".into(), "Linux".into(), "Mac OS".into()]);
            f.issues.push("平台之间缺少分隔符".into());
        } else if parts(value).all(|part| PLATFORM.is_match(part)) {
            f.platforms.extend(parts(value).map(str::to_owned));
        } else if VERSION.is_match(value) && value.starts_with(['V', 'v']) {
            f.versions.push(value.into());
        } else {
            rest.push(value);
        }
    }
    let tail = cleaned[end..].trim();
    if !tail.is_empty() {
        f.extra.push(tail.into());
        f.issues.push("未识别的文件名后缀".into());
    }
    if !missing(&title) {
        f.title = Some(title);
    } else {
        f.issues.push("标题缺失".into());
    }
    if f.languages.is_empty() {
        f.issues.push("语言标记缺失或未识别".into());
    }
    if f.platforms.is_empty() {
        f.issues.push("平台缺失".into());
    }
    // 两种次序均存在。先认日期形状，再按位置处理 NO DATA，不能猜测月份或日。
    let index = rest
        .iter()
        .position(|v| {
            parts(v).all(|s| {
                (6..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit() || b == b'X')
            })
        })
        .or_else(|| rest.iter().rposition(|s| missing(s)));
    if let Some(i) = index {
        for text in parts(rest.remove(i)) {
            if let Some(d) = date(text, "汉化日", f) {
                f.dates.push(d);
            }
        }
    } else {
        f.issues.push("汉化日缺失".into());
    }
    if f.platforms.is_empty() && rest.len() > 1 {
        f.issues.push("平台和署名对应关系不明".into());
        f.extra.extend(rest.into_iter().map(str::to_owned));
        return;
    }
    if rest.is_empty() {
        f.issues.push("汉化组缺失".into());
    } else {
        credits(rest.remove(0), f);
    }
    for unknown in rest {
        f.extra.push(unknown.into());
        f.issues.push(format!("未识别字段（{unknown}）"));
    }
}

/// 频道原文可能保留标题中的 `/`，不能像清单路径那样切掉前缀。
pub(crate) fn caption(line: &str) -> Option<Fields> {
    if !line.starts_with(['[', '［']) || FIELD.find_iter(line).take(5).count() < 5 {
        return None;
    }
    let mut fields = Fields::default();
    parse_fields(line, &mut fields);
    (!fields.vndb_ids.is_empty() && fields.title.is_some()).then_some(fields)
}

pub fn parse(line_no: usize, raw: &str) -> Entry {
    let name = raw
        .trim_start_matches('\u{feff}')
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let (mut stem, extension) = name.rsplit_once(['.', '．']).unwrap_or((name, ""));
    let format = fold_width(extension).to_ascii_lowercase();
    let mut entry = Entry {
        line_no,
        raw_line: raw.into(),
        file_name: name.into(),
        format,
        status: "auxiliary",
        volume_set: None,
        volume_no: None,
        fields: Fields::default(),
    };
    if !matches!(entry.format.as_str(), "rar" | "zip" | "7z") {
        if !matches!(
            entry.format.as_str(),
            "txt" | "py" | "md" | "bat" | "sh" | "ps1"
        ) {
            entry.status = "unparsed";
            entry.fields.issues.push("未知记录类型".into());
        }
        return entry;
    }
    if let Some((prefix, suffix)) = stem.rsplit_once(['.', '．']) {
        if let Some(cap) = VOLUME.captures(&fold_width(suffix)) {
            entry.volume_set = Some(format!("{prefix}.{}", entry.format));
            entry.volume_no = cap[1].parse().ok().filter(|n| *n > 0);
            if entry.volume_no.is_none() {
                entry.fields.issues.push("无效分卷号".into());
            }
            stem = prefix;
        }
    }
    parse_fields(stem, &mut entry.fields);
    entry.status = if entry.fields.issues.is_empty() {
        "parsed"
    } else if entry.fields.title.is_none() && entry.fields.vndb_ids.is_empty() {
        "unparsed"
    } else {
        "partial"
    };
    entry
}

/// 目录行可以由同一份清单中的子路径证明。双语目录标签沿用全角斜线。
pub fn directory_marker(raw: &str, parents: &std::collections::HashSet<&str>) -> bool {
    let path = raw.trim().trim_start_matches('\u{feff}');
    path == "删除旧文件"
        || parents.contains(path)
        || path.rsplit_once(['/', '\\']).is_some_and(|(parent, leaf)| {
            leaf.split_once('／')
                .is_some_and(|(label, translation)| label == parent && !translation.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn width_keys_preserve_symbols_and_original_archive_names() {
        assert_eq!(fold_width("Ａｂ３　ｶﾞｯﾂﾎﾟｰｽﾞ！？／："), "Ab3 ガッツポーズ!?/:");
        assert_ne!(fold_width("①Ⅳ"), fold_width("1IV"));
        assert_ne!(fold_width("Ｒｅｗｒｉｔｅ＋"), fold_width("Rewrite"));
        let stem = "[社][20220101]Ａ／Ｂ[v1][Windows][Can／need][20230101][CHS]";
        let name = format!("{stem}．ｐａｒｔ０２．ＲＡＲ");
        let raw = format!("目录/{name}");
        let entry = parse(1, &raw);
        assert_eq!(entry.raw_line, raw);
        assert_eq!(entry.file_name, name);
        assert_eq!(entry.volume_no, Some(2));
        assert_eq!(entry.volume_set, Some(format!("{stem}.rar")));
        assert_eq!(entry.fields.title.as_deref(), Some("Ａ／Ｂ"));
        assert_eq!(entry.fields.groups, ["Can／need"]);
    }

    #[test]
    fn missing_or_reordered_platform_does_not_shift_other_fields() {
        let parse_tail = |tail: &str| {
            parse(
                1,
                &format!("[社][20010101]作品[v123]{tail}[20250101][CHS].rar"),
            )
        };
        let missing = parse_tail("[甲组&V1.2]");
        assert_eq!(missing.status, "partial");
        assert!(missing.fields.platforms.is_empty());
        assert_eq!(missing.fields.groups, ["甲组"]);
        let reordered = parse_tail("[甲组&V1.2][Windows][Linux]");
        assert_eq!(reordered.status, "parsed");
        assert_eq!(reordered.fields.platforms, ["Windows", "Linux"]);
        let unknown = parse_tail("[未识别][甲组]");
        assert_eq!(unknown.status, "partial");
        assert!(unknown.fields.groups.is_empty() && unknown.fields.platforms.is_empty());
        assert_eq!(unknown.fields.extra, ["未识别", "甲组"]);
    }
    #[test]
    fn historical_variants() {
        let e = parse(
            1,
            r"目录\[elf][19990226]遺作 リニューアル[v47667&V2340][Windows][paulooo×宋博虎个人汉化&V1.0][20171116][CHS].rar",
        );
        assert_eq!(e.fields.vndb_ids, ["v47667", "v2340"]);
        assert_eq!(e.fields.groups, ["paulooo", "宋博虎个人汉化"]);
        assert_eq!(e.fields.versions, ["V1.0"]);
        let e=parse(1,"[Studio e.go!][20060428][v621][Windows][AUGUST中文化委员会][V1.0.0.1001][20131030]IZUMO2 学園狂想曲[CHS].rar");
        assert_eq!(e.fields.title.as_deref(), Some("IZUMO2 学園狂想曲"));
        assert_eq!(e.fields.versions, ["V1.0.0.1001"]);
        let e=parse(1,"[夜のひつじ][20150827]世界の始まりゴッコ[v24279][Windows][20250402][7／9工作室][CHS].rar");
        assert_eq!(e.fields.groups, ["7／9工作室"]);
        assert_eq!(e.fields.dates, ["20250402"]);
        let e=parse(1,"[品牌][20010203]タイトル[外伝]（！）[v17][Windows&Mac&Linux][NO DATA][202102XX][steam][CHS&CHT].part02.rar");
        assert_eq!(e.status, "partial");
        assert_eq!(e.fields.title.as_deref(), Some("タイトル[外伝]（！）"));
        assert_eq!(e.fields.platforms, ["Windows", "Mac", "Linux"]);
        assert_eq!(e.fields.languages, ["CHS", "CHT"]);
        assert_eq!(e.volume_no, Some(2));
        assert!(
            e.fields.groups.is_empty() && e.fields.dates.is_empty() && e.fields.versions.is_empty()
        );
        assert_eq!(parse(1, "增量.rar").status, "unparsed");
        assert_eq!(parse(1, "删除旧文件\\delete_old.py").status, "auxiliary");
    }
}
