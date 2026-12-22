//! What a program that something else started runs, on Windows.

use std::io;

use win32job::{ExtendedLimitInfo, Job};
use winsafe::{self as w, co};

use crate::windows::os_error;

/// A process, and every program started from it since: those whose own
/// parent ended too, which is how a Git for Windows or MSYS2 shell runs its
/// tools, so parents alone do not tell.
///
/// A job object holds them, for their names only: they outlive it. It lets
/// none leave, since those shells have their tools leave any job they may,
/// so a program that insists on leaving one does not start, until it is
/// [`Programs::let_go`] of.
#[derive(Debug)]
pub struct Programs {
    job: Job,
    root: u32,
}

impl Programs {
    /// Of process `pid`, which just started: what it started before this
    /// is not known.
    pub fn of(pid: u32) -> io::Result<Self> {
        let job = Job::create().map_err(io::Error::other)?;
        let access = co::PROCESS::SET_QUOTA | co::PROCESS::TERMINATE;
        let process = w::HPROCESS::OpenProcess(access, false, pid).map_err(os_error)?;
        job.assign_process(process.ptr() as isize)
            .map_err(io::Error::other)?;
        Ok(Self { job, root: pid })
    }

    /// Watch no more: those that ask to leave may, from now on, as if there
    /// were no job.
    pub fn let_go(&self) -> io::Result<()> {
        let mut limits = ExtendedLimitInfo::new();
        limits.limit_breakaway_ok();
        self.job
            .set_extended_limit_info(&limits)
            .map_err(io::Error::other)
    }

    /// The file names of those that run now, the process itself left out.
    pub fn names(&self) -> io::Result<Vec<String>> {
        let mut running = self.job.query_process_id_list().map_err(io::Error::other)?;
        running.retain(|pid| *pid != self.root as usize);
        if running.is_empty() {
            return Ok(Vec::new());
        }
        let mut list = w::HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None)
            .map_err(os_error)?;
        let mut names = Vec::new();
        for process in list.iter_processes() {
            let process = process.map_err(os_error)?;
            if running.contains(&(process.th32ProcessID as usize)) {
                names.push(process.szExeFile());
            }
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{Spawn, resolve_program};

    #[test]
    fn what_a_program_started_is_named_until_it_ends() {
        // A tree, so ping ends with it.
        let child = Spawn::background(resolve_program("cmd").unwrap())
            .args(["/C", "ping -n 2 127.0.0.1 >nul & ping -n 60 127.0.0.1"])
            .start_tree()
            .unwrap();
        let programs = Programs::of(child.pid()).unwrap();
        let named = |name: &str| {
            let names = programs.names().unwrap();
            names.iter().any(|found| found.eq_ignore_ascii_case(name))
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !named("ping.exe") {
            assert!(Instant::now() < deadline, "ping was not found");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!named("cmd.exe"), "it is not among its own");
        programs.let_go().unwrap();
        assert!(named("ping.exe"), "what is there stays");
        drop(child);
        while !programs.names().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "ping did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
