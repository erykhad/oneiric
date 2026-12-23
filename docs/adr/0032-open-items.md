# 0032: The sidebar lists a project's open pull requests and issues, a page at a time

Status: accepted (2026-12-23)

## Context

The design canvas's sidebar has, under the threads, the open pull requests
and issues of the repository. ADR 0020 reads each thread's own pull
request, and ADR 0023 those of one thread's branches; neither lists the
others. ADR 0022's `find_start_points` lists open issues and pull requests
for a picker, twenty at most, with no way to the next ones.

A repository may have thousands (Zed's has 834 open pull requests and 2,031
issues), and every read is paid from the user's 5,000 GraphQL points an
hour, so they cannot all be read, let alone every minute.

## Decision

- **Of the project shown.** The list is the selected thread's project's, or
  the one a draft is for: the GitHub repository its `origin` points at, as
  for start points (ADR 0022). With no project, no repository or another
  host there is no list, and it does not show until the daemon has said
  there is one, so a project elsewhere never flashes an empty one.
- **By GitHub's cursors.** One query (`oneiric_github::open_items`) reads
  the ten newest of each kind, how many are open in all, and the cursor to
  the next page. "Show more" reads the next ten of its kind. They are
  ordered by when they were opened, which never changes, so a page goes on
  where the last ended whatever was opened or closed meanwhile (sorted by
  their last update, items would jump between pages). One point a read, two
  for a refresh of a hundred of each.
- **The daemon keeps the cursors.** A client follows a project
  (`watch_open_items`) and says only which kind it wants more of
  (`read_more_open_items`). The follower (`oneiric-server`'s `open_items`)
  is the connection's own, as the Pull requests panel's is (ADR 0023): it
  reads at once, every minute, on `refresh_pull_requests` and after an
  action on a pull request, and sends the whole list as far as it was read
  (`open_items`), with `loading` while a page is on its way.
- **A refresh costs one query however far one has scrolled.** It reads
  again as many as are listed, at most a hundred of each (GitHub's largest
  page); older ones stay as they were read, and their cursor with them.
- **Going back to a project goes on from what was read of it.** The
  connection keeps each project's pages, so the list is as long as it was,
  and still there while GitHub cannot be reached. The first refresh reads
  them all again, at most a hundred of each.
- **More is asked for, not scrolled to.** The two kinds share one list, so
  loading as its end comes near would read every pull request before the
  first issue could be reached.
- **A pull request opens in the panel**; with no thread selected, and for
  an issue, its page on GitHub opens. The panel reads the repository a
  thread's branches are pushed to (ADR 0023), which is not `origin` when
  one works on a fork, and there the number is another pull request's. So
  the client says `of_origin` in `watch_pull_requests`, and an action may
  name either repository.
- **The list is resized by its top line** and keeps its height while the
  window is open. The desktop app follows only while the sidebar shows.

## Alternatives rejected

- **`gh pr list` and `gh issue list`**, as start points use: they take a
  limit but no cursor, so the third page means reading the first two again.
- **Cursors in the client**, a request a page: every client would merge
  pages and refreshes itself. What a refresh changes is the daemon's to
  work out.
- **One monitor for every project**, as for the threads' pull requests:
  only one project's list is seen at a time.

## Consequences

- Protocol 1 gains `watch_open_items`, `read_more_open_items` and
  `open_items`, and `watch_pull_requests` an optional `of_origin`,
  additively. Nothing is logged or stored.
- One of the listed items older than the hundred newest may have been
  closed since it was read, until the project is shown again.
- Starting a thread from a row, closed ones and trackers other than GitHub
  come later.
