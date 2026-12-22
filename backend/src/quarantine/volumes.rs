// SPDX-License-Identifier: MPL-2.0
use anyhow::{ensure, Result};
use regex::Regex;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    sync::LazyLock,
};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, PartialEq)]
pub struct Volume {
    pub key: String,
    pub index: u32,
    pub style: &'static str,
    pub suffix: String,
}

pub fn volume(name: &str) -> Result<Volume> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(.+?)(?:\.part([0-9]+)\.rar|\.r([0-9]{2,})|\.(7z|zip)\.([0-9]{3,})|\.z([0-9]{2,})|\.(rar|zip))$").unwrap()
    });
    let name = name.nfkc().collect::<String>().to_lowercase();
    let Some(c) = RE.captures(&name) else {
        return Ok(Volume {
            key: name,
            index: 1,
            style: "single",
            suffix: String::new(),
        });
    };
    let (style, index, ext) = if let Some(n) = c.get(2) {
        ("part", n.as_str().parse()?, "rar")
    } else if let Some(n) = c.get(3) {
        (
            "old",
            n.as_str()
                .parse::<u32>()?
                .checked_add(2)
                .ok_or_else(|| anyhow::anyhow!("卷号溢出"))?,
            "rar",
        )
    } else if let Some(n) = c.get(5) {
        ("split", n.as_str().parse()?, &c[4])
    } else if let Some(n) = c.get(6) {
        ("spanned", n.as_str().parse()?, "zip")
    } else if &c[7] == "rar" {
        ("old", 1, "rar")
    } else {
        ("spanned", u32::MAX, "zip")
    };
    ensure!(
        index > 0 && (index <= 1024 || (index == u32::MAX && c.get(7).is_some())),
        "卷号异常"
    );
    Ok(Volume {
        key: format!("{}.{ext}", &c[1]),
        index,
        style,
        suffix: name[c[1].len()..].to_owned(),
    })
}

/// Logical read/seek over .001 parts. ZIP spanning uses disk-relative offsets,
/// translated in the read view only. No changes to source bytes or payload CRCs.
pub struct Parts {
    files: Vec<(u64, File)>,
    len: u64,
    pos: u64,
    offset: u64,
    edits: std::collections::BTreeMap<u64, u8>,
}
impl Parts {
    pub fn open(paths: &[String], offset: u64, spanned: bool) -> Result<Self> {
        let mut files = Vec::new();
        let mut size = 0;
        for path in paths {
            let file = File::open(path)?;
            files.push((size, file));
            size += files.last().unwrap().1.metadata()?.len();
        }
        ensure!(size > offset);
        let mut result = Self {
            files,
            len: size - offset,
            pos: 0,
            offset,
            edits: Default::default(),
        };
        if spanned {
            result.normalize_zip()?;
        }
        if offset > 0 {
            ensure!(paths.len() == 1);
        }
        Ok(result)
    }
    fn normalize_zip(&mut self) -> Result<()> {
        let mut tail = vec![0; self.len.min(65557) as usize];
        self.seek(SeekFrom::End(-(tail.len() as i64)))?;
        self.read_exact(&mut tail)?;
        let at = tail
            .windows(4)
            .rposition(|x| x == b"PK\x05\x06")
            .ok_or_else(|| anyhow::anyhow!("missing ZIP end"))?;
        let base = self.len - (tail.len() - at) as u64;
        let e = &tail[at..];
        ensure!(e.len() >= 22);
        let word = |bytes: &[u8], i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]) as usize;
        let dword =
            |bytes: &[u8], i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as u64;
        ensure!(
            word(e, 4) + 1 == self.files.len()
                && word(e, 10) < 65535
                && word(e, 20) + 22 == e.len()
        );
        let offset = |disk, off| -> Result<u64> {
            let (start, _) = self
                .files
                .get(disk)
                .ok_or_else(|| anyhow::anyhow!("invalid disk"))?;
            Ok(*start + off)
        };
        let mut pos = offset(word(e, 6), dword(e, 16))?;
        ensure!(pos + dword(e, 12) == base);
        let mut fix = |at: u64, data: &[u8]| self.edits.extend((at..).zip(data.iter().copied()));
        fix(base + 4, &[0; 4]);
        fix(base + 8, &e[10..12]);
        fix(base + 16, &u32::try_from(pos)?.to_le_bytes());
        // Decode fixed-size directory headers using the physical view.
        for _ in 0..word(e, 10) {
            let mut h = [0; 46];
            let mut cursor = pos;
            let mut dst = &mut h[..];
            while !dst.is_empty() {
                let i = self.files.partition_point(|(p, _)| *p <= cursor) - 1;
                let (start, f) = &mut self.files[i];
                f.seek(SeekFrom::Start(cursor - *start))?;
                let n = f.read(dst)?;
                ensure!(n > 0);
                cursor += n as u64;
                dst = &mut dst[n..];
            }
            ensure!(&h[..4] == b"PK\x01\x02");
            let local = self
                .files
                .get(word(&h, 34))
                .ok_or_else(|| anyhow::anyhow!("invalid disk"))?
                .0
                + dword(&h, 42);
            ensure!(local < pos);
            fix(pos + 34, &[0, 0]);
            fix(pos + 42, &u32::try_from(local)?.to_le_bytes());
            pos += 46 + (word(&h, 28) + word(&h, 30) + word(&h, 32)) as u64;
        }
        ensure!(pos == base);
        self.pos = 0;
        Ok(())
    }
}
impl Read for Parts {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        let i = self.files.partition_point(|(p, _)| *p <= self.pos) - 1;
        let (start, f) = &mut self.files[i];
        f.seek(SeekFrom::Start(self.pos - *start + self.offset))?;
        let n = f.read(out)?;
        for (pos, b) in self.edits.range(self.pos..self.pos + n as u64) {
            out[(*pos - self.pos) as usize] = *b;
        }
        self.pos += n as u64;
        Ok(n)
    }
}
impl Seek for Parts {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}
