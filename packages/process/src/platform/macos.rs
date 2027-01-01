//! Waiting for ps in the reaper could hold the session's writer indefinitely.
//! Only ask the kernel for children of the runtime we own.
#![allow(unsafe_code, reason = "Two bounded reads through macOS libproc")]

use rustix::process::{Pid, Signal};
use std::collections::HashSet;
use std::mem::{MaybeUninit, size_of_val};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Member {
    pid: Pid,
    started: (u64, u64),
}

fn inspect(pid: Pid) -> Option<(Member, u32)> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let bytes = size_of_val(&info) as libc::c_int;
    let raw = pid.as_raw_nonzero().get();
    // SAFETY: PROC_PIDTBSDINFO writes one proc_bsdinfo, up to the given byte count.
    let written = unsafe {
        libc::proc_pidinfo(
            raw,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            bytes,
        )
    };
    if written != bytes {
        return None;
    }
    // SAFETY: libproc returned the entire structure. All fields are integers or integer arrays.
    let info = unsafe { info.assume_init() };
    let member = Member {
        pid,
        started: (info.pbi_start_tvsec, info.pbi_start_tvusec),
    };
    (info.pbi_pid == raw as u32).then_some((member, info.pbi_ppid))
}

fn child_pids(parent: Pid) -> Vec<libc::pid_t> {
    let mut children = vec![0; 16];
    loop {
        let Ok(bytes) = libc::c_int::try_from(size_of_val(children.as_slice())) else {
            return Vec::new();
        };
        // SAFETY: the buffer is writable for the supplied byte count. This wrapper
        // returns the number of pid_t entries, unlike proc_listpids.
        let count = unsafe {
            libc::proc_listchildpids(
                parent.as_raw_nonzero().get(),
                children.as_mut_ptr().cast(),
                bytes,
            )
        };
        let Ok(count) = usize::try_from(count) else {
            return Vec::new();
        };
        if count < children.len() {
            children.truncate(count);
            return children;
        }
        children.resize(children.len() * 2, 0);
    }
}

impl Member {
    fn is_current(self) -> bool {
        inspect(self.pid).is_some_and(|(now, _)| now == self)
    }
}

pub(super) fn descendants(root: u32) -> Vec<Member> {
    let Some((leader, _)) = i32::try_from(root)
        .ok()
        .and_then(Pid::from_raw)
        .and_then(inspect)
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut pending = vec![leader];
    let mut seen = HashSet::from([leader.pid]);
    while let Some(parent) = pending.pop() {
        let children = child_pids(parent.pid);
        // The leader is held unreaped. An intermediate parent may have exited
        // and its PID may now refer to a different process tree.
        if children.is_empty() || (parent != leader && !parent.is_current()) {
            continue;
        }
        for raw in children {
            if let Some((member, ppid)) = Pid::from_raw(raw).and_then(inspect)
                && ppid == parent.pid.as_raw_nonzero().get() as u32
                && seen.insert(member.pid)
            {
                found.push(member);
                pending.push(member);
            }
        }
    }
    found
}

pub(super) fn signal(members: &[Member], signal: Signal) {
    for member in members {
        if member.is_current() {
            let _ = rustix::process::kill_process(member.pid, signal);
        }
    }
}
