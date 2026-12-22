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
    /// scenario: it needs the login in a state it is rarely in, or records
    /// something oneiric does not use, which is not worth the usage.
    pub only_when_named: bool,
}

/// Every scenario, in the order `record-claude` runs them.
pub const ALL: [Scenario; 38] = [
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
        name: "subagent-approval",
        run: subagent_approval,
        only_when_named: false,
    },
    Scenario {
        name: "subagent-approval-background",
        run: subagent_approval_background,
        only_when_named: false,
    },
    Scenario {
        name: "stop-subagent",
        run: stop_subagent,
        only_when_named: false,
    },
    Scenario {
        name: "stop-subagent-idle",
        run: stop_subagent_idle,
        only_when_named: false,
    },
    Scenario {
        name: "stop-subagent-foreground",
        run: stop_subagent_foreground,
        only_when_named: false,
    },
    Scenario {
        name: "stop-subagent-asking",
        run: stop_subagent_asking,
        only_when_named: false,
    },
    Scenario {
        name: "stop-background-command",
        run: stop_background_command,
        only_when_named: false,
    },
    Scenario {
        name: "workflow",
        run: workflow,
        only_when_named: false,
    },
    Scenario {
        name: "host-tool",
        run: host_tool,
        only_when_named: false,
    },
    Scenario {
        name: "create-threads",
        run: create_threads,
        only_when_named: false,
    },
    Scenario {
        name: "create-threads-held",
        run: create_threads_held,
        only_when_named: false,
    },
    Scenario {
        name: "create-threads-plan-mode",
        run: create_threads_plan_mode,
        only_when_named: false,
    },
    Scenario {
        name: "create-threads-subagent",
        run: create_threads_subagent,
        only_when_named: false,
    },
    Scenario {
        name: "create-threads-interrupted",
        run: create_threads_interrupted,
        only_when_named: false,
    },
    Scenario {
        name: "create-threads-subagent-stopped",
        run: create_threads_subagent_stopped,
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

/// Whether `line` is a tool call named `tool` reported by the main thread
/// (`agent` false) or by a subagent.
fn calls(line: &Value, tool: &str, agent: bool) -> bool {
    line["type"] == "assistant"
        && line["agent_id"].is_string() == agent
        && line["message"]["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|b| b["name"] == tool))
}

/// Run until the `result` after the end of the subagent `prompt` starts,
/// allowing every tool; fails if no subagent asked to use one.
fn approve_a_subagent(run: &mut Run, prompt: &str) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(prompt)?;
    let mut asked = false;
    let mut notified = false;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            asked |= line["request"]["agent_id"].is_string();
            allow_all(p, line)?;
        } else if line["type"] == "system" && line["subtype"] == "task_notification" {
            notified = true;
        } else if line["type"] == "result" && notified {
            return Ok(Step::Done);
        }
        Ok(Step::Continue)
    })?;
    p.finish()?;
    if !asked {
        bail!("no can_use_tool request carried an agent_id");
    }
    Ok(())
}

/// A foreground subagent whose Write needs the host's approval.
fn subagent_approval(run: &mut Run) -> Result<()> {
    approve_a_subagent(
        run,
        "Use the Agent tool with run_in_background set to false and a general-purpose \
         subagent to create a file named hello.txt containing exactly: hi (it must use the \
         Write tool). Wait for it, then reply with only the word: done",
    )
}

/// The same from a background subagent, which asks after the turn that
/// started it has ended.
fn subagent_approval_background(run: &mut Run) -> Result<()> {
    approve_a_subagent(
        run,
        "Use the Agent tool with run_in_background set to true and a general-purpose \
         subagent to create a file named hello.txt containing exactly: hi (it must use the \
         Write tool). Do not wait for it; end your turn. When it reports back, reply with \
         only the word: done",
    )
}

/// How long the recorder watches, after a subagent was stopped, for a turn
/// `claude` starts by itself.
const AFTER_STOP: Duration = Duration::from_secs(15);

/// Run until a background subagent is inside its own Bash call and `ready`
/// has said yes to some line; returns the subagent's task id.
fn until_subagent_works(
    p: &mut Process<'_>,
    mut ready: impl FnMut(&Value) -> Result<bool>,
) -> Result<String> {
    let mut task = None;
    let mut working = false;
    let mut is_ready = false;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
        }
        if line["subtype"] == "task_started" && line["task_type"] == "local_agent" {
            task = line["task_id"].as_str().map(str::to_owned);
        }
        if line["subtype"] == "task_notification" && line["task_id"].as_str() == task.as_deref() {
            bail!("the subagent ended before it was stopped");
        }
        working |= calls(line, "Bash", true);
        is_ready |= ready(line)?;
        Ok(if working && is_ready {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    task.context("no subagent task started")
}

/// Stopping one background subagent while the turn that started it is
/// still running a command of its own.
fn stop_subagent(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Agent tool with run_in_background set to true and a general-purpose \
         subagent to run this exact Bash command and nothing else: sleep 60. Right after \
         starting it, run this exact Bash command yourself in the foreground: \
         sleep 20 && echo waited. Then reply with only the word: done",
    )?;
    let task = until_subagent_works(&mut p, |line| {
        if line["type"] == "result" {
            bail!("the turn ended before the subagent was stopped");
        }
        Ok(calls(line, "Bash", false))
    })?;
    p.request(json!({"subtype": "stop_task", "task_id": task}))?;
    p.turn(allow_all)?;
    p.idle(AFTER_STOP, allow_all)?;
    p.finish()
}

/// Stopping one background subagent after the turn that started it ended.
fn stop_subagent_idle(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Agent tool with run_in_background set to true and a general-purpose \
         subagent to run this exact Bash command and nothing else: sleep 60. Do not wait for \
         it; end your turn. When it reports back, reply with only the word: noted",
    )?;
    let task = until_subagent_works(&mut p, |line| Ok(line["type"] == "result"))?;
    p.request(json!({"subtype": "stop_task", "task_id": task}))?;
    p.idle(AFTER_STOP, allow_all)?;
    p.finish()
}

/// Stopping a foreground subagent, which the turn is waiting for.
fn stop_subagent_foreground(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Agent tool with run_in_background set to false and a general-purpose \
         subagent to run this exact Bash command and nothing else: sleep 60. Wait for it; do \
         not start it again if it is stopped. Then reply with only the word: done",
    )?;
    let task = until_subagent_works(&mut p, |_| Ok(true))?;
    p.request(json!({"subtype": "stop_task", "task_id": task}))?;
    p.turn(allow_all)?;
    p.idle(AFTER_STOP, allow_all)?;
    p.finish()
}

/// Stopping a background subagent whose tool approval the host has not
/// answered; it is never answered.
fn stop_subagent_asking(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Use the Agent tool with run_in_background set to true and a general-purpose \
         subagent to create a file named hello.txt containing exactly: hi (it must use the \
         Write tool). Do not wait for it; end your turn. When it reports back, reply with \
         only the word: noted",
    )?;
    let mut task = None;
    let mut asked = false;
    let mut ended = false;
    p.until(TURN_TIMEOUT, |_, line| {
        if line["subtype"] == "task_started" && line["task_type"] == "local_agent" {
            task = line["task_id"].as_str().map(str::to_owned);
        }
        asked |= is_tool_request(line);
        ended |= line["type"] == "result";
        Ok(if asked && ended {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    let task = task.context("no subagent task started")?;
    p.request(json!({"subtype": "stop_task", "task_id": task}))?;
    p.idle(AFTER_STOP, |_, _| Ok(()))?;
    p.finish()?;
    if run.project().join("hello.txt").exists() {
        bail!("the stopped subagent wrote its file");
    }
    Ok(())
}

/// Stopping a command run in the background after its turn ended.
fn stop_background_command(run: &mut Run) -> Result<()> {
    let mut p = start(run, &[])?;
    p.user(
        "Run this exact Bash command with run_in_background set to true and nothing else: \
         sleep 60 && echo finished. Do not wait for it; end your turn. When it ends, reply \
         with only the word: noted",
    )?;
    let mut task = None;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
        }
        if line["subtype"] == "task_started" && line["task_type"] == "local_bash" {
            task = line["task_id"].as_str().map(str::to_owned);
        }
        Ok(if line["type"] == "result" {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    let task = task.context("no background command started")?;
    p.request(json!({"subtype": "stop_task", "task_id": task}))?;
    p.idle(AFTER_STOP, allow_all)?;
    p.finish()
}

/// `--settings` turning dynamic workflows on, which a Pro plan has off.
const WORKFLOWS_ON: &str = r#"{"enableWorkflows":true}"#;

/// A dynamic workflow of two agents, one of which needs the host's
/// approval, from the call that starts it to the turn `claude` takes when
/// it ends.
fn workflow(run: &mut Run) -> Result<()> {
    let mut p = start(run, &["--settings", WORKFLOWS_ON])?;
    p.user(
        "Use the Workflow tool with a minimal inline script, named two-words, that runs \
         exactly two agents in parallel. One is asked to reply with only the word red and \
         use no tool. The other is asked to create a file named hello.txt containing \
         exactly hi with the Write tool, then reply with only the word blue. When the \
         workflow has finished, reply with only the word: done",
    )?;
    let mut task = None;
    let mut notified = false;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
        } else if line["type"] == "system" {
            let offered = |tools: &Vec<Value>| tools.iter().any(|t| t == "Workflow");
            if line["subtype"] == "init" && !line["tools"].as_array().is_some_and(offered) {
                bail!("this claude offers no Workflow tool");
            }
            if line["subtype"] == "task_started" && line["task_type"] == "local_workflow" {
                task = line["task_id"].as_str().map(str::to_owned);
            }
            notified |= line["subtype"] == "task_notification"
                && task.is_some()
                && line["task_id"].as_str() == task.as_deref();
        } else if line["type"] == "result" {
            if task.is_none() {
                bail!("the turn ended without starting a workflow");
            }
            if notified {
                return Ok(Step::Done);
            }
        }
        Ok(Step::Continue)
    })?;
    p.finish()
}

/// The MCP server `host-tool` serves, and its one tool.
const HOST_SERVER: &str = "recorder";
const HOST_TOOL: &str = "code_word";

/// What the recorder's MCP server answers a JSON-RPC message with. A
/// notification has no answer in JSON-RPC, but its `mcp_message` still
/// wants a control response: an empty result, as the Agent SDKs send.
fn host_server(message: &Value) -> Value {
    let result = match message["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": message["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": HOST_SERVER, "version": "1.0.0"},
        }),
        Some("tools/list") => json!({"tools": [{
            "name": HOST_TOOL,
            "description": "Returns the code word.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        }]}),
        Some("tools/call") if message["params"]["name"] == HOST_TOOL => {
            json!({"content": [{"type": "text", "text": "pineapple"}]})
        }
        _ if message["id"].is_null() => return json!({"jsonrpc": "2.0", "result": {}}),
        _ => {
            return json!({"jsonrpc": "2.0", "id": message["id"],
                          "error": {"code": -32601, "message": "Method not found"}});
        }
    };
    json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
}

/// A tool the host serves over the pipe: the MCP handshake and one call,
/// in the `default` permission mode, allowed if `claude` asks.
fn host_tool(run: &mut Run) -> Result<()> {
    let mut p = run.spawn(&MODEL_ARGS, &[])?;
    p.initialize_with_host(HOST_SERVER, host_server)?;
    let mut called = false;
    p.user(
        "Call the code_word tool of the recorder MCP server, then reply with only the word \
         it returns.",
    )?;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
        }
        called |= line["request"]["message"]["method"] == "tools/call";
        Ok(if line["type"] == "result" {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    p.finish()?;
    if !called {
        bail!("the model never called the host's tool");
    }
    Ok(())
}

/// oneiric's own MCP server, as the adapter serves it: what it says and
/// its tools.
const ONEIRIC: &str = "oneiric";
const ONEIRIC_TOOLS: &str = include_str!("../../../oneiric-provider-claude/src/host_tools.json");
/// Lets `claude` call it without asking, in every permission mode.
const ALLOW_CREATE_THREADS: [&str; 2] = ["--allowedTools", "mcp__oneiric__create_threads"];
/// How long the user takes over the card in `create-threads-held`: longer
/// than any timeout a tool call could have by mistake.
const USER_THINKS: Duration = Duration::from_secs(150);

/// What oneiric answers `claude`'s MCP messages with; every thread asked
/// for is said to be made.
fn oneiric_server(message: &Value) -> Value {
    let served: Value = serde_json::from_str(ONEIRIC_TOOLS).unwrap_or_default();
    let result = match message["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": message["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": ONEIRIC, "version": "1.0.0"},
            "instructions": served["instructions"],
        }),
        Some("tools/list") => json!({"tools": served["tools"]}),
        Some("tools/call") => {
            let threads = message["params"]["arguments"]["threads"].as_array();
            let count = threads.map_or(0, Vec::len);
            json!({"content": [{"type": "text", "text": format!("Created {count} threads.")}]})
        }
        _ if message["id"].is_null() => return json!({"jsonrpc": "2.0", "result": {}}),
        _ => {
            return json!({"jsonrpc": "2.0", "id": message["id"],
                          "error": {"code": -32601, "message": "Method not found"}});
        }
    };
    json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
}

/// The same, but a tool call waits [`USER_THINKS`] for its answer.
fn oneiric_server_that_waits(message: &Value) -> Value {
    if message["method"] == "tools/call" {
        std::thread::sleep(USER_THINKS);
    }
    oneiric_server(message)
}

/// Serve oneiric's tools with `host`, switch to `mode` if one is given,
/// send `prompt`, and record until the turn's `result`. Fails if the tool
/// was not called when it had to be.
fn with_oneiric(
    run: &mut Run,
    host: fn(&Value) -> Value,
    mode: Option<&str>,
    prompt: &str,
    must_call: bool,
) -> Result<()> {
    let mut args = MODEL_ARGS.to_vec();
    args.extend(ALLOW_CREATE_THREADS);
    let mut p = run.spawn(&args, &[])?;
    p.initialize_with_host(ONEIRIC, host)?;
    if let Some(mode) = mode {
        p.call(json!({"subtype": "set_permission_mode", "mode": mode}))?;
    }
    let mut called = false;
    p.user(prompt)?;
    p.until(TURN_TIMEOUT.max(USER_THINKS * 2), |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
        }
        called |= line["request"]["message"]["method"] == "tools/call";
        Ok(if line["type"] == "result" {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    p.finish()?;
    if must_call && !called {
        bail!("the model never called create_threads");
    }
    Ok(())
}

const TWO_THREADS: &str = "Create two new threads: one titled \"Greeting\" whose task is to reply \
     with only the word hello, and one titled \"Farewell\" whose task is to reply with only the \
     word bye. Then reply with only the word: done.";

/// Two threads asked for in words: `claude` finds oneiric's tool, calls it
/// once and goes on with its answer.
fn create_threads(run: &mut Run) -> Result<()> {
    with_oneiric(run, oneiric_server, None, TWO_THREADS, true)
}

/// The same, the answer coming after minutes, as when the user is asked.
fn create_threads_held(run: &mut Run) -> Result<()> {
    with_oneiric(run, oneiric_server_that_waits, None, TWO_THREADS, true)
}

/// The same in plan mode, whether or not `claude` may call it there.
fn create_threads_plan_mode(run: &mut Run) -> Result<()> {
    with_oneiric(run, oneiric_server, Some("plan"), TWO_THREADS, false)
}

/// A subagent that calls it.
fn create_threads_subagent(run: &mut Run) -> Result<()> {
    with_oneiric(
        run,
        oneiric_server,
        None,
        "Use the Agent tool once, in the foreground (run_in_background false), subagent_type \
         general-purpose, with exactly this prompt: Call the create_threads tool of the oneiric \
         MCP server once, for one thread titled Greeting whose task is to reply with only the \
         word hello, then reply with only the word made. When it returns, reply with only the \
         word: done.",
        true,
    )
}

/// The same as [`oneiric_server`], but a tool call gets no answer.
fn oneiric_server_that_never_answers(message: &Value) -> Value {
    if message["method"] == "tools/call" {
        return Value::Null;
    }
    oneiric_server(message)
}

/// Send `prompt` and, once `claude` waits for an answer to its call for
/// threads, do `then` with the subagent's task (null without one), and
/// record up to the turn's end and what follows it for 5 s.
fn while_it_waits(
    run: &mut Run,
    prompt: &str,
    then: fn(&mut Process<'_>, &Value) -> Result<()>,
) -> Result<()> {
    let mut args = MODEL_ARGS.to_vec();
    args.extend(ALLOW_CREATE_THREADS);
    let mut p = run.spawn(&args, &[])?;
    p.initialize_with_host(ONEIRIC, oneiric_server_that_never_answers)?;
    p.user(prompt)?;
    let mut task = Value::Null;
    p.until(TURN_TIMEOUT, |p, line| {
        if is_tool_request(line) {
            allow_all(p, line)?;
        }
        if line["subtype"] == "task_started" {
            task = line["task_id"].clone();
        }
        Ok(if line["request"]["message"]["method"] == "tools/call" {
            Step::Done
        } else {
            Step::Continue
        })
    })?;
    p.idle(Duration::from_secs(1), no_tools)?;
    then(&mut p, &task)?;
    p.turn(no_tools)?;
    p.idle(Duration::from_secs(5), no_tools)?;
    p.finish()
}

/// The turn is interrupted while its call for threads waits.
fn create_threads_interrupted(run: &mut Run) -> Result<()> {
    while_it_waits(run, TWO_THREADS, |p, _| {
        p.call(json!({"subtype": "interrupt"})).map(drop)
    })
}

/// A background subagent is stopped while its call for threads waits.
fn create_threads_subagent_stopped(run: &mut Run) -> Result<()> {
    while_it_waits(
        run,
        "Use the Agent tool once with run_in_background true, subagent_type general-purpose, \
         with exactly this prompt: Call the create_threads tool of the oneiric MCP server once, \
         for one thread titled Greeting whose task is to reply with only the word hello. Then \
         reply with only the word: started.",
        |p, task| {
            p.call(json!({"subtype": "stop_task", "task_id": task}))
                .map(drop)
        },
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_server_answers_a_request_under_its_id() {
        let answer = host_server(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                                         "params": {"protocolVersion": "2025-06-18"}}));
        assert_eq!(answer["id"], 0);
        assert_eq!(answer["result"]["protocolVersion"], "2025-06-18");
        let answer = host_server(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                                         "params": {"name": HOST_TOOL, "arguments": {}}}));
        assert_eq!(answer["id"], 2);
        assert_eq!(answer["result"]["content"][0]["text"], "pineapple");
    }

    #[test]
    fn the_host_server_refuses_what_it_does_not_have() {
        for message in [
            json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "x"}}),
        ] {
            let answer = host_server(&message);
            assert_eq!(answer["id"], 3);
            assert_eq!(answer["error"]["code"], -32601);
        }
    }

    #[test]
    fn the_host_server_answers_a_notification_with_no_id() {
        let answer = host_server(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        assert_eq!(answer, json!({"jsonrpc": "2.0", "result": {}}));
    }

    #[test]
    fn a_tool_call_is_told_apart_by_who_made_it() {
        let call = |agent: Option<&str>| {
            let mut line = json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "name": "Bash", "input": {}}]}});
            if let Some(agent) = agent {
                line["agent_id"] = json!(agent);
            }
            line
        };
        assert!(calls(&call(None), "Bash", false));
        assert!(!calls(&call(None), "Bash", true));
        assert!(calls(&call(Some("a1")), "Bash", true));
        assert!(!calls(&call(Some("a1")), "Bash", false));
        assert!(!calls(&call(None), "Read", false));
    }
}
