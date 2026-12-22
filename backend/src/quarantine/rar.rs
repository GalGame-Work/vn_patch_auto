// SPDX-License-Identifier: MPL-2.0
// UnRAR source code may be used in any software to handle
// RAR archives without limitations free of charge, but cannot be
// used to develop RAR (WinRAR) compatible archiver and to
// re-create RAR compression algorithm, which is proprietary.
// Distribution of modified UnRAR source code in separate form
// or as a part of other software is permitted, provided that
// full text of this paragraph, starting from "UnRAR source code"
// words, is included in license, or in documentation if license
// is not available, and in source code comments of resulting package.

//! RAR_TEST delivers decompressed blocks to the caller without extracting paths.
use super::decoder::{begin, chunk, end};
use anyhow::{ensure, Result};
use std::{ffi::CString, ptr};
use unrar_ng_sys::*;

struct Context<'a> {
    secret: &'a str,
    missing: bool,
    changes: usize,
}
extern "C" fn callback(msg: UINT, user: LPARAM, p: LPARAM, n: LPARAM) -> i32 {
    // SAFETY: the synchronous unrar call borrows Context and supplies buffers valid
    // only for this callback. The DLL passes capacity in characters including NUL.
    unsafe {
        let ctx = &mut *(user as *mut Context<'_>);
        match msg {
            UCM_CHANGEVOLUME | UCM_CHANGEVOLUMEW if n == RAR_VOL_ASK => {
                ctx.missing = true;
                return -1;
            }
            UCM_CHANGEVOLUMEW => ctx.changes += 1,
            UCM_CHANGEVOLUME => (),
            UCM_PROCESSDATA if p != 0 && n > 0 => {
                for bytes in std::slice::from_raw_parts(p as *const u8, n as usize).chunks(131072) {
                    if chunk(bytes).is_err() {
                        return -1;
                    }
                }
            }
            UCM_NEEDPASSWORDW
                if !ctx.secret.is_empty() && p != 0 && n > ctx.secret.chars().count() as i64 =>
            {
                for (i, c) in ctx.secret.chars().chain(['\0']).enumerate() {
                    (p as *mut WCHAR).add(i).write(c as WCHAR);
                }
            }
            UCM_NEEDPASSWORD if !ctx.secret.is_empty() && p != 0 && n > ctx.secret.len() as i64 => {
                ptr::copy_nonoverlapping(ctx.secret.as_ptr(), p as *mut u8, ctx.secret.len());
                (p as *mut u8).add(ctx.secret.len()).write(0);
            }
            _ => return -1,
        }
    }
    1
}

fn check(code: i32, ctx: &Context<'_>) -> Result<()> {
    if ctx.missing {
        std::process::exit(24)
    }
    match code {
        ERAR_SUCCESS => Ok(()),
        ERAR_MISSING_PASSWORD | ERAR_BAD_PASSWORD => {
            std::process::exit(if ctx.secret.is_empty() { 22 } else { 23 })
        }
        _ => anyhow::bail!("RAR verification failed"),
    }
}

pub fn decode(name: &str, secret: &str, parts: usize) -> Result<()> {
    let name = CString::new(name)?;
    let mut context = Context {
        secret,
        missing: false,
        changes: 0,
    };
    let mut options = OpenArchiveDataEx::new(name.as_ptr(), RAR_OM_EXTRACT);
    options.callback = Some(callback);
    options.user_data = ptr::addr_of_mut!(context) as LPARAM;
    // SAFETY: libunrar's packed header and options live through each call. No
    // pointer escapes the worker. Only RAR_TEST is used, never RAR_EXTRACT.
    unsafe {
        let h = RAROpenArchiveEx(ptr::addr_of_mut!(options));
        check(options.open_result as i32, &context)?;
        ensure!(!h.is_null());
        if options.flags & ROADF_VOLUME != 0 && options.flags & ROADF_FIRSTVOLUME == 0 {
            std::process::exit(24)
        }
        loop {
            let mut hdr = HeaderDataEx::default();
            let code = RARReadHeaderEx(h, ptr::addr_of_mut!(hdr));
            if code == ERAR_END_ARCHIVE {
                break;
            }
            check(code, &context)?;
            let chars = hdr.filename_w;
            let len = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
            ensure!(len < 1023 && hdr.flags & RHDF_SPLITBEFORE == 0);
            let path = chars[..len]
                .iter()
                .map(|c| char::from_u32(*c as u32))
                .collect::<Option<String>>()
                .ok_or_else(|| anyhow::anyhow!("invalid name"))?;
            let dir = hdr.flags & RHDF_DIRECTORY != 0;
            let special = hdr.redir_type != 0
                || (hdr.host_os == 3
                    && !matches!(hdr.file_attr & 0o170000, 0 | 0o100000 | 0o040000));
            let encrypted =
                hdr.flags & RHDF_ENCRYPTED != 0 || options.flags & ROADF_ENCHEADERS != 0;
            begin(
                &path,
                dir,
                special,
                encrypted,
                (hdr.unp_size_high as u64) << 32 | hdr.unp_size as u64,
            )?;
            let code = RARProcessFile(h, RAR_TEST, ptr::null_mut(), ptr::null_mut());
            check(code, &context)?;
            end()?;
        }
        check(RARCloseArchive(h), &context)?;
    }
    ensure!(
        !context.missing && context.changes + 1 == parts,
        "unexpected volumes"
    );
    Ok(())
}
