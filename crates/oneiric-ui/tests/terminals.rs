//! The terminal panel in a test window: what the daemon would send shows
//! in it, and what the user does there is asked of the daemon.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{
    Entity, Focusable as _, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px,
    size,
};
use oneiric_protocol::terminal::{TerminalId, WireBlockState, WireOpenTerminal};
use oneiric_protocol::transcript::WireEntry;
use oneiric_protocol::{ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::terminal::{TerminalEvent, TerminalView, set_preferences};
use oneiric_ui::test_support::{Recorder, click, open};
use oneiric_ui::view_model::WorkspaceModel;
use oneiric_ui::view_model::terminal_preferences::TerminalPreferences;
use oneiric_ui::view_model::terminals::{TerminalReply, TerminalRequest};
use oneiric_ui::views::WorkspaceView;

/// The panel of a gallery scenario in a window, and its thread.
fn showing<'a>(
    cx: &'a mut TestAppContext,
    fixture: &str,
) -> (
    Entity<WorkspaceView>,
    Recorder,
    ThreadId,
    &'a mut VisualTestContext,
) {
    let (model, shown) = WorkspaceModel::fixture_terminals(fixture).unwrap();
    let thread = shown.thread_id.unwrap();
    let (view, recorder, cx) = open(cx, model);
    // Room for every tab beside the panes around the panel.
    cx.simulate_resize(size(px(1500.), px(900.)));
    view.update_in(cx, |view, window, cx| {
        view.show_terminal_fixture(shown, window, cx);
    });
    cx.run_until_parked();
    recorder.take_terminal();
    (view, recorder, thread, cx)
}

fn terminal(
    view: &Entity<WorkspaceView>,
    id: u64,
    cx: &mut VisualTestContext,
) -> Entity<TerminalView> {
    cx.update(|_, cx| view.read(cx).terminal_view(TerminalId::new(id)).cloned())
        .expect("no such terminal")
}

/// What was typed into terminals since the last look.
fn typed(recorder: &Recorder) -> String {
    let requests = recorder.take_terminal();
    let typed = requests.into_iter().filter_map(|request| match request {
        TerminalRequest::Input { text, .. } => Some(text),
        _ => None,
    });
    typed.collect()
}

/// A terminal's keys are its program's: also those the workspace binds, and
/// text comes as it is typed.
#[gpui::test]
fn keys_go_to_the_program(cx: &mut TestAppContext) {
    let (view, recorder, _, cx) = showing(cx, "terminal-panel");
    click(cx, "terminal-tab-1");
    let focused = terminal(&view, 1, cx);
    assert!(cx.update(|window, cx| focused.focus_handle(cx).is_focused(window)));
    typed(&recorder);
    cx.simulate_input("ls é");
    cx.simulate_keystrokes(
        "enter up tab shift-tab escape ctrl-k ctrl-g ctrl-o f2 delete backspace",
    );
    assert_eq!(
        typed(&recorder),
        "ls é\r\x1b[A\t\x1b[Z\x1b\x0b\x07\x0f\x1bOQ\x1b[3~\x7f"
    );
    // Its panel's own are the exception.
    cx.simulate_keystrokes("ctrl-`");
    assert_eq!(typed(&recorder), "");
    assert!(cx.debug_bounds(selector::TERMINAL_PANEL).is_none());
}

#[gpui::test]
fn a_program_that_reads_pastes_is_told_of_one(cx: &mut TestAppContext) {
    let (view, recorder, _, cx) = showing(cx, "terminal-panel");
    click(cx, "terminal-tab-1");
    view.update_in(cx, |view, window, cx| {
        let id = TerminalId::new(1);
        view.terminal_output(id, "\x1b[?2004h", Vec::new(), false, window, cx);
    });
    typed(&recorder);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\nb".into()));
    cx.dispatch_action(oneiric_ui::terminal::Paste);
    assert_eq!(typed(&recorder), "\x1b[200~a\rb\x1b[201~");
}

/// A click at a command's mark selects it; its output then goes along with
/// the next message, or asks for a fix.
#[gpui::test]
fn a_commands_output_goes_to_the_agent(cx: &mut TestAppContext) {
    let (view, recorder, _, cx) = showing(cx, "terminal-panel");
    click(cx, "terminal-tab-1");
    let shell = terminal(&view, 1, cx);
    let lint = cx.update(|_, cx| {
        let blocks = shell.read(cx).emulator().blocks();
        blocks
            .iter()
            .find(|block| block.state == WireBlockState::Finished { exit_code: Some(1) })
            .unwrap()
            .id
    });
    let bounds = cx.debug_bounds("terminal-1").unwrap();
    // The mark is at the left edge; the lint is the first command whose
    // rows are found going down it.
    let mut y = bounds.top() + px(10.);
    while cx.update(|_, cx| shell.read(cx).selected_block()) != Some(lint) {
        assert!(y < bounds.bottom(), "the command was never selected");
        cx.simulate_click(point(bounds.left() + px(5.), y), Modifiers::none());
        y += px(17.);
    }
    cx.run_until_parked();
    click(cx, selector::TERMINAL_QUOTE);
    assert!(cx.debug_bounds("excerpt-0").is_some(), "no chip");
    cx.simulate_input("Why?");
    cx.simulate_keystrokes("enter");
    let [WireCommand::SendMessage { text, .. }] = &recorder.sent()[..] else {
        panic!("expected one message, got {:?}", recorder.sent());
    };
    assert!(text.starts_with("Why?\n\nOutput of `pnpm lint` (exit code 1):\n```\n"));
    assert!(text.contains("'formatRow' is defined but never used"));
    cx.run_until_parked();
    assert!(cx.debug_bounds("excerpt-0").is_none(), "the chip stayed");

    click(cx, selector::TERMINAL_FIX);
    let sent = recorder.sent();
    let Some(WireCommand::SendMessage { text, .. }) = sent.last() else {
        panic!("expected a message");
    };
    assert!(text.starts_with("`pnpm lint` failed with exit code 1. Fix it."));
}

#[gpui::test]
fn the_agents_commands_run_again_or_are_taken_over(cx: &mut TestAppContext) {
    let (_view, recorder, thread, cx) = showing(cx, "terminal-agent-commands");
    assert!(cx.debug_bounds("terminal-tab-agent").is_some());
    click(cx, selector::TERMINAL_RUN_AGAIN);
    click(cx, selector::TERMINAL_TAKE_OVER);
    let opened = |what| TerminalRequest::Open {
        thread_id: thread,
        what,
        beside: None,
    };
    assert_eq!(
        recorder.take_terminal(),
        [
            opened(WireOpenTerminal::AgentCommand {
                command: "pnpm lint".into()
            }),
            opened(WireOpenTerminal::Shell {
                typed: Some("pnpm lint".into())
            }),
        ]
    );
}

/// Splitting asks for a terminal beside the one keys go to, and the new
/// one is shown, and typed into, once the daemon lists it.
#[gpui::test]
fn a_split_shows_the_new_terminal_beside_the_last(cx: &mut TestAppContext) {
    let (view, recorder, thread, cx) = showing(cx, "terminal-panel");
    click(cx, "terminal-tab-1");
    recorder.take_terminal();
    click(cx, selector::TERMINAL_SPLIT);
    let requests = recorder.take_terminal();
    assert!(
        matches!(
            &requests[..],
            [TerminalRequest::Open { beside: Some(id), .. }] if id.get() == 1
        ),
        "{requests:?}"
    );
    let new = TerminalId::new(9);
    view.update_in(cx, |view, window, cx| {
        view.terminal_reply(thread, Ok(TerminalReply::Opened(new)), window, cx);
        let mut terminals = view.model().terminals().terminals().to_vec();
        let mut beside = terminals[0].clone();
        beside.terminal_id = new;
        terminals.insert(1, beside);
        view.terminals(thread, terminals, window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-1").is_some());
    assert!(cx.debug_bounds("terminal-9").is_some());
    typed(&recorder);
    cx.simulate_input("x");
    let requests = recorder.take_terminal();
    assert!(
        matches!(&requests[..], [TerminalRequest::Input { terminal_id, .. }] if *terminal_id == new),
        "{requests:?}"
    );
}

/// Something that runs is not closed without asking, unless the user said
/// not to ask.
#[gpui::test]
fn closing_what_runs_asks_first(cx: &mut TestAppContext) {
    let (view, recorder, thread_id, cx) = showing(cx, "terminal-panel");
    let id = TerminalId::new(2);
    let close = |ask| TerminalRequest::Close {
        thread_id,
        terminal_ids: vec![id],
        ask,
    };
    let answer = |cx: &mut VisualTestContext, running| {
        view.update_in(cx, |view, window, cx| {
            let reply = TerminalReply::Closed {
                terminal_ids: vec![id],
                running,
            };
            view.terminal_reply(thread_id, Ok(reply), window, cx);
        });
        cx.run_until_parked();
    };
    click(cx, "terminal-tab-2");
    recorder.take_terminal();
    click(cx, "terminal-tab-close-2");
    // The daemon knows whether something runs.
    assert!(cx.debug_bounds(selector::TERMINAL_CLOSE_CONFIRM).is_none());
    assert!(recorder.take_terminal().contains(&close(true)));
    answer(cx, vec![id]);
    assert!(cx.debug_bounds(selector::TERMINAL_CLOSE_CONFIRM).is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds(selector::TERMINAL_CLOSE_CONFIRM).is_none());
    assert_eq!(recorder.take_terminal(), []);
    click(cx, "terminal-tab-close-2");
    answer(cx, vec![id]);
    click(cx, selector::TERMINAL_CLOSE_CONFIRM);
    assert!(recorder.take_terminal().contains(&close(false)));
    answer(cx, Vec::new());
    assert!(cx.debug_bounds(selector::TERMINAL_CLOSE_CONFIRM).is_none());
    cx.update(|_, cx| {
        set_preferences(
            TerminalPreferences {
                ask_before_closing: false,
                ..TerminalPreferences::default()
            },
            cx,
        );
    });
    cx.run_until_parked();
    click(cx, "terminal-tab-close-2");
    assert!(recorder.take_terminal().contains(&close(false)));
}

/// What takes a closed terminal's place gets the keyboard, once the daemon
/// lists what is left: that comes after it said that it closed.
#[gpui::test]
fn the_next_terminal_has_the_keyboard_after_a_close(cx: &mut TestAppContext) {
    let (view, recorder, thread, cx) = showing(cx, "terminal-panel");
    let listed = cx.update(|_, cx| view.read(cx).model().terminals().terminals().to_vec());
    assert!(listed.len() > 1);
    click(cx, "terminal-tab-2");
    let id = TerminalId::new(2);
    view.update_in(cx, |view, window, cx| {
        let reply = TerminalReply::Closed {
            terminal_ids: vec![id],
            running: Vec::new(),
        };
        view.terminal_reply(thread, Ok(reply), window, cx);
    });
    cx.run_until_parked();
    let left = listed.into_iter().filter(|t| t.terminal_id != id).collect();
    view.update_in(cx, |view, window, cx| {
        view.terminals(thread, left, window, cx);
    });
    cx.run_until_parked();
    recorder.take_terminal();
    cx.simulate_input("x");
    assert_eq!(typed(&recorder), "x");
}

/// Files dropped on a terminal are typed there, not attached to a message.
#[gpui::test]
fn a_dropped_files_path_is_typed(cx: &mut TestAppContext) {
    let (view, recorder, _, cx) = showing(cx, "terminal-panel");
    let shell = terminal(&view, 1, cx);
    let paths = vec!["/work/a.rs".into(), "/work/b c.rs".into()];
    shell.update(cx, |_, cx| cx.emit(TerminalEvent::Dropped(paths)));
    cx.run_until_parked();
    assert_eq!(typed(&recorder), "/work/a.rs '/work/b c.rs' ");
}

/// Opened again, the panel is typed into, though the daemon lists its
/// terminals only then.
#[gpui::test]
fn a_panel_opened_again_has_the_keyboard(cx: &mut TestAppContext) {
    let (view, recorder, thread, cx) = showing(cx, "terminal-panel");
    let listed = cx.update(|_, cx| view.read(cx).model().terminals().terminals().to_vec());
    // As the app does whenever the window changes.
    let follow = |cx: &mut VisualTestContext| view.update(cx, |view, cx| view.follow_terminals(cx));
    click(cx, "terminal-tab-1");
    cx.simulate_keystrokes("ctrl-`");
    assert_eq!(follow(cx), Some(None));
    cx.simulate_keystrokes("ctrl-`");
    assert_eq!(follow(cx), Some(Some(thread)));
    view.update_in(cx, |view, window, cx| {
        view.terminals(thread, listed, window, cx);
    });
    cx.run_until_parked();
    recorder.take_terminal();
    cx.simulate_input("x");
    let requests = recorder.take_terminal();
    assert!(
        matches!(&requests[..], [TerminalRequest::Input { terminal_id, .. }] if terminal_id.get() == 1),
        "{requests:?}"
    );
}

/// Clearing is the daemon's to do, whose screen a later look shows.
#[gpui::test]
fn clearing_is_asked_of_the_daemon(cx: &mut TestAppContext) {
    let (_view, recorder, _, cx) = showing(cx, "terminal-panel");
    click(cx, "terminal-tab-1");
    recorder.take_terminal();
    cx.dispatch_action(oneiric_ui::terminal::Clear);
    assert_eq!(
        recorder.take_terminal(),
        [TerminalRequest::Clear(TerminalId::new(1))]
    );
}

/// Only the terminal the user works in may change what they paste.
#[gpui::test]
fn a_program_nobody_works_in_leaves_the_clipboard_alone(cx: &mut TestAppContext) {
    let (view, _, _, cx) = showing(cx, "terminal-panel");
    let copy = |cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| {
            window.activate_window();
            let id = TerminalId::new(1);
            view.terminal_output(id, "\x1b]52;c;bmV3\x07", Vec::new(), false, window, cx);
        });
        cx.read_from_clipboard().and_then(|item| item.text())
    };
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("mine".into()));
    click(cx, selector::MESSAGE_INPUT);
    assert_eq!(copy(cx).as_deref(), Some("mine"));
    click(cx, "terminal-tab-1");
    assert_eq!(copy(cx).as_deref(), Some("new"));
}

/// The command the user selected stays selected as the agent runs others:
/// Re-run runs what they see, not what came meanwhile.
#[gpui::test]
fn an_older_command_stays_selected(cx: &mut TestAppContext) {
    let (view, recorder, thread, cx) = showing(cx, "terminal-agent-commands");
    let run_again = |cx: &mut VisualTestContext| {
        click(cx, selector::TERMINAL_RUN_AGAIN);
        match &recorder.take_terminal()[..] {
            [
                TerminalRequest::Open {
                    what: WireOpenTerminal::AgentCommand { command },
                    ..
                },
            ] => command.clone(),
            requests => panic!("expected a command, got {requests:?}"),
        }
    };
    let latest = run_again(cx);
    let panel = cx.debug_bounds(selector::TERMINAL_PANEL).unwrap();
    let mut y = panel.top() + px(70.);
    let older = loop {
        assert!(y < panel.bottom(), "no other command was selected");
        cx.simulate_click(point(panel.left() + px(200.), y), Modifiers::none());
        cx.run_until_parked();
        let selected = run_again(cx);
        if selected != latest {
            break selected;
        }
        y += px(17.);
    };
    let mut turns = cx.update(|_, cx| view.read(cx).model().transcript().turns().to_vec());
    let entries = turns.iter().flat_map(|turn| &turn.entries);
    let mut newer = entries
        .filter_map(|entry| match entry {
            WireEntry::Tool(call) if call.target == older => Some(call.clone()),
            _ => None,
        })
        .next_back()
        .unwrap();
    newer.id = "newer".into();
    newer.target = "echo newer".into();
    turns
        .last_mut()
        .unwrap()
        .entries
        .push(WireEntry::Tool(newer));
    view.update(cx, |view, cx| {
        view.transcript_page(thread, None, 1_000, turns, None, cx);
    });
    cx.run_until_parked();
    let tabs = cx.update(|_, cx| view.read(cx).model().terminals().agent_commands().len());
    assert!(tabs > 2, "the newer command never came");
    assert_eq!(run_again(cx), older);
}

/// A drag selects, and Ctrl+C then copies instead of interrupting.
#[gpui::test]
fn a_drag_selects_text_to_copy(cx: &mut TestAppContext) {
    let (view, recorder, _, cx) = showing(cx, "terminal-panel");
    click(cx, "terminal-tab-1");
    let shell = terminal(&view, 1, cx);
    let bounds = cx.debug_bounds("terminal-1").unwrap();
    let row = bounds.top() + px(12.);
    let none = Modifiers::none();
    cx.simulate_mouse_down(
        point(bounds.left() + px(14.5), row),
        MouseButton::Left,
        none,
    );
    cx.simulate_mouse_move(
        point(bounds.left() + px(200.), row),
        MouseButton::Left,
        none,
    );
    cx.simulate_mouse_up(
        point(bounds.left() + px(200.), row),
        MouseButton::Left,
        none,
    );
    cx.run_until_parked();
    let selected = cx
        .update(|_, cx| shell.read(cx).emulator().selected_text())
        .expect("nothing was selected");
    typed(&recorder);
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    cx.simulate_keystrokes(copy);
    assert_eq!(typed(&recorder), "");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(selected));
}

/// A terminal thread shows its terminal where a conversation would be, with
/// no composer; a draft can be one.
#[gpui::test]
fn a_terminal_thread_is_its_terminal(cx: &mut TestAppContext) {
    let (view, recorder, _, cx) = showing(cx, "terminal-thread");
    assert!(cx.debug_bounds("terminal-1").is_some());
    assert!(cx.debug_bounds(selector::MESSAGE_INPUT).is_none());
    cx.simulate_keystrokes("ctrl-`");
    view.update_in(cx, |view, window, cx| {
        view.run_in_terminal(true, window, cx);
    });
    recorder.take_terminal();
    click(cx, "new-thread-in-project-1");
    // Another draft starts as a conversation again.
    assert!(!cx.update(|_, cx| view.read(cx).model().draft_in_terminal()));
    view.update_in(cx, |view, window, cx| {
        view.run_in_terminal(true, window, cx)
    });
    cx.simulate_input("codex");
    cx.simulate_keystrokes("enter");
    let sent = recorder.sent();
    assert!(
        matches!(
            sent.last(),
            Some(WireCommand::CreateTerminalThread { title, command, .. })
                if title == "codex" && command == "codex"
        ),
        "{sent:?}"
    );
}
