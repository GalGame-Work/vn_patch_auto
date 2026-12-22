// SPDX-License-Identifier: MPL-2.0
//! Applied after exec, before opening inputs. No database, shell, socket or helper process.
use anyhow::{ensure, Result};
use landlock::{
    Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus,
    ABI,
};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule,
};
use std::collections::BTreeMap;

pub fn confine(mem: u64, seconds: u64, executable: Option<&str>, output: u64) -> Result<()> {
    use libc::*;
    for (resource, n) in [
        (RLIMIT_AS, mem),
        (RLIMIT_CPU, seconds),
        (RLIMIT_FSIZE, output),
        (RLIMIT_NOFILE, 128),
        (RLIMIT_CORE, 0),
    ] {
        // SAFETY: valid limit struct, only the isolated worker is affected.
        ensure!(
            unsafe {
                setrlimit(
                    resource,
                    &rlimit {
                        rlim_cur: n,
                        rlim_max: n,
                    },
                )
            } == 0
        );
    }
    // SAFETY: no pointers, one-shot process. Close descriptors inherited from the caller.
    unsafe {
        ensure!(prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) == 0);
        ensure!(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0);
        ensure!(prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) == 0);
        ensure!(syscall(SYS_close_range, 3u32, u32::MAX, 0u32) == 0);
    }
    let read = AccessFs::ReadFile | AccessFs::ReadDir;
    let mut rules = Ruleset::default()
        .handle_access(AccessFs::from_all(ABI::V3))?
        .create()?
        .add_rule(PathBeneath::new(PathFd::new(".")?, read))?;
    if let Some(bin) = executable {
        for path in [bin, "/usr/lib", "/usr/lib64", "/lib", "/lib64"] {
            if let Ok(fd) = PathFd::new(path) {
                rules =
                    rules.add_rule(PathBeneath::new(fd, AccessFs::ReadFile | AccessFs::Execute))?;
            }
        }
        rules = rules.add_rule(PathBeneath::new(
            PathFd::new("output")?,
            AccessFs::WriteFile | AccessFs::Truncate,
        ))?;
    }
    ensure!(
        rules.restrict_self()?.ruleset == RulesetStatus::FullyEnforced,
        "Landlock ABI 3 required"
    );
    let mut calls: BTreeMap<_, _> = [
        SYS_read,
        SYS_write,
        SYS_readv,
        SYS_writev,
        SYS_pread64,
        SYS_pwrite64,
        SYS_close,
        SYS_lseek,
        SYS_openat,
        SYS_fstat,
        SYS_newfstatat,
        SYS_statx,
        SYS_fcntl,
        SYS_getdents64,
        SYS_getcwd,
        SYS_readlinkat,
        SYS_faccessat,
        SYS_faccessat2,
        SYS_ftruncate,
        SYS_fsync,
        SYS_fdatasync,
        SYS_mmap,
        SYS_munmap,
        SYS_mremap,
        SYS_brk,
        SYS_mprotect,
        SYS_madvise,
        SYS_futex,
        SYS_rt_sigaction,
        SYS_rt_sigprocmask,
        SYS_rt_sigreturn,
        SYS_sigaltstack,
        SYS_set_tid_address,
        SYS_set_robust_list,
        SYS_rseq,
        SYS_exit,
        SYS_exit_group,
        SYS_getpid,
        SYS_gettid,
        SYS_getuid,
        SYS_geteuid,
        SYS_getrandom,
        SYS_clock_gettime,
        SYS_clock_nanosleep,
        SYS_sched_getaffinity,
        SYS_sched_yield,
        SYS_prlimit64,
        SYS_uname,
        SYS_sysinfo,
        SYS_ppoll,
    ]
    .into_iter()
    .map(|n| (n, vec![]))
    .collect();
    #[cfg(target_arch = "x86_64")]
    for n in [
        SYS_stat,
        SYS_lstat,
        SYS_access,
        SYS_readlink,
        SYS_arch_prctl,
        SYS_poll,
    ] {
        calls.insert(n, vec![]);
    }
    if executable.is_some() {
        calls.insert(SYS_execve, vec![]);
    }
    // glibc retries clone after clone3 returns ENOSYS. Only same-thread-group clones.
    let mask = (CLONE_THREAD | CLONE_VM | CLONE_SIGHAND) as u64;
    calls.insert(
        SYS_clone,
        vec![SeccompRule::new(vec![SeccompCondition::new(
            0,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::MaskedEq(mask),
            mask,
        )?])?],
    );
    let program: BpfProgram = SeccompFilter::new(
        calls,
        SeccompAction::Errno(ENOSYS as u32),
        SeccompAction::Allow,
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()?;
    seccompiler::apply_filter(&program)?;
    ensure!(
        std::fs::File::open("/etc/passwd").is_err()
            && std::fs::File::create("denied").is_err()
            && std::net::UdpSocket::bind("127.0.0.1:0").is_err()
    );
    Ok(())
}
