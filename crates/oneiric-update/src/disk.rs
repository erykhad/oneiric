//! Free disk space, for refusing a snapshot that would not fit.

use std::io;
use std::path::Path;

/// Bytes available to this user on the volume holding `dir`, or `None`
/// where this build cannot tell (it then checks nothing).
#[cfg(windows)]
pub(crate) fn available_space(dir: &Path) -> io::Result<Option<u64>> {
    let dir = dir.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not valid Unicode", dir.display()),
        )
    })?;
    let mut free = 0u64;
    winsafe::GetDiskFreeSpaceEx(Some(dir), Some(&mut free), None, None)
        .map_err(|err| io::Error::from_raw_os_error(err.raw() as i32))?;
    Ok(Some(free))
}

/// macOS and Linux builds do not measure yet; see `docs/RELEASING.md`.
#[cfg(not(windows))]
pub(crate) fn available_space(_dir: &Path) -> io::Result<Option<u64>> {
    Ok(None)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_temp_volume_has_some_free_space() {
        let free = available_space(&std::env::temp_dir()).unwrap().unwrap();
        assert!(free > 0);
    }
}
