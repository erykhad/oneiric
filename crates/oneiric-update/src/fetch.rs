//! HTTP downloads, verified against a signed manifest entry while streaming.
//!
//! The client is `ureq` with the OS TLS stack (SChannel on Windows, Security
//! framework on macOS) and the OS certificate store: blocking, small, and no
//! bundled roots or C crypto library to keep patched.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::manifest::FileEntry;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("GET {url}: {source}")]
    Http { url: String, source: ureq::Error },
    #[error("{url} is larger than the {limit}-byte limit")]
    TooLarge { url: String, limit: u64 },
    #[error("{name}: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        name: String,
        expected: u64,
        actual: u64,
    },
    #[error("{name}: SHA-256 is {actual}, the manifest says {expected}")]
    HashMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    #[error("reading {url}: {source}")]
    Read { url: String, source: io::Error },
}

/// Downloads over HTTPS only (redirects included).
#[derive(Debug, Clone)]
pub struct Fetcher {
    agent: ureq::Agent,
}

impl Default for Fetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetcher {
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Also accepts plain `http://`. Only for tests against a local server,
    /// behind the `test-support` feature, which no release build enables.
    /// The manifest signature, not TLS, is what makes a download
    /// trustworthy, but TLS still hides what is fetched.
    #[cfg(feature = "test-support")]
    pub fn allowing_plain_http_for_tests() -> Self {
        Self::build(false)
    }

    fn build(https_only: bool) -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = ureq::Agent::config_builder()
            .https_only(https_only)
            .tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(30 * 60)))
            .user_agent(concat!("oneiric-updater/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// Fetch a small document (a manifest, a signature) into memory, refusing
    /// anything over `limit` bytes.
    pub fn get_small(&self, url: &str, limit: u64) -> Result<Vec<u8>, FetchError> {
        let mut reader = self.open(url)?;
        let mut body = Vec::new();
        (&mut reader)
            .take(limit + 1)
            .read_to_end(&mut body)
            .map_err(|source| FetchError::Read {
                url: url.to_owned(),
                source,
            })?;
        if body.len() as u64 > limit {
            return Err(FetchError::TooLarge {
                url: url.to_owned(),
                limit,
            });
        }
        Ok(body)
    }

    /// Download `entry` to `dest`, checking size and SHA-256 as it streams.
    /// The data goes to `dest` + `.partial` first and is renamed into place
    /// only once it matches, so `dest` never holds an unverified file. A
    /// response longer than `entry.size` is cut off without reading the rest.
    pub fn download(&self, entry: &FileEntry, dest: &Path) -> Result<(), FetchError> {
        let partial = with_suffix(dest, ".partial");
        let io_err = |action, path: &Path| {
            let path = path.to_owned();
            move |source| FetchError::Io {
                action,
                path,
                source,
            }
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&partial)
            .map_err(io_err("creating", &partial))?;
        let mut reader = self.open(&entry.url)?;
        let result = copy_verified(&mut reader, &mut file, entry, &entry.url)
            .and_then(|()| file.sync_all().map_err(io_err("syncing", &partial)));
        drop(file);
        if let Err(err) = result {
            let _ = std::fs::remove_file(&partial);
            return Err(err);
        }
        std::fs::rename(&partial, dest).map_err(io_err("renaming into", dest))
    }

    fn open(&self, url: &str) -> Result<impl Read + use<>, FetchError> {
        let response = self
            .agent
            .get(url)
            .call()
            .map_err(|source| FetchError::Http {
                url: url.to_owned(),
                source,
            })?;
        Ok(response.into_body().into_reader())
    }
}

/// Copy `reader` to `out`, failing as soon as it exceeds `entry.size` and at
/// the end unless size and SHA-256 both match.
pub fn copy_verified(
    reader: &mut dyn Read,
    out: &mut dyn Write,
    entry: &FileEntry,
    source_name: &str,
) -> Result<(), FetchError> {
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|source| FetchError::Read {
            url: source_name.to_owned(),
            source,
        })?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > entry.size {
            return Err(FetchError::SizeMismatch {
                name: entry.name.clone(),
                expected: entry.size,
                actual: total,
            });
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|source| FetchError::Read {
                url: source_name.to_owned(),
                source,
            })?;
    }
    if total != entry.size {
        return Err(FetchError::SizeMismatch {
            name: entry.name.clone(),
            expected: entry.size,
            actual: total,
        });
    }
    let actual = hex(&hasher.finalize());
    if actual != entry.sha256 {
        return Err(FetchError::HashMismatch {
            name: entry.name.clone(),
            expected: entry.sha256.clone(),
            actual,
        });
    }
    Ok(())
}

/// Size and lowercase hex SHA-256 of a file.
pub fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok((size, hex(&hasher.finalize())));
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    fn entry(size: u64, sha256: &str) -> FileEntry {
        FileEntry {
            name: "a.zip".into(),
            target: "windows-x86_64".into(),
            url: "https://example.invalid/a.zip".into(),
            size,
            sha256: sha256.into(),
        }
    }

    fn copy(data: &[u8], entry: &FileEntry) -> Result<Vec<u8>, FetchError> {
        let mut out = Vec::new();
        copy_verified(&mut &data[..], &mut out, entry, "test").map(|()| out)
    }

    #[test]
    fn matching_bytes_are_copied() {
        assert_eq!(copy(b"hello", &entry(5, HELLO_SHA256)).unwrap(), b"hello");
    }

    #[test]
    fn a_wrong_hash_is_rejected() {
        assert!(matches!(
            copy(b"hellO", &entry(5, HELLO_SHA256)),
            Err(FetchError::HashMismatch { .. })
        ));
    }

    #[test]
    fn a_short_body_is_rejected() {
        assert!(matches!(
            copy(b"hell", &entry(5, HELLO_SHA256)),
            Err(FetchError::SizeMismatch { actual: 4, .. })
        ));
    }

    #[test]
    fn a_long_body_is_cut_off() {
        let big = vec![b'x'; 1024 * 1024];
        assert!(matches!(
            copy(&big, &entry(5, HELLO_SHA256)),
            Err(FetchError::SizeMismatch { expected: 5, .. })
        ));
    }

    #[test]
    fn files_hash_to_lowercase_hex() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, b"hello").unwrap();
        assert_eq!(hash_file(&path).unwrap(), (5, HELLO_SHA256.to_owned()));
    }
}
