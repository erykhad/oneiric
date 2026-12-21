//! A pull request's details as the Pull requests panel edits them (ADR
//! 0022): who and what each can be set to, read when its picker opens, and
//! setting them.
//!
//! GitHub links an issue to a pull request by a closing keyword in its
//! description, and has no call to link one otherwise; so an issue added
//! here is a "Closes #12" line there, and one removed is its keyword taken
//! out.

use serde::Deserialize;
use serde_json::json;

use crate::actions::graphql;
use crate::pulls::QueryError;
use crate::remote::Repo;
use crate::run::Gh;
use crate::thread_pulls::{GraphqlError, first_error};

/// How many of each are offered.
const OFFERED: usize = 100;

/// A detail that is picked from a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DetailField {
    Reviewers,
    Assignees,
    Labels,
    Milestone,
    /// The issues it closes when it merges.
    Issues,
}

/// What a detail can be set to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetailOptions {
    /// Those set now first.
    pub options: Vec<DetailOption>,
    /// The repository has more than are listed.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailOption {
    /// What setting it names: GitHub's id, or an issue's number.
    pub id: String,
    /// A login, a team's or label's name, a title.
    pub name: String,
    /// A person's name, a label's description, an issue's number.
    pub detail: Option<String>,
    /// A label's colour: six hex digits.
    pub color: Option<String>,
    /// It is set now.
    pub chosen: bool,
}

/// What `field` of pull request `number` of `repo` can be set to.
pub async fn pull_request_options(
    gh: &dyn Gh,
    repo: &Repo,
    number: u64,
    field: DetailField,
) -> Result<DetailOptions, QueryError> {
    Ok(read(gh, repo, number).await?.options(field))
}

/// Add `add` to `field` of pull request `number`, and take `remove` out;
/// each names an option's id. A milestone is one or none.
pub(crate) async fn set_details(
    gh: &dyn Gh,
    repo: &Repo,
    number: u64,
    field: DetailField,
    add: &[String],
    remove: &[String],
) -> Result<(), String> {
    let details = read(gh, repo, number)
        .await
        .map_err(|err| err.to_string())?;
    let id = &details.pull.id;
    match field {
        DetailField::Reviewers => {
            // Replaces who is asked: GitHub has no call that takes one out.
            let mut asked: Vec<Reviewer> = details
                .requested()
                .filter(|reviewer| !remove.contains(&reviewer.id))
                .cloned()
                .collect();
            for id in add {
                if !asked.iter().any(|reviewer| reviewer.id == *id) {
                    asked.push(Reviewer {
                        id: id.clone(),
                        ..Reviewer::default()
                    });
                }
            }
            let of = |kind: &str| -> Vec<&str> {
                asked
                    .iter()
                    .filter(|reviewer| reviewer.kind() == kind)
                    .map(|reviewer| reviewer.id.as_str())
                    .collect()
            };
            graphql(
                gh,
                "mutation($input: RequestReviewsInput!) { requestReviews(input: $input) { clientMutationId } }",
                json!({ "input": {
                    "pullRequestId": id, "userIds": of("User"), "teamIds": of("Team"),
                    "botIds": of("Bot"), "union": false,
                } }),
            )
            .await
        }
        DetailField::Assignees => {
            if !add.is_empty() {
                graphql(
                    gh,
                    "mutation($input: AddAssigneesToAssignableInput!) { addAssigneesToAssignable(input: $input) { clientMutationId } }",
                    json!({ "input": { "assignableId": id, "assigneeIds": add } }),
                )
                .await?;
            }
            if !remove.is_empty() {
                graphql(
                    gh,
                    "mutation($input: RemoveAssigneesFromAssignableInput!) { removeAssigneesFromAssignable(input: $input) { clientMutationId } }",
                    json!({ "input": { "assignableId": id, "assigneeIds": remove } }),
                )
                .await?;
            }
            Ok(())
        }
        DetailField::Labels => {
            if !add.is_empty() {
                graphql(
                    gh,
                    "mutation($input: AddLabelsToLabelableInput!) { addLabelsToLabelable(input: $input) { clientMutationId } }",
                    json!({ "input": { "labelableId": id, "labelIds": add } }),
                )
                .await?;
            }
            if !remove.is_empty() {
                graphql(
                    gh,
                    "mutation($input: RemoveLabelsFromLabelableInput!) { removeLabelsFromLabelable(input: $input) { clientMutationId } }",
                    json!({ "input": { "labelableId": id, "labelIds": remove } }),
                )
                .await?;
            }
            Ok(())
        }
        DetailField::Milestone => {
            update(
                gh,
                json!({ "pullRequestId": id, "milestoneId": add.first() }),
            )
            .await
        }
        DetailField::Issues => {
            let mut body = details.pull.body.clone();
            for issue in remove {
                body = without_closing(&body, repo, issue).ok_or_else(|| {
                    format!("#{issue} was linked on its GitHub page, not in the description: unlink it there.")
                })?;
            }
            if !add.is_empty() {
                let lines: Vec<String> =
                    add.iter().map(|issue| format!("Closes #{issue}")).collect();
                let kept = body.trim_end();
                body = if kept.is_empty() {
                    lines.join("\n")
                } else {
                    format!("{kept}\n\n{}", lines.join("\n"))
                };
            }
            update(gh, json!({ "pullRequestId": id, "body": body })).await
        }
    }
}

/// Change a pull request's own fields.
pub(crate) async fn update(gh: &dyn Gh, input: serde_json::Value) -> Result<(), String> {
    graphql(
        gh,
        "mutation($input: UpdatePullRequestInput!) { updatePullRequest(input: $input) { clientMutationId } }",
        json!({ "input": input }),
    )
    .await
}

/// The words that make GitHub close an issue when a pull request merges.
const CLOSING: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

/// `body` without its closing references to `issue` ("Closes #12",
/// "fixes: octo/app#12"), and without a line that held nothing else;
/// `None` if it has none.
fn without_closing(body: &str, repo: &Repo, issue: &str) -> Option<String> {
    let full = format!("{}/{}", repo.owner, repo.name).to_lowercase();
    let mark = format!("#{issue}");
    let mut found = false;
    let mut lines: Vec<String> = Vec::new();
    for line in body.lines() {
        let mut line = line.to_owned();
        let mut changed = false;
        let mut from = 0;
        while let Some(at) = line[from..].find(&mark).map(|at| at + from) {
            let end = at + mark.len();
            from = end;
            if line[end..].starts_with(|next: char| next.is_ascii_digit()) {
                continue;
            }
            let before = &line[..at];
            // Lower-casing ASCII keeps every byte where it was.
            let named = before.to_ascii_lowercase();
            let before = &before[..before.len()
                - if named.ends_with(&full) {
                    full.len()
                } else {
                    0
                }];
            let spaced = before.trim_end();
            if spaced.len() == before.len() {
                continue;
            }
            let word_end = spaced.strip_suffix(':').unwrap_or(spaced);
            let start = word_end
                .rfind(|c: char| !c.is_ascii_alphabetic())
                .map_or(0, |at| {
                    at + word_end[at..].chars().next().map_or(1, char::len_utf8)
                });
            if CLOSING.contains(&word_end[start..].to_ascii_lowercase().as_str()) {
                line.replace_range(start..end, "");
                if start == 0 {
                    line = line.trim_start_matches([' ', ',', ';']).to_owned();
                }
                from = start;
                changed = true;
            }
        }
        if changed {
            found = true;
            let left = line.trim_matches([' ', ',', ';', '.', '-', '*']);
            if left.is_empty() {
                continue;
            }
            line = line.trim_end_matches([' ', ',', ';']).to_owned();
        }
        lines.push(line);
    }
    found.then(|| lines.join("\n").trim_end().to_owned())
}

async fn read(gh: &dyn Gh, repo: &Repo, number: u64) -> Result<Details, QueryError> {
    let ran = gh.run(args(repo, number)).await?;
    parse(&ran.stdout).map_err(|reason| {
        let said = ran.stderr.trim();
        QueryError::Failed(if said.is_empty() {
            reason
        } else {
            said.to_owned()
        })
    })
}

/// The pull request's number goes in as `pull`: a variable of its own.
fn args(repo: &Repo, number: u64) -> Vec<String> {
    let person = "__typename ... on User { id login name } ... on Team { id name combinedSlug } \
         ... on Bot { id login } ... on Mannequin { id login }";
    let query = format!(
        "query($o: String!, $n: String!, $pull: Int!) {{ rateLimit {{ cost remaining resetAt }} \
         repository(owner: $o, name: $n) {{ \
         assignableUsers(first: {OFFERED}) {{ totalCount nodes {{ id login name }} }} \
         labels(first: {OFFERED}, orderBy: {{field: NAME, direction: ASC}}) {{ totalCount nodes {{ id name color description }} }} \
         milestones(first: {OFFERED}, states: OPEN) {{ totalCount nodes {{ id title }} }} \
         issues(first: {OFFERED}, states: OPEN, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{ totalCount nodes {{ number title }} }} \
         pullRequest(number: $pull) {{ id body author {{ login }} milestone {{ id title }} \
         labels(first: {OFFERED}) {{ nodes {{ id name color description }} }} \
         assignees(first: {OFFERED}) {{ nodes {{ id login name }} }} \
         closingIssuesReferences(first: {OFFERED}) {{ nodes {{ number title }} }} \
         reviewRequests(first: {OFFERED}) {{ nodes {{ requestedReviewer {{ {person} }} }} }} }} }} }}"
    );
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={query}"),
        "-f".into(),
        format!("o={}", repo.owner),
        "-f".into(),
        format!("n={}", repo.name),
        "-F".into(),
        format!("pull={number}"),
    ]
}

fn parse(stdout: &str) -> Result<Details, String> {
    let answer: Answer = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("GitHub's answer could not be read: {err}"))?;
    let repository = answer.data.and_then(|data| data.repository);
    match repository.map(|repository| (repository.pull_request, repository.offered)) {
        Some((Some(pull), offered)) => Ok(Details { pull, offered }),
        _ => Err(first_error(answer.errors)),
    }
}

/// The pull request's details as they are, and what is offered.
struct Details {
    pull: Pull,
    offered: Offered,
}

impl Details {
    fn requested(&self) -> impl Iterator<Item = &Reviewer> {
        self.pull
            .review_requests
            .nodes
            .iter()
            .flatten()
            .filter_map(|request| request.requested_reviewer.as_ref())
    }

    fn options(&self, field: DetailField) -> DetailOptions {
        let person = |person: &Reviewer, chosen| DetailOption {
            id: person.id.clone(),
            name: person
                .login
                .clone()
                .or_else(|| person.combined_slug.clone())
                .or_else(|| person.name.clone())
                .unwrap_or_default(),
            detail: person.name.clone().filter(|name| !name.is_empty()),
            color: None,
            chosen,
        };
        let label = |label: &LabelNode, chosen| DetailOption {
            id: label.id.clone(),
            name: label.name.clone(),
            detail: label.description.clone().filter(|text| !text.is_empty()),
            color: Some(label.color.clone()),
            chosen,
        };
        let milestone = |milestone: &MilestoneNode, chosen| DetailOption {
            id: milestone.id.clone(),
            name: milestone.title.clone(),
            detail: None,
            color: None,
            chosen,
        };
        let issue = |issue: &IssueNode, chosen| DetailOption {
            id: issue.number.to_string(),
            name: issue.title.clone(),
            detail: Some(format!("#{}", issue.number)),
            color: None,
            chosen,
        };
        let author = self
            .pull
            .author
            .as_ref()
            .map(|author| author.login.as_str());
        let (chosen, offered, total): (Vec<DetailOption>, Vec<DetailOption>, usize) = match field {
            DetailField::Reviewers => (
                self.requested().map(|one| person(one, true)).collect(),
                self.offered
                    .assignable_users
                    .all()
                    // GitHub asks nobody to review their own.
                    .filter(|user| user.login.as_deref() != author)
                    .map(|one| person(one, false))
                    .collect(),
                self.offered.assignable_users.total_count,
            ),
            DetailField::Assignees => (
                self.pull
                    .assignees
                    .all()
                    .map(|one| person(one, true))
                    .collect(),
                self.offered
                    .assignable_users
                    .all()
                    .map(|one| person(one, false))
                    .collect(),
                self.offered.assignable_users.total_count,
            ),
            DetailField::Labels => (
                self.pull.labels.all().map(|one| label(one, true)).collect(),
                self.offered
                    .labels
                    .all()
                    .map(|one| label(one, false))
                    .collect(),
                self.offered.labels.total_count,
            ),
            DetailField::Milestone => (
                self.pull
                    .milestone
                    .iter()
                    .map(|one| milestone(one, true))
                    .collect(),
                self.offered
                    .milestones
                    .all()
                    .map(|one| milestone(one, false))
                    .collect(),
                self.offered.milestones.total_count,
            ),
            DetailField::Issues => (
                self.pull
                    .closing_issues_references
                    .all()
                    .map(|one| issue(one, true))
                    .collect(),
                self.offered
                    .issues
                    .all()
                    .map(|one| issue(one, false))
                    .collect(),
                self.offered.issues.total_count,
            ),
        };
        let more = total > OFFERED;
        let mut options = chosen;
        for option in offered {
            if !options.iter().any(|known| known.id == option.id) {
                options.push(option);
            }
        }
        DetailOptions { options, more }
    }
}

#[derive(Deserialize)]
struct Answer {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

#[derive(Deserialize)]
struct Data {
    repository: Option<Repository>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    pull_request: Option<Pull>,
    #[serde(flatten)]
    offered: Offered,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct Offered {
    assignable_users: Nodes<Reviewer>,
    labels: Nodes<LabelNode>,
    milestones: Nodes<MilestoneNode>,
    issues: Nodes<IssueNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pull {
    id: String,
    #[serde(default)]
    body: String,
    author: Option<Author>,
    milestone: Option<MilestoneNode>,
    #[serde(default)]
    labels: Nodes<LabelNode>,
    #[serde(default)]
    assignees: Nodes<Reviewer>,
    #[serde(default)]
    closing_issues_references: Nodes<IssueNode>,
    #[serde(default)]
    review_requests: Nodes<Request>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", bound = "T: Deserialize<'de>")]
struct Nodes<T> {
    #[serde(default)]
    total_count: usize,
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
}

impl<T> Default for Nodes<T> {
    fn default() -> Self {
        Self {
            total_count: 0,
            nodes: Vec::new(),
        }
    }
}

impl<T> Nodes<T> {
    fn all(&self) -> impl Iterator<Item = &T> {
        self.nodes.iter().flatten()
    }
}

#[derive(Deserialize)]
struct Author {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    requested_reviewer: Option<Reviewer>,
}

/// A user, team, bot or mannequin.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reviewer {
    /// Left out where only users are read.
    #[serde(rename = "__typename")]
    typename: Option<String>,
    #[serde(default)]
    id: String,
    login: Option<String>,
    name: Option<String>,
    combined_slug: Option<String>,
}

impl Reviewer {
    fn kind(&self) -> &str {
        match self.typename.as_deref() {
            Some(kind @ ("Team" | "Bot")) => kind,
            _ => "User",
        }
    }
}

#[derive(Deserialize)]
struct LabelNode {
    id: String,
    name: String,
    #[serde(default)]
    color: String,
    description: Option<String>,
}

#[derive(Deserialize)]
struct MilestoneNode {
    id: String,
    title: String,
}

#[derive(Deserialize)]
struct IssueNode {
    number: u64,
    title: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::tests::Recorder;

    const ANSWER: &str = r#"{"data":{"repository":{
        "assignableUsers":{"totalCount":2,"nodes":[{"id":"U1","login":"octocat","name":"Octo"},{"id":"U2","login":"ana-r","name":""}]},
        "labels":{"totalCount":101,"nodes":[{"id":"L1","name":"bug","color":"d73a4a","description":null},{"id":"L2","name":"db","color":"0075ca","description":"Schema"}]},
        "milestones":{"totalCount":1,"nodes":[{"id":"M1","title":"Q1"}]},
        "issues":{"totalCount":1,"nodes":[{"number":12,"title":"Limit exports"}]},
        "pullRequest":{"id":"PR1","body":"Adds it.\n\nCloses #12","author":{"login":"octocat"},"milestone":null,
          "labels":{"nodes":[{"id":"L2","name":"db","color":"0075ca","description":null}]},
          "assignees":{"nodes":[{"id":"U1","login":"octocat","name":"Octo"}]},
          "closingIssuesReferences":{"nodes":[{"number":12,"title":"Limit exports"}]},
          "reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"Team","id":"T1","name":"Backend","combinedSlug":"octo/backend"}}]}}}}}"#;

    fn names(field: DetailField) -> Vec<(String, bool)> {
        parse(ANSWER)
            .unwrap()
            .options(field)
            .options
            .into_iter()
            .map(|option| (option.name, option.chosen))
            .collect()
    }

    #[test]
    fn what_is_set_comes_first_and_an_author_is_not_asked_to_review() {
        let is = |names: &[(&str, bool)]| -> Vec<(String, bool)> {
            names
                .iter()
                .map(|(name, set)| ((*name).to_owned(), *set))
                .collect()
        };
        assert_eq!(
            names(DetailField::Reviewers),
            is(&[("octo/backend", true), ("ana-r", false)])
        );
        assert_eq!(
            names(DetailField::Assignees),
            is(&[("octocat", true), ("ana-r", false)])
        );
        assert_eq!(
            names(DetailField::Labels),
            is(&[("db", true), ("bug", false)])
        );
        assert_eq!(names(DetailField::Milestone), is(&[("Q1", false)]));
        assert_eq!(names(DetailField::Issues), is(&[("Limit exports", true)]));
        assert!(parse(ANSWER).unwrap().options(DetailField::Labels).more);
    }

    async fn set(field: DetailField, add: &[&str], remove: &[&str]) -> Vec<serde_json::Value> {
        let gh = Recorder::answering(ANSWER);
        let owned =
            |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
        set_details(
            &gh,
            &Repo::new("octo", "app"),
            31,
            field,
            &owned(add),
            &owned(remove),
        )
        .await
        .unwrap();
        gh.inputs()
    }

    /// Asking one more keeps the team already asked, in its own list.
    #[tokio::test]
    async fn reviewers_are_set_as_a_whole() {
        let inputs = set(DetailField::Reviewers, &["U2"], &[]).await;
        assert_eq!(
            inputs,
            [
                json!({ "pullRequestId": "PR1", "userIds": ["U2"], "teamIds": ["T1"], "botIds": [], "union": false })
            ]
        );
        let inputs = set(DetailField::Reviewers, &[], &["T1"]).await;
        assert_eq!(inputs[0]["teamIds"], json!([]));
    }

    #[tokio::test]
    async fn the_rest_are_added_and_taken_out() {
        assert_eq!(
            set(DetailField::Labels, &["L1"], &["L2"]).await,
            [
                json!({ "labelableId": "PR1", "labelIds": ["L1"] }),
                json!({ "labelableId": "PR1", "labelIds": ["L2"] })
            ]
        );
        assert_eq!(
            set(DetailField::Assignees, &["U2"], &[]).await,
            [json!({ "assignableId": "PR1", "assigneeIds": ["U2"] })]
        );
        assert_eq!(
            set(DetailField::Milestone, &["M1"], &[]).await,
            [json!({ "pullRequestId": "PR1", "milestoneId": "M1" })]
        );
        assert_eq!(
            set(DetailField::Milestone, &[], &["M1"]).await,
            [json!({ "pullRequestId": "PR1", "milestoneId": null })]
        );
        assert_eq!(
            set(DetailField::Issues, &["9"], &["12"]).await,
            [json!({ "pullRequestId": "PR1", "body": "Adds it.\n\nCloses #9" })]
        );
    }

    #[test]
    fn a_closing_keyword_is_taken_out_and_nothing_else() {
        let repo = Repo::new("Octo", "app");
        let without = |body: &str| without_closing(body, &repo, "12");
        assert_eq!(without("A\n\nCloses #12").as_deref(), Some("A"));
        assert_eq!(without("- Fixes: octo/app#12\nB").as_deref(), Some("B"));
        assert_eq!(
            without("Resolves #12, closes #13").as_deref(),
            Some("closes #13")
        );
        assert_eq!(without("żółć fixed #12.").as_deref(), Some("żółć ."));
        for kept in [
            "See #12",
            "Closes #123",
            "Encloses #12",
            "Closes#12",
            "Closes a/b#12",
        ] {
            assert_eq!(without(kept), None, "{kept}");
        }
    }
}
