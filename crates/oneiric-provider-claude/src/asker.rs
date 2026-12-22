//! Who asks for an approval: `claude`'s `can_use_tool` names the subagent
//! that asks by an id only (`agent_id`), and what else it wrote says who
//! that is (ADR 0011). A subagent's id is its task's (`task_started`). A
//! workflow's agents are no tasks: their ids are only in the workflow's
//! `task_progress`, whose `workflow_progress` is in no published type, so
//! it is read leniently: an entry of another shape names nobody, and the
//! rest of the message is unaffected.
//!
//! An id neither has shown stays an id: a subagent asks, and nothing says
//! which.

use std::collections::HashMap;

use serde_json::Value;

use crate::message::Message;
use crate::transcript::text_of;

/// The subagent a tool approval comes from, as far as `claude` said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asker {
    /// `claude`'s id for it: its task's, unless it is a workflow's agent.
    pub agent_id: String,
    /// Its type (`general-purpose`).
    pub agent_type: Option<String>,
    /// What it was started to do; for a workflow's agent, its label.
    pub description: Option<String>,
    /// The name of the workflow that started it, if one did.
    pub workflow: Option<String>,
}

/// The subagents one `claude` has named so far, by id. They are kept once
/// they end: a subagent can be asked to go on.
#[derive(Debug, Default)]
pub(crate) struct Askers {
    agents: HashMap<String, Asker>,
    /// The workflows' names, by task id.
    workflows: HashMap<String, Option<String>>,
}

impl Askers {
    /// Take note of the subagents `message` names.
    pub(crate) fn observe(&mut self, message: &Message) {
        let Message::Unknown(value) = message else {
            return;
        };
        if value["type"] != "system" {
            return;
        }
        let Some(task_id) = value["task_id"].as_str() else {
            return;
        };
        match value["subtype"].as_str() {
            Some("task_started") if value["task_type"] == "local_workflow" => {
                self.workflows
                    .insert(task_id.to_owned(), text_of(&value["workflow_name"]));
            }
            Some("task_started") => {
                self.agents.insert(
                    task_id.to_owned(),
                    Asker {
                        agent_id: task_id.to_owned(),
                        agent_type: text_of(&value["subagent_type"]),
                        description: text_of(&value["description"]),
                        workflow: None,
                    },
                );
            }
            Some("task_progress") => {
                let workflow = self.workflows.get(task_id).cloned().flatten();
                let entries = value["workflow_progress"].as_array().into_iter().flatten();
                for entry in entries {
                    let Some(agent_id) = text_of(&entry["agentId"]) else {
                        continue;
                    };
                    self.agents.insert(
                        agent_id.clone(),
                        Asker {
                            agent_id,
                            agent_type: None,
                            description: text_of(&entry["label"]),
                            workflow: workflow.clone(),
                        },
                    );
                }
            }
            _ => {}
        }
    }

    /// Who asks with `request` (a `can_use_tool`'s); `None` when it names
    /// no subagent: the thread's own agent does.
    pub(crate) fn asker(&self, request: &Value) -> Option<Asker> {
        let agent_id = text_of(&request["agent_id"])?;
        Some(self.agents.get(&agent_id).cloned().unwrap_or(Asker {
            agent_id,
            ..Asker::default()
        }))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::message;
    use crate::replay::{self, Step};

    /// Who asked each approval of a recording, read line by line.
    fn askers(name: &str) -> Vec<Option<Asker>> {
        let mut askers = Askers::default();
        let mut asked = Vec::new();
        for step in replay::load("2.1.352", name, 0) {
            let Step::Out(line) = step else { continue };
            let message = message::decode(&line);
            askers.observe(&message);
            if let Message::ControlRequest(request) = &message
                && request.subtype() == Some("can_use_tool")
            {
                asked.push(askers.asker(&request.raw["request"]));
            }
        }
        asked
    }

    #[test]
    fn a_subagent_is_named_by_its_task() {
        for name in [
            "subagent-approval",
            "subagent-approval-background",
            "stop-subagent-asking",
        ] {
            assert_eq!(
                askers(name),
                [Some(Asker {
                    agent_id: "00000000000000002".into(),
                    agent_type: Some("general-purpose".into()),
                    description: Some("Create hello.txt file".into()),
                    workflow: None,
                })],
                "{name}"
            );
        }
    }

    #[test]
    fn the_threads_own_agent_is_nobody_to_name() {
        for name in ["tool-allowed", "plan-mode", "ask-user-question"] {
            let asked = askers(name);
            assert!(!asked.is_empty(), "{name}");
            assert!(asked.iter().all(Option::is_none), "{name}: {asked:?}");
        }
    }

    /// The Workflow call is the thread's agent asking; the write, one of
    /// the workflow's agents.
    #[test]
    fn a_workflows_agent_is_named_by_its_label_and_its_workflow() {
        assert_eq!(
            askers("workflow"),
            [
                None,
                Some(Asker {
                    agent_id: "00000000000000004".into(),
                    agent_type: None,
                    description: Some("blue".into()),
                    workflow: Some("red-blue".into()),
                })
            ]
        );
    }

    fn system(value: Value) -> Message {
        message::decode(&value.to_string())
    }

    #[test]
    fn a_subagent_nothing_named_is_only_its_id() {
        let mut askers = Askers::default();
        askers.observe(&system(json!({"type": "system", "subtype": "task_started",
            "task_id": "a1", "task_type": "local_agent", "description": "Audit routes"})));
        assert_eq!(
            askers.asker(&json!({"agent_id": "a2"})),
            Some(Asker {
                agent_id: "a2".into(),
                ..Asker::default()
            })
        );
    }

    /// `workflow_progress` in any other shape names nobody it cannot read,
    /// and still names those it can.
    #[test]
    fn progress_of_another_shape_loses_only_what_it_does_not_say() {
        let progress = |workflow_progress: Value| {
            let mut askers = Askers::default();
            askers.observe(&system(json!({"type": "system", "subtype": "task_started",
                "task_id": "w1", "task_type": "local_workflow", "workflow_name": "red-blue"})));
            askers.observe(&system(
                json!({"type": "system", "subtype": "task_progress",
                "task_id": "w1", "workflow_progress": workflow_progress}),
            ));
            askers.asker(&json!({"agent_id": "a1"})).unwrap()
        };
        let unknown = Asker {
            agent_id: "a1".into(),
            ..Asker::default()
        };
        for other in [
            json!(null),
            json!("running"),
            json!({"agents": [{"agentId": "a1", "label": "blue"}]}),
            json!([null, 3, "a1", ["a1"], {"agentId": 1, "label": "blue"}, {"label": "blue"}]),
        ] {
            assert_eq!(progress(other.clone()), unknown, "{other}");
        }
        assert_eq!(
            progress(json!([{"agentId": 7}, {"agentId": "a1", "label": ["blue"]}])),
            Asker {
                workflow: Some("red-blue".into()),
                ..unknown
            }
        );
    }
}
