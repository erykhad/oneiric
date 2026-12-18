//! What each recording does. Prompts are short and the model is the
//! cheapest one that works ([`MODEL`]), since every run spends the user's
//! own usage.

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
}

/// Every scenario, in the order `record-claude` runs them.
pub const ALL: [Scenario; 13] = [
    Scenario {
        name: "plain-turn",
        run: plain_turn,
    },
    Scenario {
        name: "tool-allowed",
        run: tool_allowed,
    },
    Scenario {
        name: "tool-denied",
        run: tool_denied,
    },
    Scenario {
        name: "ask-user-question",
        run: ask_user_question,
    },
    Scenario {
        name: "plan-mode",
        run: plan_mode,
    },
    Scenario {
        name: "interrupt",
        run: interrupt,
    },
    Scenario {
        name: "subagent",
        run: subagent,
    },
    Scenario {
        name: "subagent-background",
        run: subagent_background,
    },
    Scenario {
        name: "compact",
        run: compact,
    },
    Scenario {
        name: "resume",
        run: resume,
    },
    Scenario {
        name: "fork",
        run: fork,
    },
    Scenario {
        name: "set-model",
        run: set_model,
    },
    Scenario {
        name: "two-turns",
        run: two_turns,
    },
];

const MODEL_ARGS: [&str; 2] = ["--model", MODEL];

/// Start a process on [`MODEL`] with `extra` flags and initialize it.
fn start<'r>(run: &'r mut Run, extra: &[&str]) -> Result<Process<'r>> {
    let mut args = MODEL_ARGS.to_vec();
    args.extend_from_slice(extra);
    let mut process = run.spawn(&args)?;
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
