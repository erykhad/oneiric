//! The one place domain types meet wire types: commands arrive as
//! [`WireCommand`], and what clients show leaves as [`WireThread`] rows and
//! settings with their problems.
//! The protocol crate knows nothing of the domain, and the domain nothing
//! of the protocol.

use oneiric_core::{Command, Thread, ThreadId};
use oneiric_engine::Change;
use oneiric_protocol::settings::SettingsProblem;
use oneiric_protocol::{ServerMessage, WireCommand, WireThread};
use oneiric_settings::{Loaded, Problem};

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

pub(crate) fn settings(loaded: &Loaded) -> ServerMessage {
    ServerMessage::Settings {
        settings: loaded.settings.clone(),
        problems: loaded.problems.iter().map(problem).collect(),
        version: loaded.version.clone(),
        set_in_file: loaded.set_in_file.clone(),
    }
}

fn problem(problem: &Problem) -> SettingsProblem {
    let key = match problem {
        Problem::Invalid { key, .. } => Some(key.clone()),
        Problem::Unreadable(_)
        | Problem::Syntax(_)
        | Problem::NotWatched(_)
        | Problem::KeptLastGood(_) => None,
    };
    SettingsProblem {
        key,
        message: problem.to_string(),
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
    fn a_problem_names_its_setting_when_it_has_one() {
        let loaded = Loaded {
            settings: Default::default(),
            version: String::new(),
            set_in_file: Vec::new(),
            problems: vec![
                Problem::Invalid {
                    key: "log.level".into(),
                    message: "unknown variant".into(),
                },
                Problem::Syntax("expected `}` on line 2 column 1".into()),
            ],
        };
        let ServerMessage::Settings { problems, .. } = settings(&loaded) else {
            panic!("not settings");
        };
        assert_eq!(problems[0].key.as_deref(), Some("log.level"));
        assert_eq!(problems[0].message, loaded.problems[0].to_string());
        assert_eq!(problems[1].key, None);
        assert!(problems[1].message.contains("line 2"));
    }
}
