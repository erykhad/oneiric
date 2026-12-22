//! What a program that something else started runs, on Windows.

use std::io;

use win32job::Job;
use winsafe::{self as w, co};

use crate::windows::os_error;

/// A process, and every program started from it since: those whose own
/// parent ended too, which is how a Git for Windows or MSYS2 shell runs its
/// tools, so parents alone do not tell.
///
/// A job object holds them, for their names only: they outlive it. It lets
/// none leave, since those shells have their tools leave any job they may,
/// so a program that insists on leaving one does not start.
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
