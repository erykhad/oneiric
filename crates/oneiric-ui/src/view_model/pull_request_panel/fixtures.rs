//! Pull requests for the gallery and tests: a thread's panel with four,
//! and one of them open in each state the panel draws.

use super::*;

/// Thread `thread`'s panel, signed in as `octocat`, for the gallery and
/// tests: two open pull requests from its worktree's branches (the newer a
/// draft built on the one checked out), a closed one and a merged one.
pub fn fixture(thread: ThreadId, now: u64) -> PullRequestPanel {
    use oneiric_protocol::pull_requests::WireListedPullRequest;
    let hour = 3_600_000;
    let pull = |number: u64, title: &str, state, author: &str, base: &str, head: &str| {
        WirePullRequestSummary {
            number,
            title: title.into(),
            url: format!("https://github.com/acme/web/pull/{number}"),
            state,
            author: Some(author.into()),
            created_at_ms: Some(now - 2 * hour),
            review: None,
            checks: None,
            failing_checks: 0,
            comments: 0,
            base_branch: base.into(),
            head_branch: head.into(),
        }
    };
    let mut ours = pull(
        31,
        "Rate-limit /api/export",
        WirePullRequestState::Open,
        "octocat",
        "eng-410-redis-client",
        "eng-412-rate-limit",
    );
    ours.review = Some(WireReviewDecision::Approved);
    ours.checks = Some(WireChecks::Failing);
    ours.failing_checks = 1;
    ours.comments = 2;
    let mut above = pull(
        34,
        "Rate-limit /api/reports",
        WirePullRequestState::Draft,
        "claude-bot",
        "eng-412-rate-limit",
        "eng-414-reports",
    );
    above.created_at_ms = Some(now - 20 * 60_000);
    above.checks = Some(WireChecks::Pending);
    let mut closed = pull(
        27,
        "Rate-limit with an in-memory counter",
        WirePullRequestState::Closed,
        "octocat",
        "main",
        "eng-412-rate-limit",
    );
    closed.created_at_ms = Some(now - 50 * hour);
    let mut merged = pull(
        24,
        "Move the export route to its own module",
        WirePullRequestState::Merged,
        "octocat",
        "main",
        "eng-411-export-route",
    );
    merged.created_at_ms = Some(now - 80 * hour);
    merged.checks = Some(WireChecks::Passing);
    let listed = |pull_request: WirePullRequestSummary| WireListedPullRequest {
        checked_out: pull_request.number == 31,
        pull_request,
    };
    let mut panel = PullRequestPanel::default();
    panel.set_login(Some("octocat".into()));
    panel.show(Some(thread));
    panel.set_list(
        thread,
        WirePullRequestList {
            repository: Some(WireGithubRepository {
                owner: "acme".into(),
                name: "web".into(),
            }),
            pull_requests: [above, ours, closed, merged].map(listed).into(),
            read_at_ms: Some(now),
            problem: None,
        },
    );
    panel
}

/// The fixture panel with #31 open and read, as board 6 draws it: a check
/// fails, two threads wait, and #29 merges first.
pub fn fixture_open(thread: ThreadId, now: u64) -> PullRequestPanel {
    use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireStaging};
    use oneiric_protocol::pull_requests::{
        WireDiffLine, WireDiffSide, WireIssueRef, WireLabel, WireMerging, WirePullRequestCommit,
        WirePullRequestStack, WireReviewer, WireStackedPullRequest, WireThreadComment,
    };
    let minute = 60_000;
    let mut panel = fixture(thread, now);
    panel.open(31);
    let check = |name: &str, state, run: u64| WireCheck {
        name: name.into(),
        group: Some("ci".into()),
        state,
        url: Some(format!("https://github.com/acme/web/actions/runs/{run}")),
    };
    let commit = |oid: &str, headline: &str, ago: u64| WirePullRequestCommit {
        author: Some("octocat".into()),
        at_ms: Some(now - ago * minute),
        oid: oid.into(),
        short_oid: oid.into(),
        headline: headline.into(),
    };
    let commits = vec![
        commit("c19e0a4", "Add Redis-backed rate limiter", 120),
        commit("8d2b771", "Wire limiter into /api/export", 118),
    ];
    let comment = |id: &str, author: &str, ago: u64, body: &str| WireThreadComment {
        id: id.into(),
        author: Some(author.into()),
        at_ms: Some(now - ago * minute),
        body: body.into(),
        pending: false,
    };
    let line = |number: u32, added, text: &str| WireDiffLine {
        kind: if added {
            WireLineKind::Added
        } else {
            WireLineKind::Context
        },
        old: (!added).then_some(number),
        new: Some(number),
        text: text.into(),
    };
    let review_thread =
        |id: &str, path: &str, excerpt: Vec<WireDiffLine>, comments| WireReviewThread {
            id: id.into(),
            path: path.into(),
            on_file: false,
            line: excerpt.last().and_then(|line| line.new),
            start_line: None,
            side: WireDiffSide::New,
            resolved: false,
            resolved_by: None,
            can_reply: true,
            can_resolve: true,
            excerpt,
            comments,
            more_comments: 0,
        };
    let threads = vec![
        review_thread(
            "PRRT_1",
            "src/server/routes/export.ts",
            vec![
                line(19, false, "router.get("),
                line(20, true, "  '/export',"),
                line(21, true, "  rateLimit({ limit: 10, window: '1m' }),"),
            ],
            vec![
                comment(
                    "PRRC_1",
                    "ana-r",
                    12,
                    "Should the window come from config? Reports will want a different limit.",
                ),
                comment(
                    "PRRC_2",
                    "octocat",
                    4,
                    "Agreed. I'll pull `limit` and `window` from config with these as defaults.",
                ),
            ],
        ),
        review_thread(
            "PRRT_2",
            "src/server/middleware/rateLimit.ts",
            vec![line(9, true, "  const key = `rl:${org}:${minute()}`")],
            vec![comment(
                "PRRC_3",
                "ana-r",
                12,
                "Nit: name the prefix so reports can share it.",
            )],
        ),
    ];
    let file = |path: &str, kind, added, removed| WireChangedFile {
        path: path.into(),
        from: None,
        kind,
        added: Some(added),
        removed: Some(removed),
        staging: WireStaging::Unstaged,
    };
    let stacked = |number, title: &str| WireStackedPullRequest {
        number,
        title: title.into(),
    };
    let mut activity: Vec<WireActivity> =
        commits.iter().cloned().map(WireActivity::Commit).collect();
    activity.push(WireActivity::Review {
        author: Some("ana-r".into()),
        at_ms: Some(now - 12 * minute),
        verdict: WireVerdict::Approved,
        body: String::new(),
        comments: 2,
        threads: vec!["PRRT_1".into(), "PRRT_2".into()],
        url: "https://github.com/acme/web/pull/31#pullrequestreview-1".into(),
    });
    panel.set_view(
        thread,
        31,
        WirePullRequestView {
            pull_request: Some(WirePullRequestOverview {
                repository: WireGithubRepository {
                    owner: "acme".into(),
                    name: "web".into(),
                },
                number: 31,
                title: "Rate-limit /api/export".into(),
                url: "https://github.com/acme/web/pull/31".into(),
                state: WirePullRequestState::Open,
                author: Some("octocat".into()),
                created_at_ms: Some(now - 120 * minute),
                additions: 137,
                deletions: 2,
                changed_files: 3,
                commits: 2,
                comments: 4,
                base_branch: "eng-410-redis-client".into(),
                head_branch: "eng-412-rate-limit".into(),
                stack: Some(WirePullRequestStack {
                    base: "main".into(),
                    pull_requests: vec![
                        stacked(29, "Add Redis client and health check"),
                        stacked(31, "Rate-limit /api/export"),
                        stacked(34, "Rate-limit /api/reports"),
                    ],
                }),
                mergeable: Some(true),
                merging: WireMerging {
                    head_oid: "8d2b771e0c0f4b1f9b3c1c0d5a7e6f4b2a190817".into(),
                    blocked: Some(WireMergeBlock::StackedOn {
                        number: 29,
                        mergeable: true,
                    }),
                    methods: vec![
                        WireMergeMethod::Squash,
                        WireMergeMethod::Merge,
                        WireMergeMethod::Rebase,
                    ],
                    when_ready: WireMergeWhenReady::Unavailable,
                },
                can_edit: true,
                can_triage: true,
                own: true,
                pending_review: None,
                threads,
                unresolved_threads: 2,
                unresolved_from: vec!["ana-r".into()],
                review: Some(WireReviewDecision::Approved),
                reviewers: vec![
                    WireReviewer {
                        name: "ana-r".into(),
                        verdict: WireVerdict::Approved,
                    },
                    WireReviewer {
                        name: "mo-k".into(),
                        verdict: WireVerdict::Requested,
                    },
                ],
                assignees: vec!["octocat".into()],
                labels: vec![
                    WireLabel {
                        name: "backend".into(),
                        color: "1d76db".into(),
                    },
                    WireLabel {
                        name: "rate-limits".into(),
                        color: "fbca04".into(),
                    },
                ],
                milestone: Some("Q1 hardening".into()),
                closing_issues: vec![WireIssueRef {
                    number: 12,
                    title: "Limit exports".into(),
                    url: "https://github.com/acme/web/issues/12".into(),
                }],
                closing_waits_for: None,
                body: "## Summary\n\n- Redis-backed limiter, 10 requests per minute per org\n- 429 with `Retry-After` in seconds\n- Builds on the Redis client from #29\n\n## Testing\n\n`pnpm vitest rateLimit` · 6 passed".into(),
                checks: Some(WireChecks::Failing),
                check_runs: vec![
                    check("lint", WireCheckState::Failed, 1),
                    check("test", WireCheckState::Passed, 2),
                    check("build", WireCheckState::Passed, 3),
                    check("e2e", WireCheckState::Passed, 4),
                ],
                commit_log: commits,
                files: vec![
                    file(
                        "src/server/middleware/rateLimit.ts",
                        WireChangeKind::Added,
                        96,
                        0,
                    ),
                    file(
                        "src/server/middleware/rateLimit.test.ts",
                        WireChangeKind::Added,
                        38,
                        0,
                    ),
                    file(
                        "src/server/routes/export.ts",
                        WireChangeKind::Modified,
                        3,
                        2,
                    ),
                ],
                viewed: vec!["src/server/middleware/rateLimit.ts".into()],
                activity,
                earlier_activity: false,
            }),
            read_at_ms: Some(now),
            problem: None,
        },
    );
    panel
}

/// What was read of #31 in [`fixture_open`], as the daemon sends it.
pub fn fixture_view(thread: ThreadId, now: u64) -> Option<WirePullRequestView> {
    fixture_open(thread, now).view.map(|(_, view)| view)
}

/// The fixture panel with `change` made to what was read of #31.
pub(super) fn fixture_with(
    thread: ThreadId,
    now: u64,
    change: impl FnOnce(&mut WirePullRequestOverview),
) -> PullRequestPanel {
    let mut panel = fixture_open(thread, now);
    if let Some((number, mut view)) = panel.view.clone()
        && let Some(pull) = view.pull_request.as_mut()
    {
        change(pull);
        panel.set_view(thread, number, view);
    }
    panel
}

/// The fixture panel with #31 open and ready to merge: approved, checks
/// green, threads resolved, a comment being written.
pub fn fixture_ready(thread: ThreadId, now: u64) -> PullRequestPanel {
    let mut panel = fixture_with(thread, now, |pull| {
        pull.checks = Some(WireChecks::Passing);
        for check in &mut pull.check_runs {
            check.state = WireCheckState::Passed;
        }
        pull.base_branch = "main".into();
        pull.stack = None;
        pull.unresolved_threads = 0;
        pull.unresolved_from.clear();
        pull.body = "Redis-backed limiter, 10 requests per minute per org.".into();
        pull.merging.blocked = None;
        pull.merging.when_ready = WireMergeWhenReady::Off;
        for thread in &mut pull.threads {
            thread.resolved = true;
            thread.resolved_by = Some("octocat".into());
        }
    });
    panel.toggle_checks();
    panel
        .acts
        .drafts
        .insert((thread, 31), "Merging this before the reports one.".into());
    panel
}

/// The fixture panel with #31 open, merged: no checks, a short
/// description, its activity in view, for the gallery.
pub fn fixture_merged(thread: ThreadId, now: u64) -> PullRequestPanel {
    let minute = 60_000;
    fixture_with(thread, now, |pull| {
        pull.state = WirePullRequestState::Merged;
        pull.mergeable = None;
        pull.merging.blocked = Some(WireMergeBlock::Merged);
        pull.stack = None;
        pull.unresolved_threads = 0;
        pull.unresolved_from.clear();
        pull.labels.clear();
        pull.milestone = None;
        pull.body = "Redis-backed limiter, 10 requests per minute per org.".into();
        pull.checks = None;
        pull.check_runs.clear();
        pull.review = None;
        pull.activity.extend([
            WireActivity::Comment {
                author: Some("mo-k".into()),
                at_ms: Some(now - 8 * minute),
                body: "Thanks, **merging** once CI is green.".into(),
                url: "https://github.com/acme/web/pull/31#issuecomment-2".into(),
            },
            WireActivity::Merged {
                actor: Some("mo-k".into()),
                at_ms: Some(now - 5 * minute),
                into: "eng-410-redis-client".into(),
            },
        ]);
    })
}

/// The fixture panel with #31's Changes tab open: a file viewed, one with a
/// thread on its lines, and a test.
pub fn fixture_changes(thread: ThreadId, now: u64) -> PullRequestPanel {
    use oneiric_protocol::pull_requests::{
        WireDiffHunk, WireDiffLine, WireFileDiff, WirePullRequestChanges,
    };
    let mut panel = fixture_open(thread, now);
    panel.select_tab(PullRequestTab::Changes);
    let files = panel
        .read()
        .map_or_else(Vec::new, |pull| pull.files.clone());
    let line = |kind, number: u32, text: &str| WireDiffLine {
        kind,
        old: (kind != WireLineKind::Added).then_some(number),
        new: (kind != WireLineKind::Deleted).then_some(number),
        text: text.into(),
    };
    let hunks = [
        (
            "",
            vec![
                line(
                    WireLineKind::Added,
                    8,
                    "export async function hit(org: string) {",
                ),
                line(
                    WireLineKind::Added,
                    9,
                    "  const key = `rl:${org}:${minute()}`",
                ),
            ],
        ),
        (
            "import { exportRows } from '../services/export'",
            vec![
                line(WireLineKind::Context, 19, "router.get("),
                line(WireLineKind::Deleted, 20, "  '/export', requireOrg,"),
                line(WireLineKind::Added, 20, "  '/export',"),
                line(
                    WireLineKind::Added,
                    21,
                    "  rateLimit({ limit: 10, window: '1m' }),",
                ),
                line(WireLineKind::Context, 22, "  async (req, res) => {"),
            ],
        ),
        (
            "",
            vec![line(
                WireLineKind::Added,
                1,
                "import { hit } from './rateLimit'",
            )],
        ),
    ];
    // As the daemon lists them: by path.
    let order = [0, 2, 1];
    let files = order
        .into_iter()
        .zip(hunks)
        .filter_map(|(at, (context, lines))| {
            Some(WireFileDiff {
                file: files.get(at)?.clone(),
                hunks: vec![WireDiffHunk {
                    context: context.into(),
                    lines,
                }],
                missing: None,
            })
        })
        .collect();
    panel.set_changes(
        thread,
        31,
        WirePullRequestChanges {
            head_oid: "8d2b771e0c0f4b1f9b3c1c0d5a7e6f4b2a190817".into(),
            files,
            more: false,
            viewed: Vec::new(),
            problem: None,
        },
    );
    panel
}

/// The same with a review of somebody else's pull request started, and a
/// comment of the user's waiting in it.
pub fn fixture_reviewing(thread: ThreadId, now: u64) -> PullRequestPanel {
    let mut panel = fixture_changes(thread, now);
    if let Some((number, mut view)) = panel.view.clone()
        && let Some(pull) = view.pull_request.as_mut()
    {
        pull.own = false;
        pull.author = Some("mo-k".into());
        pull.pending_review = Some(1);
        if let Some(comment) = pull
            .threads
            .first_mut()
            .and_then(|thread| thread.comments.first_mut())
        {
            comment.author = Some("octocat".into());
            comment.pending = true;
        }
        if let Some(thread) = pull.threads.first_mut() {
            thread.comments.truncate(1);
        }
        panel.set_view(thread, number, view);
    }
    panel
}
