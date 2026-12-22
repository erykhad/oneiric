//! What each recording does. Prompts are short and the model is the
//! cheapest one that works ([`MODEL`]), since every run spends the user's
//! own usage.
//!
//! The usage-limit scenarios (`usage-limit-*`) record what the CLI does
//! when the claude.ai plan's usage limit stops a turn, so they are useful
//! only while the login really is at its limit; they run only when named
//! ([`Scenario::only_when_named`]) and fail, saying so, when the limit did
//! not show. While limited, a request spends nothing.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::claude_record::session::{
    Process, Step, TURN_TIMEOUT, is_tool_request, tool_input, tool_name,
};
use crate::claude_record::{MODEL, Run};

/// One recording: its file name (without `.jsonl`) and its script.
pub struct Scenario {
    pub name: &'static str,
    pub run: fn(&mut Run) -> Result<()>,
    /// Recorded only when asked for by name, not by a run of every
    /// scenario: it needs the login in a state it is rarely in.
    pub only_when_named: bool,
}

/// Every scenario, in the order `record-claude` runs them.
pub const ALL: [Scenario; 23] = [
    Scenario {
        name: "plain-turn",
        run: plain_turn,
        only_when_named: false,
    },
    Scenario {
        name: "tool-allowed",
        run: tool_allowed,
        only_when_named: false,
    },
    Scenario {
        name: "approval-exit",
        run: approval_exit,
        only_when_named: false,
    },
    Scenario {
        name: "tool-denied",
        run: tool_denied,
        only_when_named: false,
    },
    Scenario {
        name: "ask-user-question",
        run: ask_user_question,
        only_when_named: false,
    },
    Scenario {
        name: "plan-mode",
        run: plan_mode,
        only_when_named: false,
    },
    Scenario {
        name: "interrupt",
        run: interrupt,
        only_when_named: false,
    },
    Scenario {
        name: "subagent",
        run: subagent,
        only_when_named: false,
    },
    Scenario {
        name: "subagent-background",
        run: subagent_background,
        only_when_named: false,
    },
    Scenario {
        name: "background-command",
        run: background_command,
        only_when_named: false,
    },
    Scenario {
        name: "compact",
        run: compact,
        only_when_named: false,
    },
    Scenario {
        name: "resume",
        run: resume,
        only_when_named: false,
    },
    Scenario {
        name: "fork",
        run: fork,
        only_when_named: false,
    },
    Scenario {
        name: "set-model",
        run: set_model,
        only_when_named: false,
    },
    Scenario {
        name: "set-model-when-idle",
        run: set_model_when_idle,
        only_when_named: false,
    },
    Scenario {
        name: "set-model-refused",
        run: set_model_refused,
        only_when_named: false,
    },
    Scenario {
        name: "two-turns",
        run: two_turns,
        only_when_named: false,
    },
    Scenario {
        name: "steer",
        run: steer,
        only_when_named: false,
    },
    Scenario {
        name: "get-usage",
        run: get_usage,
        only_when_named: false,
    },
    Scenario {
        name: "usage-limit-wait",
        run: usage_limit_wait,
        only_when_named: true,
    },
    Scenario {
        name: "usage-limit-resume",
        run: usage_limit_resume,
        only_when_named: true,
    },
    Scenario {
        name: "usage-limit-stop",
        run: usage_limit_stop,
        only_when_named: true,
    },
    Scenario {
        name: "usage-limit-turn-off",
        run: usage_limit_turn_off,
        only_when_named: true,
    },
];

const MODEL_ARGS: [&str; 2] = ["--model", MODEL];

/// Start a process on [`MODEL`] with `extra` flags and initialize it.
fn start<'r>(run: &'r mut Run, extra: &[&str]) -> Result<Process<'r>> {
    start_with_env(run, extra, &[])
}

/// [`start`], with the environment variables `env` set.
fn start_with_env<'r>(
    run: &'r mut Run,
    extra: &[&str],
    env: &[(&str, &str)],
) -> Result<Process<'r>> {
    let mut args = MODEL_ARGS.to_vec();
    args.extend_from_slice(extra);
    let mut process = run.spawn(&args, env)?;
    process.initialize()?;
    Ok(process)
}

/// A `can_use_tool` handler that fails the scenario: none was expected.
fn no_tools(_: &mut Process<'_>, request: &Value) -> Result<()> {
    bail!("unexpected tool request for {}", tool_name(request))
}

/// A `can_use_tool` handler that allows everything as asked.
fn allow_all(p: &mut Process<'_>, request: &Value) -> Result<()> {
    p.allow(request, tool_input(request))
}

fn plain_turn(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Reply with exactly the word: hello")?;
    p.turn(no_tools)?;
    p.finish()
}

fn tool_allowed(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Write tool to create a file named hello.txt containing exactly: hi. \
         Then reply with: done",
    )?;
    p.turn(allow_all)?;
    p.finish()?;
    if !run.project().join("hello.txt").is_file() {
        bail!("the allowed Write did not create hello.txt");
    }
    Ok(())
}

/// A tool approval still waiting when `claude` dies: `tool-allowed`'s
/// prompt, and at its first `can_use_tool` request the recorder kills the
/// process tree instead of answering, as a crash or a killed host ends it.
fn approval_exit(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Write tool to create a file named hello.txt containing exactly: hi. \
         Then reply with: done",
    )?;
    p.until(TURN_TIMEOUT, |_, line| {
        Ok(if is_tool_request(line) {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    p.kill("claude ends while a tool approval waits for its answer")
}

fn tool_denied(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Edit tool to change the heading in README.md from 'Sample' to 'Example'. \
         If you are not allowed, do not try another way; reply with: denied",
    )?;
    p.turn(|p, request| p.deny(request, "The user declined this change."))?;
    p.finish()
}

fn ask_user_question(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the AskUserQuestion tool to ask me one question: which language I prefer, \
         with the options Rust and Go. Then reply with only my answer.",
    )?;
    p.turn(|p, request| {
        if tool_name(request) != "AskUserQuestion" {
            return p.deny(request, "Only AskUserQuestion is allowed here.");
        }
        let mut input = tool_input(request);
        let question = input["questions"][0]["question"]
            .as_str()
            .context("AskUserQuestion without a question")?
            .to_owned();
        input["answers"] = json!({ question: "Rust" });
        p.allow(request, input)
    })?;
    p.finish()
}

fn plan_mode(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.call(json!({"subtype": "set_permission_mode", "mode": "plan"}))?;
    p.user(
        "Plan adding a function `add(a: i32, b: i32) -> i32` to src/lib.rs. \
         Keep the plan to two short lines and present it with ExitPlanMode right away.",
    )?;
    let mut approved = false;
    p.turn(|p, request| {
        if tool_name(request) == "ExitPlanMode" && !approved {
            approved = true;
            p.allow(request, tool_input(request))?;
            // The host's half of approving a plan: leave plan mode.
            p.request(json!({"subtype": "set_permission_mode", "mode": "acceptEdits"}))?;
            return Ok(());
        }
        allow_all(p, request)
    })?;
    p.finish()?;
    if !approved {
        bail!("the model never called ExitPlanMode");
    }
    Ok(())
}

fn interrupt(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Run this exact Bash command and nothing else: sleep 60")?;
    // `sleep` may need no approval; the Bash call itself is the cue.
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
            return Ok(Step::Done);
        }
        if line["type"] == "result" {
            bail!("the turn ended before the command was interrupted");
        }
        let calls_bash = line["type"] == "assistant"
            && line["message"]["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|b| b["name"] == "Bash"));
        Ok(if calls_bash {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    // Let the command start before interrupting it.
    p.idle(Duration::from_secs(5), allow_all)?;
    p.request(json!({"subtype": "interrupt"}))?;
    p.turn(no_tools)?;
    p.finish()
}

/// Steering, as oneiric does it: `interrupt`'s turn, interrupted, then the
/// next message to the same process as soon as the turn has ended.
fn steer(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Run this exact Bash command and nothing else: sleep 60")?;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
            return Ok(Step::Done);
        }
        if line["type"] == "result" {
            bail!("the turn ended before the command was interrupted");
        }
        let calls_bash = line["type"] == "assistant"
            && line["message"]["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|b| b["name"] == "Bash"));
        Ok(if calls_bash {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    p.idle(Duration::from_secs(5), allow_all)?;
    p.request(json!({"subtype": "interrupt"}))?;
    p.turn(no_tools)?;
    p.user("Reply with exactly the word: two")?;
    p.turn(no_tools)?;
    p.finish()
}

fn subagent(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Agent tool with run_in_background set to false and a general-purpose \
         subagent to find how many files this project has (it may use Glob). Wait for it, \
         then reply with only the number.",
    )?;
    until_notified_result(&mut p)?;
    p.finish()
}

fn subagent_background(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Agent tool with run_in_background set to true and a general-purpose \
         subagent to find how many files this project has (it may use Glob). Do not wait \
         for it; end your turn. When it reports back, reply with only the number.",
    )?;
    until_notified_result(&mut p)?;
    p.finish()
}

/// Run until the `result` that follows a subagent's `task_notification`,
/// allowing every tool. A background subagent's notification arrives after
/// the turn's result and starts another turn by itself; a foreground one's
/// arrives within the turn.
fn until_notified_result(p: &mut Process<'_>) -> Result<()> {
    let mut notified = false;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
        } else if line["type"] == "system" && line["subtype"] == "task_notification" {
            notified = true;
        } else if line["type"] == "result" && notified {
            return Ok(Step::Done);
        }
        Ok(Step::Continue)
    })
}

/// A command run in the background: its task starts in the turn, ends
/// after it, and `claude` goes on with it by itself.
fn background_command(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Run this exact Bash command with run_in_background set to true and nothing else: \
         sleep 3 && echo done. Do not wait for it; end your turn. When it finishes, reply \
         with only the word: done.",
    )?;
    until_notified_result(&mut p)?;
    p.finish()
}

fn compact(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Reply with exactly the word: hello")?;
    p.turn(no_tools)?;
    p.user("/compact")?;
    p.turn(no_tools)?;
    p.finish()
}

/// A first process that leaves a session to resume; returns its id.
fn first_session(run: &mut Run) -> Result<String> {
    let mut p = start(run, &[])?;
    p.user("Remember the code word 'pineapple'. Reply with exactly: OK")?;
    p.turn(no_tools)?;
    let id = p.session_id.clone().context("no session id reported")?;
    p.finish()?;
    Ok(id)
}

fn resume(run: &mut Run) -> Result<()> {
    let id = first_session(run)?;
    let mut p = start(run, &["--resume", &id])?;
    p.user("What was the code word? Reply with only the word.")?;
    p.turn(no_tools)?;
    p.finish()
}

fn fork(run: &mut Run) -> Result<()> {
    let id = first_session(run)?;
    let mut p = start(run, &["--resume", &id, "--fork-session"])?;
    p.user("What was the code word? Reply with only the word.")?;
    p.turn(no_tools)?;
    p.finish()
}

fn set_model(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Reply with exactly the word: one")?;
    p.turn(no_tools)?;
    p.call(json!({"subtype": "set_model", "model": "sonnet"}))?;
    p.user("Reply with exactly the word: two")?;
    p.turn(no_tools)?;
    p.finish()
}

/// `set_model` once `claude` said it is idle, as the daemon sends it.
fn set_model_when_idle(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Reply with exactly the word: one")?;
    p.turn(no_tools)?;
    p.idle(Duration::from_secs(2), no_tools)?;
    p.call(json!({"subtype": "set_model", "model": "sonnet"}))?;
    p.user("Reply with exactly the word: two")?;
    p.turn(no_tools)?;
    p.finish()
}

/// `set_model` to a model there is not; what it answers is recorded, an
/// error or not.
fn set_model_refused(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Reply with exactly the word: one")?;
    p.turn(no_tools)?;
    p.idle(Duration::from_secs(2), no_tools)?;
    p.request(json!({"subtype": "set_model", "model": "no-such-model"}))?;
    p.idle(Duration::from_secs(2), no_tools)?;
    p.finish()
}

fn two_turns(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user("Reply with exactly the word: one")?;
    p.turn(no_tools)?;
    // What a long-lived process sends between turns, if anything.
    p.idle(Duration::from_secs(5), no_tools)?;
    p.user("Reply with exactly the word: two")?;
    p.turn(no_tools)?;
    p.finish()
}

/// Asks for the plan's usage, as a usage meter would, without starting a
/// turn: no model tokens. `skip_behaviors` leaves out the scan of local
/// transcripts (its `behaviors` would name the user's own skills and
/// servers; the scrubber drops it anyway).
fn get_usage(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.call(json!({"subtype": "get_usage", "skip_behaviors": true}))?;
    p.finish()
}

/// `--settings` making the CLI wait inside the turn for a claude.ai usage
/// limit to reset and then continue (`system/api_retry` frames with
/// `usage_limit` meanwhile), or, off, stop the turn with the limit's error.
const AUTO_CONTINUE_ON: &str = r#"{"autoContinueAtUsageLimit":true}"#;
const AUTO_CONTINUE_OFF: &str = r#"{"autoContinueAtUsageLimit":false}"#;

/// What the CLI's environment says to re-run, on `--resume`, the turn a
/// restart interrupted.
const RESUME_INTERRUPTED_TURN: (&str, &str) = ("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", "1");

/// The prompt of every usage-limit scenario.
const LIMIT_PROMPT: &str = "Reply with exactly the word: hello";

/// How long a usage-limit turn is watched before the recorder stops it:
/// long enough for the CLI's first waits and its ordinary 429 retries,
/// short of a five-hour window.
const LIMIT_CAP: Duration = Duration::from_secs(300);

/// How long `usage-limit-resume` waits for the first wait to show, and
/// then for the resumed turn.
const RESUME_CAP: Duration = Duration::from_secs(120);

/// Whether `line` is the CLI waiting for a usage limit to reset.
fn is_usage_limit_wait(line: &Value) -> bool {
    line["type"] == "system" && line["subtype"] == "api_retry" && line["usage_limit"].is_object()
}

/// The message a usage-limit scenario fails with when the limit did not
/// show.
const NOT_LIMITED: &str = "is the login at its usage limit? record the usage-limit scenarios \
                           only while it is";

/// With the setting on: the turn waits for the limit, up to [`LIMIT_CAP`].
/// If it ends within the cap (the limit reset meanwhile) the process is
/// finished as usual; if not, its tree is killed.
fn usage_limit_wait(run: &mut Run) -> Result<()> {
    let mut p = start(run, &["--settings", AUTO_CONTINUE_ON])?;
    p.user(LIMIT_PROMPT)?;
    let mut waited = false;
    let ended = p.watch(LIMIT_CAP, |p, line| {
        if is_tool_request(line) {
            no_tools(p, line)?;
        }
        waited |= is_usage_limit_wait(line);
        Ok(if line["type"] == "result" {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    if ended {
        p.finish()?;
    } else {
        p.kill("the turn was still waiting at the cap")?;
    }
    if !waited {
        bail!("the CLI never waited for a usage limit; {NOT_LIMITED}");
    }
    Ok(())
}

/// A host restarting while a turn waits for the limit. The first process,
/// with the setting on, runs until its first wait (up to [`RESUME_CAP`]),
/// records 5 s more and is killed; the second resumes the session with
/// `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, which re-runs the interrupted
/// turn by itself (no new prompt), and is recorded until its `result` or
/// [`RESUME_CAP`] (if the limit still holds, it waits again).
fn usage_limit_resume(run: &mut Run) -> Result<()> {
    let id = {
        let mut p = start(run, &["--settings", AUTO_CONTINUE_ON])?;
        p.user(LIMIT_PROMPT)?;
        let waiting = p.watch(RESUME_CAP, |p, line| {
            if is_tool_request(line) {
                no_tools(p, line)?;
            }
            if line["type"] == "result" {
                bail!("the turn ended without waiting for a usage limit; {NOT_LIMITED}");
            }
            Ok(if is_usage_limit_wait(line) {
                Step::Done
            } else {
                Step::Continue
            })
        })?;
        if !waiting {
            p.kill("the turn never waited for a usage limit")?;
            bail!("no wait for a usage limit within the cap; {NOT_LIMITED}");
        }
        p.idle(Duration::from_secs(5), no_tools)?;
        let id = p.session_id.clone().context("no session id reported")?;
        p.kill("a host restarting while the turn waits for the usage limit")?;
        id
    };
    let mut p = start_with_env(
        run,
        &["--settings", AUTO_CONTINUE_ON, "--resume", &id],
        &[RESUME_INTERRUPTED_TURN],
    )?;
    let ended = p.watch(RESUME_CAP, |p, line| {
        if is_tool_request(line) {
            no_tools(p, line)?;
        }
        Ok(if line["type"] == "result" {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    if ended {
        p.finish()
    } else {
        p.kill("the resumed turn had not ended at the cap")
    }
}

/// A host turning auto-resume off while a turn waits for the limit: with
/// the setting on, the turn runs until its first wait (up to
/// [`RESUME_CAP`]); then `apply_flag_settings` turns the setting off and an
/// `interrupt` stops the wait (what oneiric does, ADR 0012), and the turn
/// is recorded until its `result`, or the cap.
fn usage_limit_turn_off(run: &mut Run) -> Result<()> {
    let mut p = start(run, &["--settings", AUTO_CONTINUE_ON])?;
    p.user(LIMIT_PROMPT)?;
    let waiting = p.watch(RESUME_CAP, |p, line| {
        if is_tool_request(line) {
            no_tools(p, line)?;
        }
        if line["type"] == "result" {
            bail!("the turn ended without waiting for a usage limit; {NOT_LIMITED}");
        }
        Ok(if is_usage_limit_wait(line) {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    if !waiting {
        p.kill("the turn never waited for a usage limit")?;
        bail!("no wait for a usage limit within the cap; {NOT_LIMITED}");
    }
    p.call(json!({"subtype": "apply_flag_settings",
                  "settings": {"autoContinueAtUsageLimit": false}}))?;
    p.call(json!({"subtype": "interrupt"}))?;
    let ended = p.watch(RESUME_CAP, |p, line| {
        if is_tool_request(line) {
            no_tools(p, line)?;
        }
        Ok(if line["type"] == "result" {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    if ended {
        p.finish()
    } else {
        p.kill("the interrupted turn had not ended at the cap")
    }
}

/// With the setting off: the limit stops the turn, an `assistant` message
/// with `error: "rate_limit"` and an error `result` (429).
fn usage_limit_stop(run: &mut Run) -> Result<()> {
    let mut p = start(run, &["--settings", AUTO_CONTINUE_OFF])?;
    p.user(LIMIT_PROMPT)?;
    let mut result = Value::Null;
    let ended = p.watch(LIMIT_CAP, |p, line| {
        if is_tool_request(line) {
            no_tools(p, line)?;
        }
        if line["type"] == "result" {
            result = line.clone();
            return Ok(Step::Done);
        }
        Ok(Step::Continue)
    })?;
    if !ended {
        p.kill("no result at the cap")?;
        bail!("the turn had not ended at the cap");
    }
    p.finish()?;
    if result["api_error_status"] != 429 {
        bail!(
            "the turn was not stopped by a usage limit (api_error_status {}); {NOT_LIMITED}",
            result["api_error_status"]
        );
    }
    Ok(())
}
