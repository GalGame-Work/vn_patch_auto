// SPDX-License-Identifier: MPL-2.0
//! Single-use decoder. Output is length-delimited, never terminal or line parsed.
use super::{isolation, rar, volumes::Parts};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::io::{self, BufReader, Read, Write};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub paths: Vec<String>,
    pub format: String,
    pub spanned: bool,
    pub offset: u64,
    pub memory: u64,
    pub seconds: u64,
    pub expanded: u64,
    pub patcher: Option<String>,
}

pub fn worker() -> ! {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    if io::BufRead::read_line(&mut input, &mut line).is_err() {
        std::process::exit(20)
    }
    let req: Request = serde_json::from_str(&line).unwrap();
    if isolation::confine(
        req.memory,
        req.seconds,
        req.patcher.as_deref(),
        if req.patcher.is_some() {
            req.expanded
        } else {
            0
        },
    )
    .is_err()
    {
        std::process::exit(21)
    }
    if let Some(bin) = req.patcher {
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(bin)
            .args(["--mode", "stream", &req.format, "old", "input", "output"])
            .exec();
        std::process::exit(26)
    }
    let mut secret = Zeroizing::new(String::new());
    if input.take(1025).read_to_string(&mut secret).is_err() || secret.len() > 1024 {
        std::process::exit(23)
    }
    println!("VN2");
    if decode(&req, &secret).is_err() {
        std::process::exit(25)
    }
    if end().is_err() || io::stdout().flush().is_err() {
        std::process::exit(25)
    }
    std::process::exit(0)
}

#[cfg(test)]
#[test]
#[ignore = "subprocess entry only"]
fn sandbox_child() {
    worker()
}

pub fn begin(name: &str, dir: bool, special: bool, encrypted: bool, size: u64) -> io::Result<()> {
    if special {
        std::process::exit(27);
    }
    chunk(&serde_json::to_vec(&(name, dir, encrypted, size))?)
}
pub fn chunk(data: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(&(data.len() as u32).to_be_bytes())?;
    out.write_all(data)
}
pub fn end() -> io::Result<()> {
    chunk(&[])
}
fn send(reader: &mut dyn Read) -> io::Result<()> {
    let mut buf = vec![0; 131072];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return end();
        }
        chunk(&buf[..n])?;
    }
}
fn special(mode: u32) -> bool {
    !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000)
}

fn decode(req: &Request, secret: &str) -> Result<()> {
    let fmt = req.format.as_str();
    if fmt.starts_with("rar") {
        return rar::decode(&req.paths[0], secret, req.paths.len());
    }
    let input = BufReader::with_capacity(131072, Parts::open(&req.paths, req.offset, req.spanned)?);
    match fmt {
        "zip" => {
            let mut z = zip::ZipArchive::new(input)?;
            if z.has_duplicate_names() {
                std::process::exit(28)
            }
            z.validate_header_consistency()?;
            ensure!(!z.has_overlapping_entries()?);
            for i in 0..z.len() {
                let raw = z.by_index_raw(i)?;
                let encrypted = raw.encrypted();
                begin(
                    &raw.name()?,
                    raw.is_dir(),
                    raw.is_symlink() || special(raw.unix_mode().unwrap_or(0)),
                    encrypted,
                    raw.size(),
                )?;
                drop(raw);
                let mut e = if encrypted {
                    if secret.is_empty() {
                        std::process::exit(22)
                    }
                    z.by_index_decrypt(i, secret.as_bytes())
                        .unwrap_or_else(|_| std::process::exit(23))
                } else {
                    z.by_index(i)?
                };
                send(&mut e)?;
            }
        }
        "7z" => {
            use sevenz_rust2::{ArchiveReader, Error};
            let check = |err| match err {
                Error::PasswordRequired | Error::MaybeBadPassword(_) => {
                    std::process::exit(if secret.is_empty() { 22 } else { 23 })
                }
                other => other,
            };
            let mut z = ArchiveReader::new(input, secret.into()).map_err(check)?;
            z.set_thread_count(1);
            let encrypted = (0..z.archive().files.len()).any(|i| z.archive().is_file_encrypted(i));
            z.for_each_entries_with_decision_allowing_surplus(|e, r| {
                begin(
                    e.name(),
                    e.is_directory(),
                    e.is_anti_item()
                        || special(e.windows_attributes() >> 16)
                        || e.windows_attributes() & 0x400 != 0,
                    encrypted,
                    e.size(),
                )?;
                send(r)?;
                Ok(sevenz_rust2::EntryDecision::Continue)
            })
            .map_err(check)?;
        }
        "tar" | "tar.gz" | "tar.xz" | "tar.bz2" => {
            let reader: Box<dyn Read> = match fmt {
                "tar.gz" => Box::new(flate2::read::MultiGzDecoder::new(input)),
                "tar.bz2" => Box::new(bzip2::read::MultiBzDecoder::new(input)),
                "tar.xz" => Box::new(xz2::read::XzDecoder::new_multi_decoder(input)),
                _ => Box::new(input),
            };
            let mut t = tar::Archive::new(reader.take(req.expanded.saturating_add(128 << 20)));
            for e in t.entries()? {
                let mut e = e?;
                let ty = e.header().entry_type();
                begin(
                    std::str::from_utf8(&e.path_bytes())?,
                    ty.is_dir(),
                    !ty.is_dir() && !ty.is_file(),
                    false,
                    e.size(),
                )?;
                send(&mut e)?;
            }
            let mut rest = t.into_inner();
            let mut buf = [0; 8192];
            let mut padding = 0;
            loop {
                let n = rest.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                ensure!(buf[..n].iter().all(|b| *b == 0));
                padding += n;
            }
            ensure!(padding >= 512 && padding % 512 == 0 && rest.limit() > 0);
        }
        _ => anyhow::bail!("unsupported archive"),
    }
    Ok(())
}
