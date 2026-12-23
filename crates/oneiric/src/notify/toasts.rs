//! Windows' notifications (toasts), as GPUI does not post them: with the
//! sound Windows plays (or, in Do Not Disturb, does not), and kept in the
//! notification center until the user has seen the thread, also when the
//! app has quit.
//!
//! A click opens the toast's [link](crate::link). Windows then runs the
//! program registered for the link's scheme, and that one hands it to the
//! running app ([`crate::handover`]) or becomes the app. It is the only kind
//! of click that also works once the app is gone, and the only one Windows
//! passes on for an app that keeps its toasts without a COM server.
//!
//! Every call to Windows here crosses to another process, so they are made
//! on a thread of their own.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};

use oneiric_protocol::ThreadId;
use oneiric_ui::view_model::notifications::Notification;
use tokio::sync::oneshot;
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier};
use windows::core::{HSTRING, Result};
use windows_registry::CURRENT_USER;

use super::{Identity, tag, thread_of};
use crate::link::{OPEN_FLAG, ThreadLink};

/// The toast activator the app names, which does not exist: no COM server is
/// registered for it. Microsoft documents it as what has the notification
/// center keep a desktop app's toasts; their clicks can then only open links.
/// The installer gives the Start menu shortcut the same.
const ACTIVATOR: &str = "C2A7D3F4-5B0E-4E39-9C61-8F1D7A64B2E5";

enum Command {
    Post {
        notification: Notification,
        sound: bool,
    },
    Dismiss(ThreadId),
}

/// The thread that posts the app's toasts. It ends when this is dropped.
pub(super) struct Toasts(Sender<Command>);

impl Toasts {
    /// Start posting as `identity`, for the threads of the daemon at
    /// `daemon` (host and port). The receiver gets the threads whose
    /// notifications an earlier run of the app left.
    pub(super) fn start(
        identity: Identity,
        daemon: String,
    ) -> io::Result<(Self, oneshot::Receiver<Vec<ThreadId>>)> {
        let program = Program::running()?;
        let (commands, received) = channel();
        let (earlier_sender, earlier) = oneshot::channel();
        let run = move || {
            if let Err(err) = register(&identity, &program) {
                tracing::warn!("notifications may not show, or not open their threads: {err}");
            }
            let mut poster = Poster::new(&identity, daemon);
            let _ = earlier_sender.send(poster.earlier());
            for command in received {
                poster.run(command);
            }
        };
        std::thread::Builder::new()
            .name("oneiric-notifications".into())
            .spawn(run)?;
        Ok((Self(commands), earlier))
    }

    pub(super) fn post(&self, notification: Notification, sound: bool) {
        self.send(Command::Post {
            notification,
            sound,
        });
    }

    pub(super) fn dismiss(&self, id: ThreadId) {
        self.send(Command::Dismiss(id));
    }

    fn send(&self, command: Command) {
        if self.0.send(command).is_err() {
            tracing::warn!("the notifications' thread has stopped");
        }
    }
}

/// What Windows runs for a link.
struct Program(PathBuf);

impl Program {
    /// The launcher of an installed build, which outlives its versions;
    /// otherwise this program.
    fn running() -> io::Result<Self> {
        let exe = std::env::current_exe()?;
        let launcher = oneiric_install::install_root_of(&exe)
            .map(|root| oneiric_install::updater::launcher(&root));
        Ok(Self(launcher.unwrap_or(exe)))
    }

    fn command(&self) -> String {
        format!("\"{}\" {OPEN_FLAG} \"%1\"", self.0.display())
    }
}

/// Where Windows looks for the app `app_id`, for this user.
fn app_key(app_id: &str) -> String {
    format!(r"Software\Classes\AppUserModelId\{app_id}")
}

/// Where Windows looks for the program that opens links of `scheme`.
fn scheme_key(scheme: &str) -> String {
    format!(r"Software\Classes\{scheme}")
}

/// Tell Windows who `identity` is, and that `program` opens its links. Each
/// start says it again, as an update runs no installer; uninstalling
/// removes both (packaging/windows/oneiric.iss).
fn register(identity: &Identity, program: &Program) -> Result<()> {
    let app = CURRENT_USER.create(app_key(identity.app_id))?;
    app.set_string("DisplayName", identity.name)?;
    app.set_string("CustomActivator", format!("{{{ACTIVATOR}}}"))?;
    let scheme = CURRENT_USER.create(scheme_key(identity.scheme))?;
    scheme.set_string("", format!("URL:{}", identity.name))?;
    scheme.set_string("URL Protocol", "")?;
    scheme
        .create(r"shell\open\command")?
        .set_string("", program.command())
}

/// Posts and removes one app's toasts about the threads of one daemon.
struct Poster {
    app_id: HSTRING,
    /// The daemon's host and port. It is the toasts' group too: another
    /// daemon's threads have the same numbers.
    daemon: String,
    notifier: Option<ToastNotifier>,
    /// What this run posted: Windows takes a banner off the screen only by
    /// the toast itself.
    posted: HashMap<ThreadId, ToastNotification>,
}

impl Poster {
    fn new(identity: &Identity, daemon: String) -> Self {
        Self {
            app_id: identity.app_id.into(),
            daemon,
            notifier: None,
            posted: HashMap::new(),
        }
    }

    fn run(&mut self, command: Command) {
        match command {
            Command::Post {
                notification,
                sound,
            } => {
                if let Err(err) = self.post(&notification, sound) {
                    tracing::warn!("a notification was not shown: {err}");
                }
            }
            Command::Dismiss(id) => {
                if let Err(err) = self.dismiss(id) {
                    tracing::warn!("a notification was not taken back: {err}");
                }
            }
        }
    }

    fn post(&mut self, notification: &Notification, sound: bool) -> Result<()> {
        let id = notification.thread_id;
        let link = ThreadLink {
            daemon: self.daemon.clone(),
            thread_id: id,
        };
        let document = document(notification, &link, sound)?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        toast.SetTag(&tag(id).into())?;
        toast.SetGroup(&self.group())?;
        // In place of the last with this tag and group.
        self.notifier()?.Show(&toast)?;
        self.posted.insert(id, toast);
        Ok(())
    }

    fn dismiss(&mut self, id: ThreadId) -> Result<()> {
        // Off the screen; an error may only say that it is not there any
        // more. Then out of the notification center, whatever that said.
        if let Some(toast) = self.posted.remove(&id)
            && let Err(err) = self.notifier()?.Hide(&toast)
        {
            tracing::debug!("a notification's banner was not taken back: {err}");
        }
        ToastNotificationManager::History()?.RemoveGroupedTagWithId(
            &tag(id).into(),
            &self.group(),
            &self.app_id,
        )
    }

    /// The threads whose toasts are in the notification center.
    fn earlier(&self) -> Vec<ThreadId> {
        // Windows has no history of an app that never posted: an error too.
        self.kept().unwrap_or_else(|err| {
            tracing::debug!("no earlier notifications: {err}");
            Vec::new()
        })
    }

    fn kept(&self) -> Result<Vec<ThreadId>> {
        let mut threads = Vec::new();
        for toast in ToastNotificationManager::History()?.GetHistoryWithId(&self.app_id)? {
            if toast.Group()? == self.group() {
                threads.extend(thread_of(&toast.Tag()?.to_string()));
            }
        }
        Ok(threads)
    }

    fn group(&self) -> HSTRING {
        HSTRING::from(&self.daemon)
    }

    fn notifier(&mut self) -> Result<ToastNotifier> {
        if let Some(notifier) = &self.notifier {
            return Ok(notifier.clone());
        }
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&self.app_id)?;
        Ok(self.notifier.insert(notifier).clone())
    }
}

/// The toast that says `notification` and opens `link`. With `sound` it has
/// the one the user chose for notifications, which is Windows' to play.
fn document(notification: &Notification, link: &ThreadLink, sound: bool) -> Result<XmlDocument> {
    let document = XmlDocument::new()?;
    let element = |name: &str| document.CreateElement(&name.into());
    let toast = element("toast")?;
    toast.SetAttribute(&"activationType".into(), &"protocol".into())?;
    toast.SetAttribute(&"launch".into(), &link.to_string().into())?;
    document.AppendChild(&toast)?;

    let visual = element("visual")?;
    toast.AppendChild(&visual)?;
    let binding = element("binding")?;
    binding.SetAttribute(&"template".into(), &"ToastGeneric".into())?;
    visual.AppendChild(&binding)?;
    for line in [&notification.title, &notification.body] {
        let text = element("text")?;
        text.SetInnerText(&line.into())?;
        binding.AppendChild(&text)?;
    }

    if !sound {
        let audio = element("audio")?;
        audio.SetAttribute(&"silent".into(), &"true".into())?;
        toast.AppendChild(&audio)?;
    }
    Ok(document)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::{APP_ID, SCHEME};
    use super::*;

    fn notification(id: u64) -> Notification {
        Notification {
            thread_id: ThreadId::new(id),
            title: "Fix <the> login".into(),
            body: "Finished · shop & co".into(),
        }
    }

    fn xml(sound: bool) -> String {
        let link = ThreadLink {
            daemon: "127.0.0.1:7878".into(),
            thread_id: ThreadId::new(42),
        };
        let document = document(&notification(42), &link, sound).unwrap();
        document.GetXml().unwrap().to_string()
    }

    #[test]
    fn a_toast_opens_its_threads_link() {
        assert_eq!(
            xml(false),
            "<toast activationType=\"protocol\" \
             launch=\"oneiric-dev://127.0.0.1:7878/thread/42\">\
             <visual><binding template=\"ToastGeneric\">\
             <text>Fix &lt;the&gt; login</text><text>Finished · shop &amp; co</text>\
             </binding></visual><audio silent=\"true\"/></toast>"
        );
    }

    /// Not the app's own sound: that one would play in Do Not Disturb too.
    #[test]
    fn a_toasts_sound_is_windows_to_play() {
        assert!(!xml(true).contains("audio"));
    }

    #[test]
    fn a_link_is_the_only_thing_its_program_is_given() {
        let program = Program(r"C:\Oneiric dir\oneiric-launcher.exe".into());
        assert_eq!(
            program.command(),
            r#""C:\Oneiric dir\oneiric-launcher.exe" --open "%1""#
        );
    }

    /// Otherwise the shortcut would name the app without an activator, and
    /// uninstalling would leave links that open nothing.
    #[test]
    fn the_installer_knows_what_the_app_registers() {
        let script = include_str!("../../../../packaging/windows/oneiric.iss");
        assert!(script.contains(&format!("AppUserModelToastActivatorCLSID: \"{ACTIVATOR}\"")));
        for key in [app_key(APP_ID), scheme_key(SCHEME)] {
            let entry = format!("Subkey: \"{key}\"; Flags: dontcreatekey uninsdeletekey");
            assert!(script.contains(&entry), "{entry}");
        }
    }

    /// Against the real notification center, as an app of its own; its
    /// banners are seen for a moment. By hand, as a build machine has none:
    /// `just test -p oneiric --run-ignored only real_notification_center`.
    #[test]
    #[ignore = "shows notifications on the desktop"]
    fn the_real_notification_center_keeps_a_toast_until_it_is_dismissed() {
        let identity = Identity {
            app_id: "Oneiric.Oneiric.Test",
            name: "Oneiric (test)",
            scheme: "oneiric-test",
        };
        register(&identity, &Program::running().unwrap()).unwrap();
        let poster = |daemon: &str| Poster::new(&identity, daemon.into());
        let [one, two, three] = [1, 2, 3].map(ThreadId::new);
        let mut first = poster("test:1");
        for id in 1..=3 {
            first.post(&notification(id), false).unwrap();
        }
        // Longer than the banners are on the screen. The run that posted one
        // can still remove it.
        std::thread::sleep(Duration::from_secs(20));
        first.dismiss(three).unwrap();
        std::thread::sleep(Duration::from_secs(1));

        // The app starts again: the others are there, and it can remove one.
        let mut next = poster("test:1");
        let mut kept = next.earlier();
        kept.sort();
        let other_daemon = poster("test:2").earlier();
        next.dismiss(one).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let left = next.earlier();

        let history = ToastNotificationManager::History().unwrap();
        history.ClearWithId(&identity.app_id.into()).unwrap();
        for key in [app_key(identity.app_id), scheme_key(identity.scheme)] {
            CURRENT_USER.remove_tree(key).unwrap();
        }
        assert_eq!(kept, [one, two]);
        assert_eq!(other_daemon, []);
        assert_eq!(left, [two]);
    }
}
