//! Shared helpers for oneiric-update's integration tests.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use oneiric_update::trust::TrustedKey;

/// The committed test-only keypair (see `test-fixtures/README.md`).
const TEST_PUBLIC: &str = include_str!("../../../test-fixtures/test-update-key.pub");
const TEST_SECRET: &str = include_str!("../../../test-fixtures/test-update-key.key");

pub fn test_key() -> TrustedKey {
    TrustedKey::from_base64(TEST_PUBLIC.lines().nth(1).unwrap()).unwrap()
}

pub fn sign(data: &[u8]) -> String {
    let sk = minisign::SecretKeyBox::from_string(TEST_SECRET)
        .unwrap()
        .into_unencrypted_secret_key()
        .unwrap();
    minisign::sign(None, &sk, data, Some("test manifest"), None)
        .unwrap()
        .to_string()
}

#[derive(Clone)]
pub enum Route {
    Body(Vec<u8>),
    Redirect(String),
}

/// A plain-HTTP server on 127.0.0.1 serving fixed routes, one request per
/// connection. It runs until the test process exits.
pub struct TestServer {
    pub base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<Mutex<Vec<String>>>,
}

impl TestServer {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let hits: Arc<Mutex<Vec<String>>> = Arc::default();
        let (r, h) = (routes.clone(), hits.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    continue;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_owned();
                h.lock().unwrap().push(path.clone());
                let route = r.lock().unwrap().get(&path).cloned();
                let (head, body) = match route {
                    Some(Route::Body(body)) => ("200 OK".to_owned(), body),
                    Some(Route::Redirect(to)) => {
                        (format!("302 Found\r\nLocation: {to}"), Vec::new())
                    }
                    None => ("404 Not Found".to_owned(), Vec::new()),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        Self { base, routes, hits }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub fn serve(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), Route::Body(body.into()));
    }

    pub fn redirect(&self, path: &str, to: &str) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), Route::Redirect(to.to_owned()));
    }

    pub fn hits(&self, path: &str) -> usize {
        self.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|p| *p == path)
            .count()
    }
}

/// A zip holding the programs every version needs, with fake contents.
pub fn release_zip(path: &Path, version: &str) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for name in oneiric_update::layout::REQUIRED_PROGRAMS {
        let file = oneiric_update::layout::exe(name);
        zip.start_file(file.as_str(), options).unwrap();
        zip.write_all(format!("{file} {version}").as_bytes())
            .unwrap();
    }
    zip.finish().unwrap();
}
