//! The one place domain types meet wire types: commands arrive as
//! [`WireCommand`], and what clients show leaves as [`WireThread`] rows and
//! settings with their problems.
//! The protocol crate knows nothing of the domain, and the domain nothing
//! of the protocol.

use oneiric_core::{Command, Thread, ThreadId};
use oneiric_engine::Change;
use oneiric_protocol::settings::{SettingOverride, SettingStatus};
use oneiric_protocol::{ServerMessage, WireCommand, WireThread};
use oneiric_settings::Loaded;

pub(crate) fn command(command: WireCommand) -> Command {
    match command {
        WireCommand::CreateThread { title } => Command::CreateThread { title },
        WireCommand::RenameThread { thread_id, title } => Command::RenameThread {
            thread_id: ThreadId::new(thread_id),
            title,
        },
    }
}

pub(crate) fn thread(thread: &Thread) -> WireThread {
    WireThread {
        thread_id: thread.id.get(),
        title: thread.title.clone(),
        created_at_ms: thread.created_at.as_millis(),
    }
}

pub(crate) fn change(change: &Change) -> ServerMessage {
    match change {
        Change::List { seq, threads } => ServerMessage::ThreadList {
            seq: *seq,
            threads: threads.iter().map(thread).collect(),
        },
        Change::Upserted { seq, thread: row } => ServerMessage::ThreadUpserted {
            seq: *seq,
            thread: thread(row),
        },
    }
}

/// The settings message: the settings, each setting's status (with what
/// outranks the file, from `overrides`), and the problems about the whole
/// file.
pub(crate) fn settings(loaded: &Loaded, overrides: &[(String, SettingOverride)]) -> ServerMessage {
    ServerMessage::Settings {
        settings: loaded.settings.clone(),
        version: loaded.version.clone(),
        status: loaded
            .setting_states()
            .into_iter()
            .map(|state| SettingStatus {
                overridden_by: overrides
                    .iter()
                    .find(|(key, _)| *key == state.key)
                    .map(|(_, by)| by.clone()),
                problems: state.problems.iter().map(ToString::to_string).collect(),
                set_in_file: state.set_in_file,
                key: state.key,
            })
            .collect(),
        problems: loaded
            .file_problems()
            .iter()
            .map(ToString::to_string)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::Timestamp;

    use super::*;

    #[test]
    fn a_thread_leaves_as_its_row() {
        let row = Thread {
            id: ThreadId::new(2),
            title: "t".into(),
            created_at: Timestamp::from_millis(5),
        };
        assert_eq!(
            change(&Change::Upserted {
                seq: 9,
                thread: row
            }),
            ServerMessage::ThreadUpserted {
                seq: 9,
                thread: WireThread {
                    thread_id: 2,
                    title: "t".into(),
                    created_at_ms: 5,
                },
            }
        );
    }

    #[test]
    fn commands_arrive_as_domain_commands() {
        assert_eq!(
            command(WireCommand::RenameThread {
                thread_id: 3,
                title: "x".into()
            }),
            Command::RenameThread {
                thread_id: ThreadId::new(3),
                title: "x".into()
            }
        );
    }

    #[test]
    fn every_setting_gets_a_status_and_the_file_its_problems() {
        let loaded = oneiric_settings::parse(r#"{ "log": { "level": "loud" } }"#);
        let rust_log = SettingOverride {
            source: "RUST_LOG".into(),
            value: "debug".into(),
        };
        let ServerMessage::Settings {
            status, problems, ..
        } = settings(&loaded, &[("log.level".into(), rust_log.clone())])
        else {
            panic!("not settings");
        };
        assert_eq!(problems, Vec::<String>::new());
        let [level] = &status[..] else {
            panic!("{status:?}");
        };
        assert_eq!(level.key, "log.level");
        assert!(!level.set_in_file);
        assert_eq!(level.overridden_by, Some(rust_log));
        assert!(level.problems[0].contains("loud"), "{:?}", level.problems);

        let broken = oneiric_settings::parse(r#"{ "log": "#);
        let ServerMessage::Settings {
            status, problems, ..
        } = settings(&broken, &[])
        else {
            panic!("not settings");
        };
        assert!(problems[0].contains("line 1"), "{problems:?}");
        assert_eq!(status[0].problems, Vec::<String>::new());
        assert_eq!(status[0].overridden_by, None);
    }
}
