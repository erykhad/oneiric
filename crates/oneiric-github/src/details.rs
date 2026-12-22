//! A pull request's details as the Pull requests panel edits them (ADR
//! 0023): who and what each can be set to, read when its picker opens, and
//! setting them.
//!
//! GitHub links an issue to a pull request by a closing keyword in its
//! description, and has no call to link one otherwise; so an issue added
//! here is a "Closes #12" line there, and one removed is its keyword taken
//! out.

use serde::Deserialize;
use serde_json::json;

use crate::actions::{delete, graphql};
use crate::closing::{Issue, closed_by, with_closing, without_closing};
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
    /// What setting it names: GitHub's id, or an issue in full
    /// ("octo/app#12").
    pub id: String,
    /// A login, a team's or label's name, a title.
    pub name: String,
    /// A person's name, a label's description, an issue's number.
    pub detail: Option<String>,
    /// A label's colour: six hex digits.
    pub color: Option<String>,
    /// It is set now; an issue also when the description names it and
    /// GitHub has not linked it.
    pub chosen: bool,
}

/// What `field` of pull request `number` of `repo` can be set to.
pub async fn pull_request_options(
    gh: &dyn Gh,
    repo: &Repo,
    number: u64,
    field: DetailField,
) -> Result<DetailOptions, QueryError> {
    Ok(read(gh, repo, number).await?.options(repo, field))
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
            if !add.is_empty() {
                // Only people are offered.
                graphql(
                    gh,
                    "mutation($input: RequestReviewsInput!) { requestReviews(input: $input) { clientMutationId } }",
                    json!({ "input": { "pullRequestId": id, "userIds": add, "union": true } }),
                )
                .await?;
            }
            // GraphQL can only replace everyone asked, among them those the
            // user cannot see; the REST API takes out who it is given.
            let (mut people, mut teams) = (Vec::new(), Vec::new());
            for asked in details.requested() {
                if !remove.contains(&asked.id) {
                    continue;
                }
                match (&asked.login, &asked.combined_slug) {
                    (Some(login), _) if asked.is_bot() => people.push(format!("{login}[bot]")),
                    (Some(login), _) => people.push(login.clone()),
                    (None, Some(slug)) => {
                        teams.push(slug.rsplit('/').next().unwrap_or(slug).to_owned());
                    }
                    (None, None) => {}
                }
            }
            if people.is_empty() && teams.is_empty() {
                return Ok(());
            }
            delete(
                gh,
                format!(
                    "repos/{}/{}/pulls/{number}/requested_reviewers",
                    repo.owner, repo.name
                ),
                json!({ "reviewers": people, "team_reviewers": teams }),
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
            let issues = |ids: &[String]| -> Result<Vec<Issue>, String> {
                ids.iter()
                    .map(|id| Issue::from_full(id).ok_or_else(|| format!("{id} is no issue.")))
                    .collect()
            };
            for issue in issues(remove)? {
                body = without_closing(&body, repo, &issue).ok_or_else(|| {
                    format!(
                        "{} was linked on its GitHub page, not in the description: unlink it there.",
                        issue.short(repo)
                    )
                })?;
            }
            body = with_closing(&body, repo, &issues(add)?);
            if body == details.pull.body {
                return Ok(());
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
         closingIssuesReferences(first: {OFFERED}) {{ nodes {{ number title repository {{ nameWithOwner }} }} }} \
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

    /// The issues linked, and those the description closes that are not.
    fn issues(&self, repo: &Repo) -> Vec<DetailOption> {
        let mut issues: Vec<(Issue, &str)> = self
            .pull
            .closing_issues_references
            .all()
            .map(|node| (node.issue(repo), node.title.as_str()))
            .collect();
        for named in closed_by(&self.pull.body, repo) {
            if !issues.iter().any(|(issue, _)| *issue == named) {
                let title = self
                    .offered
                    .issues
                    .all()
                    .find(|node| node.issue(repo) == named)
                    .map_or("", |node| node.title.as_str());
                issues.push((named, title));
            }
        }
        issues
            .into_iter()
            .map(|(issue, title)| issue_option(&issue, title, repo, true))
            .collect()
    }

    fn options(&self, repo: &Repo, field: DetailField) -> DetailOptions {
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
                self.issues(repo),
                self.offered
                    .issues
                    .all()
                    .map(|one| issue_option(&one.issue(repo), &one.title, repo, false))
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

fn issue_option(issue: &Issue, title: &str, repo: &Repo, chosen: bool) -> DetailOption {
    let short = issue.short(repo);
    DetailOption {
        id: issue.full(),
        name: if title.is_empty() {
            short.clone()
        } else {
            title.to_owned()
        },
        detail: (!title.is_empty()).then_some(short),
        color: None,
        chosen,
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
    fn is_bot(&self) -> bool {
        self.typename.as_deref() == Some("Bot")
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
    /// Read where it may be another than the pull request's.
    repository: Option<RepositoryName>,
}

impl IssueNode {
    fn issue(&self, home: &Repo) -> Issue {
        let named = self
            .repository
            .as_ref()
            .and_then(|repository| repository.name_with_owner.split_once('/'));
        match named {
            Some((owner, name)) => Issue::new(&Repo::new(owner, name), self.number),
            None => Issue::new(home, self.number),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryName {
    name_with_owner: String,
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
          "closingIssuesReferences":{"nodes":[{"number":12,"title":"Theirs","repository":{"nameWithOwner":"octo/lib"}}]},
          "reviewRequests":{"nodes":[{"requestedReviewer":null},{"requestedReviewer":{"__typename":"Team","id":"T1","name":"Backend","combinedSlug":"octo/backend"}},
            {"requestedReviewer":{"__typename":"Bot","id":"B1","login":"copilot"}}]}}}}}"#;

    fn names(field: DetailField) -> Vec<(String, bool)> {
        parse(ANSWER)
            .unwrap()
            .options(&Repo::new("octo", "app"), field)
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
            is(&[("octo/backend", true), ("copilot", true), ("ana-r", false)])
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
        // Another repository's #12 is not this one's, which the
        // description closes though GitHub has not linked it.
        assert_eq!(
            names(DetailField::Issues),
            is(&[("Theirs", true), ("Limit exports", true)])
        );
        let repo = Repo::new("octo", "app");
        let offered = |field| parse(ANSWER).unwrap().options(&repo, field);
        assert!(offered(DetailField::Labels).more);
        let issues = offered(DetailField::Issues).options;
        assert_eq!(issues[0].detail.as_deref(), Some("octo/lib#12"));
        assert_eq!(issues[1].id, "octo/app#12");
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

    /// Asking one more leaves the others asked, those the user cannot see
    /// among them; taking one out names only them.
    #[tokio::test]
    async fn only_the_reviewers_that_changed_are_named() {
        assert_eq!(
            set(DetailField::Reviewers, &["U2"], &[]).await,
            [json!({ "pullRequestId": "PR1", "userIds": ["U2"], "union": true })]
        );
        let gh = Recorder::answering(ANSWER);
        let gone = ["T1".to_owned(), "B1".to_owned(), "elsewhere".to_owned()];
        let repo = Repo::new("octo", "app");
        set_details(&gh, &repo, 31, DetailField::Reviewers, &[], &gone)
            .await
            .unwrap();
        let (args, input) = gh.calls().remove(1);
        assert_eq!(
            args,
            "api --method DELETE repos/octo/app/pulls/31/requested_reviewers --input -"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&input).unwrap(),
            json!({ "reviewers": ["copilot[bot]"], "team_reviewers": ["backend"] })
        );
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
            set(DetailField::Issues, &["octo/app#9"], &["octo/app#12"]).await,
            [json!({ "pullRequestId": "PR1", "body": "Adds it.\n\nCloses #9" })]
        );
        assert!(
            set(DetailField::Issues, &["octo/app#12"], &[])
                .await
                .is_empty(),
            "it is there already"
        );
    }
}
