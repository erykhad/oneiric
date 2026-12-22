//! The tools oneiric gives a thread's `claude`: one MCP server served over
//! the control protocol (`sdkMcpServers`, then `mcp_message` requests), so
//! nothing listens anywhere and no other process runs. Its one tool,
//! `create_threads`, starts new threads; what it says of them is in
//! `host_tools.json`.
//!
//! `claude` asks for the handshake and the list of tools before it answers
//! `initialize`, so the session answers those by itself ([`handshake`]). A
//! call is the host's to answer ([`ThreadsAsked`], [`crate::Run::answer`]):
//! it may take the user minutes, which `claude` waits out (recorded).

use serde_json::{Value, json};

/// The server's name, as `claude` is told it in `initialize`.
pub(crate) const SERVER: &str = "oneiric";

/// The tool as `claude` names it. Started with it allowed
/// (`--allowedTools`), `claude` calls it without asking in every
/// permission mode: whether the user is asked is the host's to decide.
pub const CREATE_THREADS: &str = "mcp__oneiric__create_threads";

/// What `claude` is told when the user does not let it create the threads.
pub const THREADS_NOT_ALLOWED: &str =
    "The user did not allow it: no thread was created. Do not ask again unless they say so.";

/// A thread `claude` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewThread {
    pub title: String,
    /// Its first message.
    pub task: String,
    /// Whether it works in a worktree of its own; `None`: not said.
    pub worktree: Option<bool>,
    /// The model it runs, if said.
    pub model: Option<String>,
}

/// `claude` calls `create_threads`; it waits for [`crate::Run::answer`]
/// (allowed: they were created) or [`crate::Run::refuse_threads`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadsAsked {
    /// `claude`'s id for the request; the answer names it.
    pub request_id: String,
    /// The tool call in the conversation, if `claude` says.
    pub tool_call: Option<String>,
    pub threads: Vec<NewThread>,
}

/// A call held until it is answered.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HeldCall {
    /// Its JSON-RPC id.
    id: Value,
    titles: Vec<String>,
}

fn served() -> Value {
    // Valid JSON: a test reads it.
    serde_json::from_str(include_str!("host_tools.json")).unwrap_or_default()
}

/// The answer to MCP message `message`, as a control response's payload,
/// unless it is a call the host has to answer, or gives one up
/// ([`cancelled`]).
pub(crate) fn handshake(message: &Value) -> Option<Value> {
    if cancelled(message).is_some() {
        return None;
    }
    let result = match message["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": message["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER, "version": "1.0.0"},
            "instructions": served()["instructions"],
        }),
        Some("tools/list") => json!({"tools": served()["tools"]}),
        Some("tools/call") if message["params"]["name"] == "create_threads" => return None,
        _ if message["id"].is_null() => return Some(noted()),
        _ => {
            return Some(json!({"mcp_response": {
                "jsonrpc": "2.0", "id": message["id"],
                "error": {"code": -32601, "message": "Method not found"},
            }}));
        }
    };
    Some(response(&message["id"], result))
}

/// The JSON-RPC id of the call `message` gives up, if it does: its turn was
/// interrupted, its subagent stopped, or it took too long (recorded).
pub(crate) fn cancelled(message: &Value) -> Option<&Value> {
    (message["method"] == "notifications/cancelled").then(|| &message["params"]["requestId"])
}

/// The payload that answers a notification: it has no answer in JSON-RPC,
/// but its request on the pipe wants one, an empty result, as the Agent
/// SDKs send.
pub(crate) fn noted() -> Value {
    json!({"mcp_response": {"jsonrpc": "2.0", "result": {}}})
}

/// How many threads one call may ask for (as `host_tools.json` says).
const MOST_THREADS: usize = 20;

/// The longest title kept, in characters.
const TITLE_CHARS: usize = 80;

/// `title` on one line, and no longer than a sidebar has use for.
fn one_line(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().count() <= TITLE_CHARS {
        return title;
    }
    let cut: String = title.chars().take(TITLE_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The threads a `create_threads` call asks for, or the payload that says
/// what is wrong with it.
pub(crate) fn threads_asked(
    request_id: &str,
    message: &Value,
) -> Result<(ThreadsAsked, HeldCall), Value> {
    let id = message["id"].clone();
    let wrong = |what: &str| Err(text(&id, what, true));
    let params = &message["params"];
    let Some(asked) = params["arguments"]["threads"].as_array() else {
        return wrong("threads is missing: pass a list of threads, each with a title and a task.");
    };
    if asked.len() > MOST_THREADS {
        return wrong("Too many: ask for at most 20 threads in one call.");
    }
    let mut threads = Vec::with_capacity(asked.len());
    for thread in asked {
        let words = |name: &str| {
            let words = thread[name].as_str().map(str::trim);
            words.filter(|words| !words.is_empty()).map(str::to_owned)
        };
        let Some(task) = words("task") else {
            return wrong("Every thread needs a task: its first message.");
        };
        threads.push(NewThread {
            title: words("title").map_or_else(String::new, |title| one_line(&title)),
            task,
            worktree: thread["worktree"].as_bool(),
            model: words("model"),
        });
    }
    if threads.is_empty() {
        return wrong("threads is empty: there is nothing to create.");
    }
    let titles = threads.iter().map(|thread| thread.title.clone()).collect();
    let asked = ThreadsAsked {
        request_id: request_id.to_owned(),
        tool_call: params["_meta"]["claudecode/toolUseId"]
            .as_str()
            .map(str::to_owned),
        threads,
    };
    Ok((asked, HeldCall { id, titles }))
}

impl HeldCall {
    /// Whether it is the call with JSON-RPC id `id`.
    pub(crate) fn is(&self, id: &Value) -> bool {
        self.id == *id
    }

    /// The payload that says the threads were created.
    pub(crate) fn created(&self) -> Value {
        let titles: Vec<String> = self
            .titles
            .iter()
            .filter(|title| !title.is_empty())
            .map(|title| format!("\"{title}\""))
            .collect();
        let what = match self.titles.len() {
            1 => "1 thread".to_owned(),
            n => format!("{n} threads"),
        };
        let named = if titles.is_empty() {
            String::new()
        } else {
            format!(": {}", titles.join(", "))
        };
        let said = format!("Created {what}{named}. They work on their own; nothing comes back.");
        text(&self.id, &said, false)
    }

    /// The payload that says why they were not.
    pub(crate) fn refused(&self, why: &str) -> Value {
        text(&self.id, why, true)
    }
}

fn text(id: &Value, text: &str, is_error: bool) -> Value {
    let mut result = json!({"content": [{"type": "text", "text": text}]});
    if is_error {
        result["isError"] = Value::Bool(true);
    }
    response(id, result)
}

fn response(id: &Value, result: Value) -> Value {
    json!({"mcp_response": {"jsonrpc": "2.0", "id": id, "result": result}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::{self, Step};

    const VERSION: &str = "2.1.352";

    /// Every MCP message the recorded `claude`s sent, with what the
    /// recorder answered.
    fn recorded(name: &str) -> Vec<(Value, Value)> {
        let steps = replay::load(VERSION, name, 0);
        let answers: Vec<Value> = steps
            .iter()
            .filter_map(|step| match step {
                Step::In(line) if line["type"] == "control_response" => {
                    Some(line["response"].clone())
                }
                _ => None,
            })
            .collect();
        steps
            .iter()
            .filter_map(|step| match step {
                Step::Out(line) => serde_json::from_str::<Value>(line).ok(),
                _ => None,
            })
            .filter(|line| line["request"]["subtype"] == "mcp_message")
            .map(|line| {
                let answer = answers
                    .iter()
                    .find(|answer| answer["request_id"] == line["request_id"])
                    .unwrap();
                (
                    line["request"]["message"].clone(),
                    answer["response"].clone(),
                )
            })
            .collect()
    }

    /// The handshake and the tools are what the recorded `claude` was
    /// given and used.
    #[test]
    fn the_handshake_is_answered_as_recorded() {
        let messages = recorded("create-threads");
        let methods: Vec<_> = messages.iter().map(|(m, _)| m["method"].clone()).collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "notifications/initialized",
                "tools/list",
                "tools/call"
            ]
        );
        for (message, answer) in &messages[..3] {
            assert_eq!(handshake(message).as_ref(), Some(answer));
        }
        assert_eq!(handshake(&messages[3].0), None, "the host answers a call");
    }

    #[test]
    fn a_recorded_call_says_which_threads_it_wants() {
        let (message, _) = recorded("create-threads").remove(3);
        let (asked, held) = threads_asked("r1", &message).unwrap();
        assert_eq!(asked.request_id, "r1");
        assert_eq!(
            asked.tool_call.as_deref(),
            Some("toolu_000000000000000000000005")
        );
        let titles: Vec<_> = asked.threads.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["Greeting", "Farewell"]);
        assert!(asked.threads[0].task.contains("hello"));
        assert_eq!(asked.threads[0].worktree, None);
        assert_eq!(
            held.created()["mcp_response"],
            json!({"jsonrpc": "2.0", "id": 2, "result": {"content": [{"type": "text", "text":
                "Created 2 threads: \"Greeting\", \"Farewell\". They work on their own; nothing comes back."}]}})
        );
        assert_eq!(
            held.refused("no")["mcp_response"]["result"]["isError"],
            true
        );
    }

    #[test]
    fn a_call_that_makes_no_sense_is_told_what_is_wrong() {
        for (arguments, wrong) in [
            (json!({}), "threads is missing"),
            (json!({"threads": []}), "threads is empty"),
            (
                json!({"threads": [{"title": "x", "task": " "}]}),
                "needs a task",
            ),
        ] {
            let message = json!({"id": 4, "method": "tools/call",
                "params": {"name": "create_threads", "arguments": arguments}});
            let answer = threads_asked("r1", &message).unwrap_err();
            let result = &answer["mcp_response"]["result"];
            assert_eq!(result["isError"], true);
            let said = result["content"][0]["text"].as_str().unwrap();
            assert!(said.contains(wrong), "{said}");
        }
        let many = json!({"id": 4, "params": {"name": "create_threads", "arguments":
            {"threads": vec![json!({"title": "x", "task": "y"}); 21]}}});
        assert!(threads_asked("r1", &many).is_err());
        let unknown = json!({"id": 5, "method": "tools/call", "params": {"name": "delete_all"}});
        let answer = handshake(&unknown).unwrap();
        assert_eq!(answer["mcp_response"]["error"]["code"], -32601);
    }

    /// A title is a line of the sidebar, whatever the agent wrote.
    #[test]
    fn a_title_is_one_short_line() {
        let title = |title: &str| {
            let message = json!({"id": 4, "params": {"name": "create_threads", "arguments":
                {"threads": [{"title": title, "task": "a\nb"}]}}});
            let (asked, _) = threads_asked("r1", &message).unwrap();
            assert_eq!(asked.threads[0].task, "a\nb");
            asked.threads[0].title.clone()
        };
        assert_eq!(title(" Fix\n\tthe  export "), "Fix the export");
        let long = title(&"ż".repeat(200));
        assert_eq!(long.chars().count(), 80);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn the_tool_is_the_one_allowed() {
        let served = served();
        assert_eq!(
            served["tools"][0]["inputSchema"]["properties"]["threads"]["maxItems"],
            MOST_THREADS
        );
        assert_eq!(served["tools"][0]["name"], "create_threads");
        assert_eq!(CREATE_THREADS, format!("mcp__{SERVER}__create_threads"));
    }
}
