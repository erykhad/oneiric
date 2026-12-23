//! The system's own notifications about threads (ADR 0033): toasts on
//! Windows (`toasts`), and through GPUI the Notification Center on macOS.
//! Which ones, and what they say, is
//! `oneiric_ui::view_model::notifications`'s to decide.
//!
//! GPUI has toasts too, which this uses where there is no `System` (the
//! tests) or could not start its own. They are silent, and open nothing once
//! the app has quit.

use std::rc::Rc;

use gpui::{App, SystemNotification, Window};
use oneiric_protocol::ThreadId;
use oneiric_ui::preferences::preferences;
use oneiric_ui::view_model::notifications::{NotificationChange, NotificationPreferences};
use tokio::sync::oneshot;

#[cfg(windows)]
use crate::handover::Links;

#[cfg(windows)]
mod toasts;

/// What Windows knows the installed app by (its AppUserModelID). The
/// installer gives the Start menu shortcut the same one.
pub const APP_ID: &str = "Oneiric.Oneiric";

/// The scheme of the links the installed app opens ([`crate::link`]).
const SCHEME: &str = "oneiric";

/// Who the system takes this app for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Identity {
    pub(crate) app_id: &'static str,
    /// As the system shows it to the user.
    pub(crate) name: &'static str,
    pub(crate) scheme: &'static str,
}

/// Who this build is. A development build is an app of its own, so it never
/// stands in for the installed one.
pub(crate) fn identity() -> Identity {
    if oneiric_install::running_installed() {
        Identity {
            app_id: APP_ID,
            name: crate::APP_TITLE,
            scheme: SCHEME,
        }
    } else {
        Identity {
            app_id: "Oneiric.Oneiric.Dev",
            name: "Oneiric (development)",
            scheme: "oneiric-dev",
        }
    }
}

/// Tell the system who posts the notifications, before the first window
/// opens: without that, Windows shows none.
pub fn set_identity(cx: &mut App) {
    let identity = identity();
    cx.set_app_identity(identity.app_id, identity.name);
}

/// What the app has of Windows itself: its own toasts, and the links they
/// open. Not for tests: it is this machine's notification center.
#[cfg(windows)]
pub(crate) struct System {
    /// None if they could not be started: GPUI's are posted then.
    toasts: Option<toasts::Toasts>,
    /// The threads whose notifications an earlier run of the app left, until
    /// [`earlier`] takes it.
    earlier: Option<oneshot::Receiver<Vec<ThreadId>>>,
    /// The links that are opened, until [`on_click`] takes them.
    links: Option<Links>,
}

#[cfg(windows)]
impl gpui::Global for System {}

#[cfg(windows)]
impl System {
    /// For the threads of the daemon at `daemon` (host and port), with the
    /// `links` to them.
    pub(crate) fn start(daemon: &str, links: std::io::Result<Links>) -> Self {
        let toasts = toasts::Toasts::start(identity(), daemon.to_owned())
            .inspect_err(|err| tracing::error!("notifications will be GPUI's: {err}"));
        let links = links.inspect_err(|err| tracing::error!("links to threads do nothing: {err}"));
        let (toasts, earlier) = toasts.ok().unzip();
        Self {
            toasts,
            earlier,
            links: links.ok(),
        }
    }
}

/// Windows' toasts, if they are ours to post.
#[cfg(windows)]
fn toasts(cx: &App) -> Option<&toasts::Toasts> {
    cx.try_global::<System>()?.toasts.as_ref()
}

/// The threads whose notifications an earlier run of the app left, where
/// the user can still see them, once the system says so. For the app's one
/// window: `None` the next time, and where nothing is left.
pub(crate) fn earlier(cx: &mut App) -> Option<oneshot::Receiver<Vec<ThreadId>>> {
    #[cfg(windows)]
    if cx.has_global::<System>() {
        return cx.global_mut::<System>().earlier.take();
    }
    let _ = cx;
    None
}

/// Make `changes`, with one sound for all that are posted, if the user
/// wants it.
pub(crate) fn apply(
    changes: impl IntoIterator<Item = NotificationChange>,
    window: &Window,
    cx: &App,
) {
    let mut sound = preferences::<NotificationPreferences>(cx).sound;
    for change in changes {
        let posted = matches!(change, NotificationChange::Post(_));
        let played = show(change, sound, cx);
        if posted && sound {
            sound = false;
            if !played {
                window.play_system_bell();
            }
        }
    }
}

/// Make one change, a new notification with a `sound` if so. Returns
/// whether the system sees to the sound: GPUI only posts silently.
pub(crate) fn show(change: NotificationChange, sound: bool, cx: &App) -> bool {
    #[cfg(windows)]
    if let Some(toasts) = toasts(cx) {
        match change {
            NotificationChange::Post(notification) => toasts.post(notification, sound),
            NotificationChange::Dismiss(thread_id) => toasts.dismiss(thread_id),
        }
        return true;
    }
    let _ = sound;
    match change {
        NotificationChange::Post(notification) => {
            cx.show_system_notification(SystemNotification {
                tag: tag(notification.thread_id).into(),
                title: notification.title.into(),
                body: notification.body.into(),
                actions: Vec::new(),
            });
        }
        NotificationChange::Dismiss(thread_id) => {
            cx.dismiss_system_notification(&tag(thread_id)).detach();
        }
    }
    false
}

/// When the user clicks a thread's notification, bring `window` forward and
/// call `open` with the thread.
pub(crate) fn on_click(
    window: &Window,
    cx: &mut App,
    open: impl Fn(ThreadId, &mut Window, &mut App) + 'static,
) {
    let window = window.window_handle();
    let open = move |thread_id, cx: &mut App| {
        cx.activate(true);
        let opened = window.update(cx, |_, window, cx| {
            window.activate_window();
            open(thread_id, window, cx);
        });
        opened.inspect_err(|err| {
            tracing::debug!("a notification was clicked after the window closed: {err:#}");
        })
    };
    let open = Rc::new(open);
    #[cfg(windows)]
    if cx.has_global::<System>()
        && let Some(mut links) = cx.global_mut::<System>().links.take()
    {
        let open = open.clone();
        cx.spawn(async move |cx| {
            while let Some(thread_id) = links.opened.recv().await {
                // Without the window, leave the links to the next app.
                if cx.update(|cx| open(thread_id, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    cx.on_system_notification_response(move |response, cx| {
        if let Some(thread_id) = thread_of(&response.tag) {
            let _ = open(thread_id, cx);
        }
    });
}

const TAG_PREFIX: &str = "thread-";

/// What the system knows thread `id`'s notification by: posting another
/// with it replaces the last.
fn tag(id: ThreadId) -> String {
    format!("{TAG_PREFIX}{}", id.get())
}

/// The thread whose [`tag`] this is.
fn thread_of(tag: &str) -> Option<ThreadId> {
    let id = tag.strip_prefix(TAG_PREFIX)?.parse().ok()?;
    Some(ThreadId::new(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_names_its_thread() {
        let id = ThreadId::new(42);
        assert_eq!(thread_of(&tag(id)), Some(id));
        assert_eq!(thread_of("update-1"), None);
        assert_eq!(thread_of("thread-x"), None);
    }

    /// Otherwise Windows takes the running app and its shortcut for two.
    #[test]
    fn the_installers_shortcut_has_the_apps_identity() {
        let script = include_str!("../../../packaging/windows/oneiric.iss");
        assert!(script.contains(&format!("AppUserModelID: \"{APP_ID}\"")));
    }
}
