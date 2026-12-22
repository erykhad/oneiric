//! What a client's composer asks for (ADR 0025): the files of a thread's
//! folder to mention or attach, the commands and skills its agent takes
//! there, and keeping an image the user pasted.
//!
//! Each is a query, like reading a page of a transcript: nothing is
//! decided or recorded, and the reply goes to the client that asked.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use oneiric_core::WorkingFolder;
use oneiric_engine::{EngineError, EngineHandle};
use oneiric_git::Git;
use oneiric_protocol::ServerMessage;
use oneiric_protocol::composer::{WireFoundFile, WirePlace};
use oneiric_provider_claude::{CommandLister, SlashCommand};

use crate::wire;

/// The most files a `find_files` lists.
const MAX_FOUND: usize = 50;
/// The most files looked at in a folder with no repository, which may be
/// the home folder.
const MAX_WALKED: usize = 20_000;
/// How long what the agent offers in a folder is used before it is asked
/// again: asking starts a `claude`.
const COMMANDS_FRESH: Duration = Duration::from_secs(5 * 60);
/// The most bytes of a pasted image kept.
pub(crate) const MAX_IMAGE: usize = 10 * 1024 * 1024;

/// Why a query has no answer, as the reply says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoAnswer {
    Rejected(String),
    Failed(String),
}

impl NoAnswer {
    fn reply(self, request_id: u64) -> ServerMessage {
        match self {
            Self::Rejected(reason) => ServerMessage::Rejected { request_id, reason },
            Self::Failed(reason) => ServerMessage::Failed { request_id, reason },
        }
    }
}

/// The folder `place` names: a thread's, a project's or the home folder.
pub(crate) async fn folder(
    engine: &EngineHandle,
    place: WirePlace,
) -> Result<Result<PathBuf, NoAnswer>, EngineError> {
    let missing = |what: &str| NoAnswer::Rejected(format!("There is no such {what}."));
    let home =
        || dirs::home_dir().ok_or_else(|| NoAnswer::Failed("There is no home folder.".into()));
    Ok(match place {
        WirePlace::Home => home(),
        WirePlace::Project { project_id } => engine
            .project_root(wire::project_id_from_wire(project_id))
            .await?
            .map(|root| PathBuf::from(root.as_str()))
            .ok_or_else(|| missing("project")),
        WirePlace::Thread { thread_id } => {
            match engine
                .working_folder(wire::thread_from_wire(thread_id))
                .await?
            {
                None => Err(missing("thread")),
                Some(WorkingFolder::Project(root)) => Ok(PathBuf::from(root.as_str())),
                Some(WorkingFolder::Worktree(path)) => Ok(PathBuf::from(path)),
                Some(WorkingFolder::Home) => home(),
            }
        }
    })
}

/// The reply to `find_files` `request_id`: what in `folder` matches
/// `query`.
pub(crate) async fn files(
    request_id: u64,
    folder: Result<PathBuf, NoAnswer>,
    query: String,
) -> ServerMessage {
    let folder = match folder {
        Ok(folder) => folder,
        Err(none) => return none.reply(request_id),
    };
    let found = tokio::task::spawn_blocking(move || matching(&all_files(&folder), &query)).await;
    match found {
        Ok(files) => ServerMessage::Files { request_id, files },
        Err(err) => {
            NoAnswer::Failed(format!("Listing files did not finish: {err}")).reply(request_id)
        }
    }
}

/// Every file under `folder`, relative to it: those git keeps, or, where
/// git has no repository, all but hidden ones and what tools build or
/// download.
fn all_files(folder: &Path) -> Vec<String> {
    let kept = Git::find().ok().and_then(|git| {
        git.is_repository(folder)
            .ok()
            .filter(|is| *is)
            .and_then(|_| git.files(folder).ok())
    });
    kept.unwrap_or_else(|| walked(folder))
}

/// The files under `folder`, nearest first, at most [`MAX_WALKED`].
fn walked(folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut folders = std::collections::VecDeque::from([(folder.to_owned(), String::new())]);
    let mut seen = 0;
    while let Some((folder, prefix)) = folders.pop_front() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_WALKED {
                return files;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || ["node_modules", "target"].contains(&name.as_str()) {
                continue;
            }
            let path = format!("{prefix}{name}");
            // Not a link's: it may lead back up.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push_back((entry.path(), format!("{path}/"))),
                Ok(_) => files.push(path),
                Err(_) => {}
            }
        }
    }
    files
}

/// The files, and the folders they are in, whose path has every word of
/// `query` in it, in any case: first those whose name starts with the
/// query, then those whose name has it, then the rest; the shortest path
/// first among equals.
fn matching(files: &[String], query: &str) -> Vec<WireFoundFile> {
    let query = query.trim().replace('\\', "/").to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    // A repository inside this one is listed as a folder, `name/`.
    let folders: BTreeSet<&str> = files
        .iter()
        .flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at]))
        .collect();
    let all = files
        .iter()
        .filter(|path| !path.ends_with('/'))
        .map(|path| (path.as_str(), false))
        .chain(folders.into_iter().map(|path| (path, true)));
    let mut found: Vec<(u8, usize, &str, bool)> = all
        .filter_map(|(path, folder)| {
            let lower = path.to_lowercase();
            if !words.iter().all(|word| lower.contains(word)) {
                return None;
            }
            let name = lower.rsplit('/').next().unwrap_or(&lower);
            let rank = match words.first() {
                Some(word) if name.starts_with(word) => 0,
                Some(word) if name.contains(word) => 1,
                _ => 2,
            };
            Some((rank, path.len(), path, folder))
        })
        .collect();
    found.sort_unstable();
    found
        .into_iter()
        .take(MAX_FOUND)
        .map(|(_, _, path, folder)| WireFoundFile {
            path: path.to_owned(),
            folder,
        })
        .collect()
}

/// What the agent offers in each folder, kept for [`COMMANDS_FRESH`].
#[derive(Clone)]
pub(crate) struct Commands {
    lister: Arc<dyn CommandLister>,
    known: Arc<Mutex<Known>>,
}

/// What the agent offers in each folder, and when it was asked.
type Known = HashMap<PathBuf, (Instant, Vec<SlashCommand>)>;

impl Commands {
    pub(crate) fn new(lister: Arc<dyn CommandLister>) -> Self {
        Self {
            lister,
            known: Arc::default(),
        }
    }

    /// The reply to `list_slash_commands` `request_id`.
    pub(crate) async fn reply(
        &self,
        request_id: u64,
        folder: Result<PathBuf, NoAnswer>,
    ) -> ServerMessage {
        let folder = match folder {
            Ok(folder) => folder,
            Err(none) => return none.reply(request_id),
        };
        match self.of(folder).await {
            Ok(commands) => ServerMessage::SlashCommands {
                request_id,
                commands: commands
                    .into_iter()
                    .map(wire::composer::slash_command)
                    .collect(),
            },
            Err(reason) => NoAnswer::Failed(reason).reply(request_id),
        }
    }

    async fn of(&self, folder: PathBuf) -> Result<Vec<SlashCommand>, String> {
        let fresh = {
            let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
            known
                .get(&folder)
                .filter(|(asked, _)| asked.elapsed() < COMMANDS_FRESH)
                .map(|(_, commands)| commands.clone())
        };
        if let Some(commands) = fresh {
            return Ok(commands);
        }
        let commands = self
            .lister
            .list(folder.clone())
            .await
            .map_err(|err| format!("Claude could not list its commands: {err}"))?;
        self.known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(folder, (Instant::now(), commands.clone()));
        Ok(commands)
    }
}

/// The kinds of image a model takes, and what each one's file is named and
/// begins with.
const IMAGES: [(&str, &str, &[u8]); 4] = [
    ("image/png", "png", b"\x89PNG\r\n\x1a\n"),
    ("image/jpeg", "jpg", b"\xff\xd8\xff"),
    ("image/gif", "gif", b"GIF8"),
    ("image/webp", "webp", b"RIFF"),
];

/// The media type of an image that begins with `bytes`, if a model takes
/// it.
pub(crate) fn media_type(bytes: &[u8]) -> Option<&'static str> {
    IMAGES
        .iter()
        .find(|(_, _, magic)| bytes.starts_with(magic))
        .map(|(media_type, _, _)| *media_type)
        // Other files are RIFF too.
        .filter(|kind| *kind != "image/webp" || bytes.get(8..12) == Some(b"WEBP"))
}

/// The reply to `save_image` `request_id`: `data` written to a new file in
/// `images`.
pub(crate) async fn save_image(
    request_id: u64,
    images: PathBuf,
    media_type: String,
    data: String,
) -> ServerMessage {
    let saved = tokio::task::spawn_blocking(move || write_image(&images, &media_type, &data)).await;
    match saved {
        Ok(Ok(path)) => ServerMessage::ImageSaved {
            request_id,
            path: path.to_string_lossy().into_owned(),
        },
        Ok(Err(none)) => none.reply(request_id),
        Err(err) => {
            NoAnswer::Failed(format!("Saving the image did not finish: {err}")).reply(request_id)
        }
    }
}

fn write_image(images: &Path, claimed: &str, data: &str) -> Result<PathBuf, NoAnswer> {
    let rejected = |reason: &str| NoAnswer::Rejected(reason.to_owned());
    // Four characters hold three bytes: no need to decode what is too long.
    if data.len() / 4 * 3 > MAX_IMAGE + 3 {
        return Err(rejected("The image is larger than 10 MB."));
    }
    let bytes = BASE64_STANDARD
        .decode(data)
        .map_err(|_| rejected("The image could not be read."))?;
    let extension = IMAGES
        .iter()
        .find(|(kind, _, _)| media_type(&bytes) == Some(*kind) && *kind == claimed)
        .map(|(_, extension, _)| *extension)
        .ok_or_else(|| rejected("Only PNG, JPEG, GIF and WebP images can be attached."))?;
    let failed = |err: std::io::Error| NoAnswer::Failed(format!("Could not save the image: {err}"));
    std::fs::create_dir_all(images).map_err(failed)?;
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let path = images.join(format!("pasted-{since}.{extension}"));
    // Never over another's.
    let mut file = std::fs::File::create_new(&path).map_err(failed)?;
    std::io::Write::write_all(&mut file, &bytes).map_err(failed)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(files: &[&str], query: &str) -> Vec<String> {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        matching(&files, query)
            .into_iter()
            .map(|file| file.path)
            .collect()
    }

    #[test]
    fn a_repository_inside_is_a_folder() {
        let files = ["źródła/".to_owned(), "a.rs".to_owned()];
        let found: Vec<_> = matching(&files, "")
            .into_iter()
            .map(|file| (file.path, file.folder))
            .collect();
        assert_eq!(
            found,
            [("a.rs".to_owned(), false), ("źródła".to_owned(), true)]
        );
    }

    #[test]
    fn files_are_found_by_name_first_then_anywhere_in_their_path() {
        let files = [
            "src/export/routes.ts",
            "src/routes/export.ts",
            "docs/how to export.md",
            "README.md",
        ];
        assert_eq!(
            names(&files, "Export"),
            [
                "src/export",
                "src/routes/export.ts",
                "docs/how to export.md",
                "src/export/routes.ts",
            ]
        );
        assert_eq!(
            names(&files, "routes ts"),
            ["src/export/routes.ts", "src/routes/export.ts"]
        );
        assert_eq!(
            names(&files, r"src\routes"),
            ["src/routes", "src/routes/export.ts"]
        );
        assert_eq!(names(&files, "nowhere"), Vec::<String>::new());
        // Nothing typed yet: what is nearest the top.
        assert_eq!(names(&files, "")[0], "src");
    }

    #[test]
    fn a_folder_with_no_repository_is_walked_without_what_is_hidden_or_built() {
        let folder = tempfile::tempdir().unwrap();
        for path in [
            "a.txt",
            "src/b.rs",
            ".git-like/c",
            "node_modules/x/d.js",
            "target/e",
        ] {
            let path = folder.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let mut files = walked(folder.path());
        files.sort();
        assert_eq!(files, ["a.txt", "src/b.rs"]);
    }

    #[test]
    fn an_image_is_kept_only_if_it_is_what_it_says_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let images = folder.path().join("images");
        let png = [IMAGES[0].2, b"rest"].concat();
        let data = BASE64_STANDARD.encode(&png);
        let path = write_image(&images, "image/png", &data).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), png);
        assert_eq!(path.extension().unwrap(), "png");
        let refused = |claimed: &str, data: &str| {
            matches!(
                write_image(&images, claimed, data),
                Err(NoAnswer::Rejected(_))
            )
        };
        assert!(refused("image/jpeg", &data));
        assert!(refused("image/svg+xml", &BASE64_STANDARD.encode("<svg>")));
        assert!(refused("image/png", "not base64"));
        assert!(refused("image/png", &"A".repeat(MAX_IMAGE * 4 / 3 + 100)));
        assert_eq!(std::fs::read_dir(&images).unwrap().count(), 1);
    }
}
