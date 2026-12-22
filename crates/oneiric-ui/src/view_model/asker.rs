//! Who asks for an approval, when it is not the thread's own agent (ADR
//! 0011): the line over what it asks. The daemon says who as far as Claude
//! said ([`WireAsker`]); this words it, and never guesses at more.

use oneiric_protocol::WireAsker;

/// The line that says which subagent asks: "Explore subagent · Audit
/// routes/reports", "red · red-blue workflow", or "A subagent".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskerLine {
    pub name: String,
    /// What it was started to do, or the workflow whose agent it is.
    pub about: Option<String>,
    /// The task a click on the line opens in the subagents pane.
    pub opens: Option<String>,
}

impl AskerLine {
    /// The line for `asker`, opening its task if `listed` says that the
    /// thread's tasks have it as a subagent (a workflow's agent is no
    /// task).
    pub fn of(asker: &WireAsker, listed: impl Fn(&str) -> bool) -> Self {
        if let Some(workflow) = &asker.workflow {
            return Self {
                name: asker
                    .description
                    .clone()
                    .unwrap_or_else(|| "An agent".to_owned()),
                about: Some(workflow_label(Some(workflow))),
                opens: None,
            };
        }
        Self {
            name: match &asker.agent_type {
                Some(kind) => format!("{kind} subagent"),
                None => "A subagent".to_owned(),
            },
            about: asker.description.clone(),
            opens: Some(asker.agent_id.clone()).filter(|id| listed(id)),
        }
    }

    /// The whole line, for assistive technology.
    pub fn label(&self) -> String {
        match &self.about {
            Some(about) => format!("Asked by {}: {about}", self.name),
            None => format!("Asked by {}", self.name),
        }
    }
}

/// What a workflow is called: "red-blue workflow", or "workflow" for one
/// Claude did not name.
pub fn workflow_label(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("{name} workflow"),
        None => "workflow".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asker(agent_type: Option<&str>, description: Option<&str>) -> WireAsker {
        WireAsker {
            agent_id: "a1".into(),
            agent_type: agent_type.map(Into::into),
            description: description.map(Into::into),
            workflow: None,
        }
    }

    #[test]
    fn a_subagent_is_named_by_its_type_and_what_it_was_started_to_do() {
        let line = AskerLine::of(
            &asker(Some("Explore"), Some("Audit routes/reports")),
            |id| id == "a1",
        );
        assert_eq!(
            line,
            AskerLine {
                name: "Explore subagent".into(),
                about: Some("Audit routes/reports".into()),
                opens: Some("a1".into()),
            }
        );
        assert_eq!(
            line.label(),
            "Asked by Explore subagent: Audit routes/reports"
        );
    }

    /// One the daemon does not know is only a subagent, and opens nothing.
    #[test]
    fn an_unknown_subagent_is_only_a_subagent() {
        let line = AskerLine::of(&asker(None, None), |_| false);
        assert_eq!(
            (line.name.as_str(), &line.about, &line.opens),
            ("A subagent", &None, &None)
        );
    }

    /// A workflow's agent is no task: it opens nothing, even if a task had
    /// its id.
    #[test]
    fn a_workflows_agent_is_named_with_its_workflow() {
        let agent = |label: Option<&str>| WireAsker {
            workflow: Some("red-blue".into()),
            ..asker(None, label)
        };
        let line = AskerLine::of(&agent(Some("blue")), |_| true);
        assert_eq!(line.name, "blue");
        assert_eq!(line.about.as_deref(), Some("red-blue workflow"));
        assert_eq!(line.opens, None);
        assert_eq!(AskerLine::of(&agent(None), |_| true).name, "An agent");
    }
}
