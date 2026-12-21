//! Scrubbing a recording before it is committed: deterministic, and run
//! over each record line's raw JSON text, so the CLI's own key order and
//! spelling survive.
//!
//! Replacements, in this order:
//! - Fields whose value is always replaced: the login's
//!   `credential_expires_at`; the account's usage and when its windows
//!   reset, in `rate_limit_event`, in `api_retry`'s `usage_limit` and in a
//!   `get_usage` response (`utilization`, `utilization_precise`,
//!   `resetsAt`, `resets_at` as a number or an ISO time,
//!   `overageResetsAt`, and the extra usage's `monthly_limit` and
//!   `used_credits`); and a `get_usage` response's `behaviors`, which
//!   names the user's own skills, plugins and MCP servers (`null`).
//! - Literal secrets known up front (the sample project's folder, the
//!   recorder's identity: see [`Identity`](super::Identity), the account's email and
//!   organization): replaced, ignoring ASCII case and only at word
//!   boundaries (digits may follow: `max2`, not `max_tokens`), in every
//!   form they take in JSON text (escaped once, and escaped twice for JSON
//!   inside a JSON string), by fixed placeholders. Never inside a
//!   placeholder, so a user named `user` leaves `<user>` alone.
//! - What is left of the sample project's folder name where the CLI cut a
//!   text off inside it (a workflow agent's `lastToolSummary`), so that the
//!   whole name no longer matches: `sample-project`.
//! - IANA time zone names (`Europe/Warsaw`, as a usage-limit message
//!   gives the reset time in): `<timezone>`.
//! - Identifiers found by shape (UUIDs, `toolu_`/`msg_`/`req_`/`srvtoolu_`
//!   ids, workflow run ids (`wf_`), hex tokens of 12 or more characters
//!   such as usage-scope keys and pipe names, email addresses other than a few public ones): each
//!   distinct value gets a placeholder of the same shape, numbered in
//!   order of first appearance in the file, so a session id or tool use id
//!   still matches wherever it recurs. Placeholders are left alone, so
//!   scrubbing a scrubbed file changes nothing.
//!
//! A streamed content block (its `content_block_delta` lines:
//! `partial_json`, `text` or `thinking`) is scrubbed as one text, since a
//! path or a name is often split across two deltas. The scrubbed text is
//! then cut back into the same number of deltas; a cut that would fall
//! inside a placeholder moves to its end, which can leave a delta empty.
//!
//! [`Scrubber::leaks_in`] is the final check before a recording is
//! written: nothing [`leaks`] finds, and no literal secret left.

use std::collections::HashMap;

use anyhow::{Context, Result};
use serde_json::Value;

/// Placeholder email address for any address found in a recording.
pub const EMAIL: &str = "user@example.com";

/// Email addresses kept as they are: public, and naming no one.
const PUBLIC_EMAILS: [&str; 3] = [EMAIL, "noreply@anthropic.com", "noreply@github.com"];

/// Prefixes of Anthropic ids replaced by shape (the rest is 20 or more
/// ASCII letters and digits).
const ID_PREFIXES: [&str; 4] = ["srvtoolu_", "toolu_", "msg_", "req_"];

/// The fixed time every replaced timestamp becomes, as an ISO time and in
/// unix seconds.
const FIXED_TIME: &str = "2000-01-01T00:00:00.000Z";
const FIXED_UNIX: &str = "946684800";

/// String fields whose value is replaced whatever it is: (key, fixed
/// value). `credential_expires_at` (on `result`) is when the login's
/// credential expires; `resets_at` (in a `get_usage` response) when a
/// usage window resets.
const SECRET_FIELDS: [(&str, &str); 2] = [
    ("credential_expires_at", FIXED_TIME),
    ("resets_at", FIXED_TIME),
];

/// Number fields whose value is replaced whatever it is: the account's
/// usage and when its windows reset (`rate_limit_event`, `api_retry`'s
/// `usage_limit`, a `get_usage` response). `null` is left alone.
const SECRET_NUMBERS: [(&str, &str); 8] = [
    ("utilization", "0"),
    ("utilization_precise", "0"),
    ("surpassedThreshold", "0"),
    ("resetsAt", FIXED_UNIX),
    ("resets_at", FIXED_UNIX),
    ("overageResetsAt", FIXED_UNIX),
    ("monthly_limit", "0"),
    ("used_credits", "0"),
];

/// Object fields replaced by `null` whatever they hold: a `get_usage`
/// response's `behaviors`, a scan of the user's local transcripts that
/// names their skills, plugins and MCP servers (`skip_behaviors` should
/// already leave it `null`).
const SECRET_OBJECTS: [&str; 1] = ["behaviors"];

/// What a recording's temporary folder is named, before its random part,
/// and what the name becomes.
pub const RECORDING_FOLDER: &str = "oneiric-claude-recording-";
pub const RECORDING_FOLDER_PLACEHOLDER: &str = "sample-project";

/// What an IANA time zone name becomes.
pub const TIME_ZONE: &str = "<timezone>";

/// The areas IANA time zone names start with (`Europe/Warsaw`); `Etc/`
/// names (`Etc/UTC`) name no place.
const TIME_ZONE_AREAS: [&str; 10] = [
    "Africa",
    "America",
    "Antarctica",
    "Arctic",
    "Asia",
    "Atlantic",
    "Australia",
    "Europe",
    "Indian",
    "Pacific",
];

/// What every UUID placeholder starts with.
const UUID_PLACEHOLDER: &str = "00000000-0000-0000-0000-";

/// The shortest hex token [`Scrubber`] replaces.
const HEX_MIN: usize = 12;

/// A replacement of `start..end` of a text by `with`.
struct Edit {
    start: usize,
    end: usize,
    with: String,
}

/// `text` with `edits` (in order, not overlapping) applied; each cut in
/// `cuts` (byte offsets into `text`, ascending) moves with the text around
/// it, or to the end of the replacement if it fell inside one.
fn apply(text: &str, edits: &[Edit], cuts: &mut [usize]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for edit in edits {
        out.push_str(&text[copied..edit.start]);
        out.push_str(&edit.with);
        copied = edit.end;
    }
    out.push_str(&text[copied..]);
    for cut in cuts.iter_mut() {
        let mut shift: isize = 0;
        let mut moved = None;
        for edit in edits {
            if *cut <= edit.start {
                break;
            }
            let replaced = edit.end - edit.start;
            if *cut < edit.end {
                moved = Some(edit.start.saturating_add_signed(shift) + edit.with.len());
                break;
            }
            shift += edit.with.len() as isize - replaced as isize;
        }
        *cut = moved.unwrap_or_else(|| cut.saturating_add_signed(shift));
    }
    out
}

/// A scrubber for one recording file. Feed it the whole file
/// ([`Scrubber::file`]), or lines in order ([`Scrubber::line`]).
#[derive(Debug, Default)]
pub struct Scrubber {
    /// (needle as it appears in JSON text, placeholder in the same form),
    /// longest needle first.
    literals: Vec<(String, String)>,
    uuids: HashMap<String, String>,
    ids: HashMap<String, String>,
    hex: HashMap<String, String>,
    workflows: HashMap<String, String>,
    /// The last number given to each kind of placeholder.
    last_uuid: u64,
    last_id: u64,
    last_hex: u64,
    last_workflow: u64,
}

impl Scrubber {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace `secret` (ignoring ASCII case, at word boundaries) with
    /// `placeholder` wherever it appears. Secrets shorter than three
    /// characters are ignored, since they would match too much; so is a
    /// secret whose JSON form an earlier call already gave a placeholder.
    pub fn literal(&mut self, secret: &str, placeholder: &str) {
        if secret.chars().count() < 3 {
            return;
        }
        let mut forms = vec![(secret.to_owned(), placeholder.to_owned())];
        // Forward slashes too, for a Windows path.
        if secret.contains('\\') {
            forms.push((secret.replace('\\', "/"), placeholder.replace('\\', "/")));
        }
        for (secret, placeholder) in forms {
            let once = (escape(&secret), escape(&placeholder));
            let twice = (escape(&once.0), escape(&once.1));
            let ascii = (escape_ascii(&once.0), escape_ascii(&once.1));
            for pair in [once, twice, ascii] {
                if !self
                    .literals
                    .iter()
                    .any(|(needle, _)| needle.eq_ignore_ascii_case(&pair.0))
                {
                    self.literals.push(pair);
                }
            }
        }
        self.literals
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    }

    /// Continue numbering after the placeholders already in `text` (a
    /// scrubbed file scrubbed again), so a new value never gets a number
    /// one of them has.
    pub fn seed(&mut self, text: &str) {
        let bytes = text.as_bytes();
        for (at, _) in text.match_indices(UUID_PLACEHOLDER) {
            if let Some(n) = bytes
                .get(at..at + 36)
                .filter(|b| is_uuid(b))
                .and_then(|b| std::str::from_utf8(&b[24..]).ok())
                .and_then(|digits| digits.parse().ok())
            {
                self.last_uuid = self.last_uuid.max(n);
            }
        }
        for (_, rest, end) in id_tokens(text) {
            if let Ok(n) = text[rest..end].parse::<u64>() {
                self.last_id = self.last_id.max(n);
            }
        }
        for (start, end) in workflow_runs(text) {
            if let Ok(n) = text[start + 3..end - 4].parse::<u64>() {
                self.last_workflow = self.last_workflow.max(n);
            }
        }
        for (start, end) in alphanumeric_runs(text) {
            let token = &text[start..end];
            let zeros = token.len() - token.trim_start_matches('0').len();
            if token.len() >= HEX_MIN
                && zeros >= 4
                && token.bytes().all(|b| b.is_ascii_digit())
                && let Ok(n) = token.parse::<u64>()
            {
                self.last_hex = self.last_hex.max(n);
            }
        }
    }

    /// Scrub a whole recording file, given as its record lines, keeping
    /// their number and order. A line holding a streamed delta gets its
    /// share of its block's scrubbed text.
    pub fn file(&mut self, lines: &[&str]) -> Result<Vec<String>> {
        let blocks = streamed_blocks(lines);
        let mut owner = HashMap::new();
        for (b, block) in blocks.iter().enumerate() {
            for (c, line) in block.lines.iter().enumerate() {
                owner.insert(*line, (b, c));
            }
        }
        let mut scrubbed: Vec<Option<Vec<String>>> = vec![None; blocks.len()];
        let mut out = Vec::with_capacity(lines.len());
        for (i, line) in lines.iter().enumerate() {
            let Some(&(b, c)) = owner.get(&i) else {
                out.push(self.line(line));
                continue;
            };
            let chunks = match &mut scrubbed[b] {
                Some(chunks) => chunks,
                slot => slot.insert(
                    self.block(&blocks[b].chunks)
                        .with_context(|| format!("scrubbing the block at line {}", i + 1))?,
                ),
            };
            out.push(self.delta_line(line, &chunks[c])?);
        }
        Ok(out)
    }

    /// Scrub one line of JSON text on its own.
    pub fn line(&mut self, text: &str) -> String {
        self.scrub(text, &mut [])
    }

    /// One block's deltas (decoded), scrubbed as one text and cut back
    /// into as many.
    fn block(&mut self, chunks: &[String]) -> Result<Vec<String>> {
        // Scrub the text as it appears inside a JSON string, as every
        // other line is scrubbed.
        let escaped: Vec<String> = chunks.iter().map(|c| escape(c)).collect();
        let mut cuts: Vec<usize> = escaped
            .iter()
            .scan(0, |end, chunk| {
                *end += chunk.len();
                Some(*end)
            })
            .collect();
        cuts.pop();
        let joined = self.scrub(&escaped.concat(), &mut cuts);
        let mut pieces = Vec::with_capacity(chunks.len());
        let mut start = 0;
        for end in cuts.into_iter().chain([joined.len()]) {
            let piece = joined
                .get(start..end)
                .context("a cut fell inside a character")?;
            let decoded: String = serde_json::from_str(&format!("\"{piece}\""))
                .with_context(|| format!("a cut fell inside an escape: {piece}"))?;
            pieces.push(decoded);
            start = end;
        }
        Ok(pieces)
    }

    /// A delta line with its text replaced by `chunk` (already scrubbed)
    /// and the rest of the line scrubbed.
    fn delta_line(&mut self, line: &str, chunk: &str) -> Result<String> {
        let (start, end) = delta_value(line).context("a delta line without its text")?;
        let blank = format!("{}{}", &line[..start], &line[end..]);
        let scrubbed = self.line(&blank);
        let (at, _) = delta_value(&scrubbed).context("scrubbing lost a delta's text")?;
        Ok(format!(
            "{}{}{}",
            &scrubbed[..at],
            escape(chunk),
            &scrubbed[at..]
        ))
    }

    /// The final check before a scrubbed recording is written, given as
    /// its record lines: what [`leaks`] finds, and the placeholder of each
    /// literal secret still found (never the secret itself), on each line
    /// and in each streamed block's joined text.
    pub fn leaks_in(&self, lines: &[&str]) -> Vec<String> {
        let mut found = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            for kind in self.literals_found(line).into_iter().chain(leaks(line)) {
                found.push(format!("line {}: {kind}", i + 1));
            }
        }
        for block in streamed_blocks(lines) {
            let joined = block.joined();
            let at = block.lines[0] + 1;
            let kinds = self.literals_found(&escape(&joined));
            for kind in kinds.into_iter().chain(leaks(&joined)) {
                found.push(format!("the block streamed at line {at}: {kind}"));
            }
        }
        found
    }

    /// The placeholders of the literal secrets found in `text`, each once.
    fn literals_found(&self, text: &str) -> Vec<String> {
        let protected = self.placeholders();
        let mut kinds: Vec<String> = self
            .literals
            .iter()
            .filter(|(needle, _)| !literal_matches(text, needle, &protected).is_empty())
            .map(|(_, placeholder)| placeholder.clone())
            .collect();
        kinds.sort();
        kinds.dedup();
        kinds
    }

    /// Every placeholder a literal secret or an email address becomes:
    /// text no literal is matched inside, so a secret that is also a
    /// placeholder's word (a user named `user`, a host named `home`) never
    /// scrubs a placeholder again.
    fn placeholders(&self) -> Vec<&str> {
        let mut found: Vec<&str> = self.literals.iter().map(|(_, p)| p.as_str()).collect();
        found.push(EMAIL);
        found.push(TIME_ZONE);
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Every replacement, in order, on `text`; `cuts` move with it.
    fn scrub(&mut self, text: &str, cuts: &mut [usize]) -> String {
        let mut text = text.to_owned();
        for (key, value) in SECRET_FIELDS {
            text = apply(&text, &field_edits(&text, key, value), cuts);
        }
        for (key, value) in SECRET_NUMBERS {
            text = apply(&text, &number_edits(&text, key, value), cuts);
        }
        for key in SECRET_OBJECTS {
            text = apply(&text, &object_edits(&text, key), cuts);
        }
        let protected = self.placeholders();
        for (needle, placeholder) in &self.literals {
            let edits = literal_edits(&text, needle, placeholder, &protected);
            text = apply(&text, &edits, cuts);
        }
        let edits: Vec<Edit> = prefixed(&text, RECORDING_FOLDER, |rest| Some(alphanumerics(rest)))
            .into_iter()
            .map(|(start, end)| Edit {
                start,
                end,
                with: RECORDING_FOLDER_PLACEHOLDER.to_owned(),
            })
            .collect();
        text = apply(&text, &edits, cuts);
        let edits: Vec<Edit> = time_zones(&text)
            .into_iter()
            .map(|(start, end)| Edit {
                start,
                end,
                with: TIME_ZONE.to_owned(),
            })
            .collect();
        text = apply(&text, &edits, cuts);
        let edits = self.uuid_edits(&text);
        text = apply(&text, &edits, cuts);
        let edits = self.id_edits(&text);
        text = apply(&text, &edits, cuts);
        let edits = self.workflow_edits(&text);
        text = apply(&text, &edits, cuts);
        let edits = self.hex_edits(&text);
        text = apply(&text, &edits, cuts);
        apply(&text, &email_edits(&text), cuts)
    }

    /// Hex tokens of [`HEX_MIN`] or more characters with at least one
    /// letter, bounded by non-alphanumerics, become digits of the same
    /// length (which this rule leaves alone).
    fn hex_edits(&mut self, text: &str) -> Vec<Edit> {
        let mut edits = Vec::new();
        for (start, end) in hex_tokens(text) {
            let found = text[start..end].to_ascii_lowercase();
            let width = end - start;
            let last = &mut self.last_hex;
            let with = self
                .hex
                .entry(found)
                .or_insert_with(|| {
                    *last += 1;
                    format!("{last:0>width$}")
                })
                .clone();
            edits.push(Edit { start, end, with });
        }
        edits
    }

    /// Workflow run ids, numbered in the first of their two parts.
    fn workflow_edits(&mut self, text: &str) -> Vec<Edit> {
        let mut edits = Vec::new();
        for (start, end) in workflow_runs(text) {
            if is_placeholder_workflow(text, start, end) {
                continue;
            }
            let last = &mut self.last_workflow;
            let with = self
                .workflows
                .entry(text[start..end].to_owned())
                .or_insert_with(|| {
                    *last += 1;
                    format!("wf_{last:08}-000")
                })
                .clone();
            edits.push(Edit { start, end, with });
        }
        edits
    }

    fn uuid_edits(&mut self, text: &str) -> Vec<Edit> {
        let bytes = text.as_bytes();
        let mut edits = Vec::new();
        let mut i = 0;
        while i + 36 <= bytes.len() {
            if is_uuid(&bytes[i..i + 36])
                && boundary_before(bytes, i, u8::is_ascii_hexdigit)
                && !bytes.get(i + 36).is_some_and(u8::is_ascii_hexdigit)
            {
                let found = text[i..i + 36].to_ascii_lowercase();
                if !found.starts_with(UUID_PLACEHOLDER) {
                    let last = &mut self.last_uuid;
                    let with = self
                        .uuids
                        .entry(found)
                        .or_insert_with(|| {
                            *last += 1;
                            format!("{UUID_PLACEHOLDER}{last:012}")
                        })
                        .clone();
                    edits.push(Edit {
                        start: i,
                        end: i + 36,
                        with,
                    });
                }
                i += 36;
            } else {
                i += 1;
            }
        }
        edits
    }

    fn id_edits(&mut self, text: &str) -> Vec<Edit> {
        let mut edits = Vec::new();
        for (start, rest, end) in id_tokens(text) {
            if is_placeholder_id(text, rest, end) {
                continue;
            }
            let found = text[start..end].to_owned();
            let prefix = &text[start..rest];
            let last = &mut self.last_id;
            let with = self
                .ids
                .entry(found)
                .or_insert_with(|| {
                    *last += 1;
                    format!("{prefix}{last:024}")
                })
                .clone();
            edits.push(Edit { start, end, with });
        }
        edits
    }
}

/// Anthropic ids in `text`: (where the id starts, where the part after
/// its prefix starts, where it ends).
fn id_tokens(text: &str) -> Vec<(usize, usize, usize)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = boundary_before(bytes, i, |b| is_word(*b));
        let prefix = ID_PREFIXES
            .iter()
            .find(|prefix| at_boundary && bytes[i..].starts_with(prefix.as_bytes()));
        if let Some(prefix) = prefix {
            let start = i + prefix.len();
            let len = bytes[start..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric())
                .count();
            let end = start + len;
            if len >= 20 && !bytes.get(end).is_some_and(|b| *b == b'_') {
                found.push((i, start, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// Whether the part of an id after its prefix is all digits: a
/// placeholder.
fn is_placeholder_id(text: &str, rest: usize, end: usize) -> bool {
    text[rest..end].bytes().all(|b| b.is_ascii_digit())
}

/// Workflow run ids (`wf_1a2b3c4d-5e6`: eight hex digits, a dash, three)
/// in `text`, as byte ranges. One may follow a `-`, as in the name of the
/// script `claude` keeps for the run.
fn workflow_runs(text: &str) -> Vec<(usize, usize)> {
    prefixed(text, "wf_", |rest| {
        let shaped = rest.len() >= 12
            && rest[..12].iter().enumerate().all(|(i, b)| match i {
                8 => *b == b'-',
                _ => b.is_ascii_hexdigit(),
            });
        (shaped && !rest.get(12).is_some_and(|b| is_word(*b))).then_some(12)
    })
}

/// Whether the workflow run id at `start..end` is one [`Scrubber`] wrote.
fn is_placeholder_workflow(text: &str, start: usize, end: usize) -> bool {
    let id = &text[start..end];
    id.ends_with("-000") && id[3..11].bytes().all(|b| b.is_ascii_digit())
}

/// One streamed content block in a recording: its delta lines, in order.
#[derive(Debug, Clone)]
pub struct StreamedBlock {
    /// `content_block.type` from its `content_block_start` (`text`,
    /// `thinking`, `tool_use`), if the file has it.
    pub kind: Option<String>,
    /// A `tool_use` block's id.
    pub tool_use_id: Option<String>,
    /// Indices of its delta lines in the file.
    pub lines: Vec<usize>,
    /// Each delta's text (`partial_json`, `text` or `thinking`), decoded.
    pub chunks: Vec<String>,
}

impl StreamedBlock {
    /// The block's whole text.
    pub fn joined(&self) -> String {
        self.chunks.concat()
    }
}

/// The delta types whose deltas join into one text per block, with the
/// field holding the text: (delta type, field).
pub const JOINED_DELTAS: [(&str, &str); 3] = [
    ("input_json_delta", "partial_json"),
    ("text_delta", "text"),
    ("thinking_delta", "thinking"),
];

/// The text field of a delta type whose deltas join into one text.
fn delta_field(delta_type: &str) -> Option<&'static str> {
    JOINED_DELTAS
        .iter()
        .find(|(kind, _)| *kind == delta_type)
        .map(|(_, field)| *field)
}

/// The streamed blocks of a recording file, given as its record lines. A
/// block is told apart by its session, parent tool use, API message and
/// index, from its `content_block_start` to its `content_block_stop`.
pub fn streamed_blocks(lines: &[&str]) -> Vec<StreamedBlock> {
    let mut blocks: Vec<StreamedBlock> = Vec::new();
    let mut open: HashMap<String, usize> = HashMap::new();
    for (i, line) in lines.iter().enumerate() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let line = &record["line"];
        if record["dir"] != "out" || line["type"] != "stream_event" {
            continue;
        }
        let event = &line["event"];
        let key = format!(
            "{}|{}|{}|{}",
            line["session_id"], line["parent_tool_use_id"], line["api_message_id"], event["index"]
        );
        match event["type"].as_str() {
            Some("content_block_start") => {
                let block = &event["content_block"];
                blocks.push(StreamedBlock {
                    kind: block["type"].as_str().map(str::to_owned),
                    tool_use_id: block["id"].as_str().map(str::to_owned),
                    lines: Vec::new(),
                    chunks: Vec::new(),
                });
                open.insert(key, blocks.len() - 1);
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                let Some(text) = delta["type"]
                    .as_str()
                    .and_then(delta_field)
                    .and_then(|field| delta[field].as_str())
                else {
                    continue;
                };
                let b = *open.entry(key).or_insert_with(|| {
                    blocks.push(StreamedBlock {
                        kind: None,
                        tool_use_id: None,
                        lines: Vec::new(),
                        chunks: Vec::new(),
                    });
                    blocks.len() - 1
                });
                blocks[b].lines.push(i);
                blocks[b].chunks.push(text.to_owned());
            }
            Some("content_block_stop") => {
                open.remove(&key);
            }
            _ => {}
        }
    }
    blocks.retain(|b| !b.lines.is_empty());
    blocks
}

/// Where a delta line's text value is in its raw JSON text (without the
/// quotes).
fn delta_value(line: &str) -> Option<(usize, usize)> {
    let delta = line.find("\"delta\":{")?;
    let rest = &line[delta..];
    let start = ["\"partial_json\":\"", "\"text\":\"", "\"thinking\":\""]
        .iter()
        .filter_map(|opening| rest.find(opening).map(|at| at + opening.len()))
        .min()?
        + delta;
    let end = string_end(line.as_bytes(), start);
    Some((start, end))
}

/// The index of the closing quote of a JSON string whose contents start
/// at `start`.
fn string_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && !(bytes[end] == b'"' && !is_escape_letter(bytes, end)) {
        end += 1;
    }
    end
}

/// Replace the value of every `"key":"…"` string field with `value`.
fn field_edits(text: &str, key: &str, value: &str) -> Vec<Edit> {
    let opening = format!("\"{key}\":\"");
    text.match_indices(&opening)
        .map(|(at, _)| {
            let start = at + opening.len();
            Edit {
                start,
                end: string_end(text.as_bytes(), start),
                with: value.to_owned(),
            }
        })
        .filter(|edit| text[edit.start..edit.end] != *value)
        .collect()
}

/// Replace the value of every `"key":<number>` field with `value`.
fn number_edits(text: &str, key: &str, value: &str) -> Vec<Edit> {
    let opening = format!("\"{key}\":");
    let bytes = text.as_bytes();
    text.match_indices(&opening)
        .filter_map(|(at, _)| {
            let start = at + opening.len();
            let len = bytes[start..]
                .iter()
                .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'e' | b'E' | b'+'))
                .count();
            let end = start + len;
            (len > 0 && text[start..end] != *value).then(|| Edit {
                start,
                end,
                with: value.to_owned(),
            })
        })
        .collect()
}

/// Replace the value of every `"key":{…}` object field with `null`.
fn object_edits(text: &str, key: &str) -> Vec<Edit> {
    let opening = format!("\"{key}\":");
    let bytes = text.as_bytes();
    let mut edits: Vec<Edit> = Vec::new();
    for (at, _) in text.match_indices(&opening) {
        let start = at + opening.len();
        if bytes.get(start) != Some(&b'{') || edits.last().is_some_and(|e| start < e.end) {
            continue;
        }
        if let Some(end) = object_end(bytes, start) {
            edits.push(Edit {
                start,
                end,
                with: "null".to_owned(),
            });
        }
    }
    edits
}

/// Where the JSON object starting at `start` (its `{`) ends, just past its
/// `}`, skipping strings; `None` if it never closes.
fn object_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => i = string_end(bytes, i + 1),
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// IANA time zone names (`Europe/Warsaw`, `America/Argentina/Buenos_Aires`,
/// `America/Port-au-Prince`), as byte ranges: an area of
/// [`TIME_ZONE_AREAS`] at a word boundary, then `/` and a capital letter.
fn time_zones(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    for area in TIME_ZONE_AREAS {
        let needle = format!("{area}/");
        for (at, _) in text.match_indices(&needle) {
            let rest = at + needle.len();
            if !boundary_before(bytes, at, |b| is_word(*b))
                || !bytes.get(rest).is_some_and(u8::is_ascii_uppercase)
            {
                continue;
            }
            let len = bytes[rest..]
                .iter()
                .take_while(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'-' | b'/'))
                .count();
            let name = text[rest..rest + len].trim_end_matches(['/', '-']);
            found.push((at, rest + name.len()));
        }
    }
    found.sort_unstable();
    found
}

/// Runs of ASCII letters and digits, as byte ranges; a JSON escape letter
/// before a run (`\b` in `\bdeadbeef`) is left out of it.
fn alphanumeric_runs(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let start = if is_escape_letter(bytes, start) {
            start + 1
        } else {
            start
        };
        found.push((start, i));
    }
    found
}

/// Byte ranges of the hex tokens [`Scrubber`] replaces.
fn hex_tokens(text: &str) -> Vec<(usize, usize)> {
    alphanumeric_runs(text)
        .into_iter()
        .filter(|(start, end)| {
            let token = &text.as_bytes()[*start..*end];
            token.len() >= HEX_MIN
                && token.iter().all(u8::is_ascii_hexdigit)
                && token.iter().any(u8::is_ascii_alphabetic)
                && token.iter().any(u8::is_ascii_digit)
        })
        .collect()
}

/// `text` as it appears inside a JSON string, without the quotes.
fn escape(text: &str) -> String {
    let quoted = serde_json::Value::String(text.to_owned()).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

/// Like [`escape`] output, with every non-ASCII character as `\uXXXX`.
fn escape_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

/// Where `needle` occurs in `text`, ignoring ASCII case, as a whole word,
/// and not inside any of the `protected` texts (placeholders): an end of
/// the needle that is a word character must not touch another, except
/// that digits may follow it (`max` is found in `C:\Users\Max\` and in
/// `max2`, but not in `max_tokens`, `max3d` or `maximum`).
fn literal_matches(text: &str, needle: &str, protected: &[&str]) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let lower_text = text.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let first_is_word = is_word_or_wide(needle.as_bytes()[0]);
    let last_is_word = is_word_or_wide(needle.as_bytes()[needle.len() - 1]);
    let mut found = Vec::new();
    let mut after_last = 0;
    // ASCII lowercasing keeps byte offsets, so matches in the lowered copy
    // are matches in the original.
    for (at, _) in lower_text.match_indices(&lower_needle) {
        let end = at + needle.len();
        let starts = !first_is_word || boundary_before(bytes, at, |b| is_word_or_wide(*b));
        let digits = bytes[end..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let ends = !last_is_word || !bytes.get(end + digits).is_some_and(|b| is_word_or_wide(*b));
        if at >= after_last && starts && ends {
            found.push(at);
            after_last = end;
        }
    }
    if !found.is_empty() {
        let inside: Vec<(usize, usize)> = protected
            .iter()
            .flat_map(|p| text.match_indices(p).map(|(at, _)| (at, at + p.len())))
            .collect();
        found.retain(|at| {
            let end = at + needle.len();
            !inside
                .iter()
                .any(|(start, stop)| *at < *stop && end > *start)
        });
    }
    found
}

fn literal_edits(text: &str, needle: &str, placeholder: &str, protected: &[&str]) -> Vec<Edit> {
    literal_matches(text, needle, protected)
        .into_iter()
        .map(|at| Edit {
            start: at,
            end: at + needle.len(),
            with: placeholder.to_owned(),
        })
        .collect()
}

fn is_uuid(bytes: &[u8]) -> bool {
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// Whether the byte at `i` is the letter of a JSON escape (`\n`, `\b`, …):
/// preceded by an odd run of backslashes.
fn is_escape_letter(bytes: &[u8], i: usize) -> bool {
    let run = bytes[..i].iter().rev().take_while(|b| **b == b'\\').count();
    run % 2 == 1
}

/// Whether a token may start at `i`: the byte before it is not `inside`
/// (a byte that would continue the token), or is the letter of a JSON
/// escape, which ends at that letter.
fn boundary_before(bytes: &[u8], i: usize, inside: impl Fn(&u8) -> bool) -> bool {
    i == 0 || !inside(&bytes[i - 1]) || is_escape_letter(bytes, i - 1)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// A word byte, or part of a non-ASCII character (a letter, as far as
/// names go).
fn is_word_or_wide(b: u8) -> bool {
    is_word(b) || !b.is_ascii()
}

fn is_local_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_domain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

/// Every email address but the public ones, as byte ranges.
fn emails(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut after_last = 0;
    for (at, _) in text.match_indices('@') {
        if at < after_last {
            continue;
        }
        let mut start = at;
        while start > after_last && is_local_part(bytes[start - 1]) {
            start -= 1;
        }
        // `\nname@host` in JSON text: the `n` belongs to the escape.
        while start < at && is_escape_letter(bytes, start) {
            start += 1;
        }
        while start < at && matches!(bytes[start], b'.' | b'-') {
            start += 1;
        }
        let mut end = at + 1;
        while end < bytes.len() && is_domain(bytes[end]) {
            end += 1;
        }
        while end > at + 1 && matches!(bytes[end - 1], b'.' | b'-') {
            end -= 1;
        }
        let domain = &text[at + 1..end];
        let tld_ok = domain.rsplit_once('.').is_some_and(|(host, tld)| {
            !host.is_empty() && tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
        });
        let public = PUBLIC_EMAILS
            .iter()
            .any(|p| text[start..end].eq_ignore_ascii_case(p));
        if start == at || !tld_ok || public {
            continue;
        }
        found.push((start, end));
        after_last = end;
    }
    found
}

/// Replace every email address but the public ones with [`EMAIL`].
fn email_edits(text: &str) -> Vec<Edit> {
    emails(text)
        .into_iter()
        .map(|(start, end)| Edit {
            start,
            end,
            with: EMAIL.to_owned(),
        })
        .collect()
}

/// `needle` found in `text` ignoring ASCII case, then `rest` bytes after
/// it accepted by `take`: each match as (start, end).
fn prefixed(
    text: &str,
    needle: &str,
    mut take: impl FnMut(&[u8]) -> Option<usize>,
) -> Vec<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    lower
        .match_indices(&needle.to_ascii_lowercase())
        .filter(|(at, _)| boundary_before(bytes, *at, |b| b.is_ascii_alphanumeric()))
        .filter_map(|(at, _)| {
            let rest = &bytes[at + needle.len()..];
            take(rest).map(|len| (at, at + needle.len() + len))
        })
        .collect()
}

/// IPv4 addresses that are not loopback or unspecified.
fn ipv4_addresses(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit()
            || (i > 0 && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.'))
        {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        let mut candidate = &text[start..i];
        candidate = candidate.trim_end_matches('.');
        let octets: Vec<&str> = candidate.split('.').collect();
        let is_address = octets.len() == 4
            && octets
                .iter()
                .all(|o| !o.is_empty() && o.len() <= 3 && o.parse::<u16>().is_ok_and(|n| n <= 255));
        let followed_by_word = bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric());
        if is_address && !followed_by_word && octets[0] != "127" && candidate != "0.0.0.0" {
            found.push(candidate);
        }
    }
    found
}

/// What a scrubbed recording must never contain, whoever recorded it: an
/// email address other than a public one, a UUID or an Anthropic id that
/// is not a placeholder, nor a workflow run id, a hex token, a named user folder
/// (`C:\Users\<name>`, `/home/<name>`; a placeholder such as `<home>` or
/// `<user>` is fine), a Windows default host name (`DESKTOP-XXXXXXX`), a
/// Windows SID, an API key, a JWT, an IPv4 address other than loopback,
/// an IANA time zone name, or the name of a recording's temporary folder. Feed it each line and
/// each streamed block's joined text ([`streamed_blocks`]). Returns a
/// description of each find.
pub fn leaks(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (start, end) in emails(text) {
        found.push(format!("an email address: {}", &text[start..end]));
    }
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(35) {
        // A UUID is ASCII, so once the bytes match, the slice is on
        // character boundaries.
        if is_uuid(&bytes[i..i + 36]) {
            let candidate = &text[i..i + 36];
            if !candidate.starts_with(UUID_PLACEHOLDER) {
                found.push(format!("a UUID: {candidate}"));
            }
        }
    }
    let lower = text.to_ascii_lowercase();
    for folder in ["\\users", "/users", "/home"] {
        for (at, _) in lower.match_indices(folder) {
            let rest = &text[at + folder.len()..];
            let separators = rest.len() - rest.trim_start_matches(['\\', '/']).len();
            let name: String = rest[separators..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            if separators > 0 && !name.is_empty() {
                found.push(format!("a user folder: {name}"));
            }
        }
    }
    for (start, end) in hex_tokens(text) {
        found.push(format!("a hex token: {}", &text[start..end]));
    }
    for (start, rest, end) in id_tokens(text) {
        if !is_placeholder_id(text, rest, end) {
            found.push(format!("an id: {}", &text[start..end]));
        }
    }
    for (start, end) in workflow_runs(text) {
        if !is_placeholder_workflow(text, start, end) {
            found.push(format!("a workflow run id: {}", &text[start..end]));
        }
    }
    for (kind, needle, take) in SHAPES {
        for (start, end) in prefixed(text, needle, take) {
            found.push(format!("{kind}: {}", &text[start..end]));
        }
    }
    for address in ipv4_addresses(text) {
        found.push(format!("an IPv4 address: {address}"));
    }
    for (start, end) in time_zones(text) {
        found.push(format!("a time zone: {}", &text[start..end]));
    }
    found.sort();
    found.dedup();
    found
}

/// How many bytes after a shape's prefix belong to it; `None` if what
/// follows is not that shape.
type ShapeRest = fn(&[u8]) -> Option<usize>;

/// Identifying shapes [`leaks`] looks for: (what it is, its prefix,
/// matched ignoring ASCII case after a non-alphanumeric, the rest).
const SHAPES: [(&str, &str, ShapeRest); 6] = [
    ("a host name", "DESKTOP-", host_suffix),
    ("a host name", "LAPTOP-", host_suffix),
    ("a Windows SID", "S-1-5-21-", |rest| {
        Some(
            rest.iter()
                .take_while(|b| b.is_ascii_digit() || **b == b'-')
                .count(),
        )
    }),
    ("an API key", "sk-ant-", |_| Some(0)),
    ("a JWT", "eyJ", jwt_suffix),
    ("a recording folder", RECORDING_FOLDER, |rest| {
        let len = alphanumerics(rest);
        (len > 0).then_some(len)
    }),
];

/// How many ASCII letters and digits `rest` starts with.
fn alphanumerics(rest: &[u8]) -> usize {
    rest.iter()
        .take_while(|b| b.is_ascii_alphanumeric())
        .count()
}

/// The rest of a Windows default host name: exactly seven ASCII letters
/// and digits.
fn host_suffix(rest: &[u8]) -> Option<usize> {
    let len = alphanumerics(rest);
    (len == 7).then_some(len)
}

/// The rest of a JWT after `eyJ`: a base64url header, a dot, a payload.
fn jwt_suffix(rest: &[u8]) -> Option<usize> {
    let is_b64 = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    let header = rest.iter().take_while(|b| is_b64(b)).count();
    if header < 10 || rest.get(header) != Some(&b'.') {
        return None;
    }
    let payload = rest[header + 1..].iter().take_while(|b| is_b64(b)).count();
    (payload >= 10).then_some(header + 1 + payload)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn scrubber() -> Scrubber {
        let mut s = Scrubber::new();
        s.literal(r"C:\Users\Ada\AppData\Local\Temp\rec-abc123", "<project>");
        s.literal(r"C:\Users\Ada", "<home>");
        s.literal("Ada", "<user>");
        s.literal("Ada Łukasz", "<real-name>");
        s
    }

    #[test]
    fn paths_are_replaced_in_every_json_form() {
        let mut s = scrubber();
        let line = r#"{"cwd":"C:\\Users\\Ada\\AppData\\Local\\Temp\\rec-abc123","home":"c:/users/ada/x","nested":"{\"p\":\"C:\\\\Users\\\\Ada\\\\y\"}","bash":"/c/Users/Ada/z"}"#;
        assert_eq!(
            s.line(line),
            r#"{"cwd":"<project>","home":"<home>/x","nested":"{\"p\":\"<home>\\\\y\"}","bash":"/c/Users/<user>/z"}"#
        );
    }

    #[test]
    fn a_real_name_is_replaced_raw_or_escaped() {
        let mut s = scrubber();
        assert_eq!(
            s.line(r#"{"a":"Ada Łukasz","b":"Ada \u0141ukasz"}"#),
            r#"{"a":"<real-name>","b":"<real-name>"}"#
        );
    }

    #[test]
    fn uuids_get_stable_placeholders_in_order_of_appearance() {
        let mut s = Scrubber::new();
        let a = "1b4e28ba-2fa1-11d2-883f-0016d3cca427";
        let b = "6F9619FF-8B86-D011-B42D-00C04FC964FF";
        let out = s.line(&format!(
            r#"{{"x":"{b}","y":"{a}","z":"{}"}}"#,
            b.to_lowercase()
        ));
        assert_eq!(
            out,
            r#"{"x":"00000000-0000-0000-0000-000000000001","y":"00000000-0000-0000-0000-000000000002","z":"00000000-0000-0000-0000-000000000001"}"#
        );
        assert_eq!(
            s.line(&format!(r#"{{"again":"{a}"}}"#)),
            r#"{"again":"00000000-0000-0000-0000-000000000002"}"#
        );
    }

    #[test]
    fn anthropic_ids_keep_their_prefix() {
        let mut s = Scrubber::new();
        let out = s.line(
            r#"{"id":"toolu_01ABCdefGHIjklMNOpqrSTU","m":"msg_01XyzXyzXyzXyzXyzXyzXy","r":"req_011CabcabcabcabcabcabcA","t":"toolu_01ABCdefGHIjklMNOpqrSTU","ours":"req_1","word":"my_msg_01XyzXyzXyzXyzXyzXyzXy"}"#,
        );
        assert_eq!(
            out,
            r#"{"id":"toolu_000000000000000000000001","m":"msg_000000000000000000000002","r":"req_000000000000000000000003","t":"toolu_000000000000000000000001","ours":"req_1","word":"my_msg_01XyzXyzXyzXyzXyzXyzXy"}"#
        );
    }

    #[test]
    fn ids_after_an_escape_letter_are_found() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"t":"a\ntoolu_01ABCdefGHIjklMNOpqrSTU","u":"\b1b4e28ba-2fa1-11d2-883f-0016d3cca427"}"#),
            r#"{"t":"a\ntoolu_000000000000000000000001","u":"\b00000000-0000-0000-0000-000000000001"}"#
        );
    }

    #[test]
    fn emails_are_replaced_but_not_package_names() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"e":"someone.else+x@mail.example.org","n":"line\nada@corp.io.","pkg":"@anthropic-ai/sdk","v":"x@1.2"}"#),
            r#"{"e":"user@example.com","n":"line\nuser@example.com.","pkg":"@anthropic-ai/sdk","v":"x@1.2"}"#
        );
    }

    #[test]
    fn scrubbing_twice_changes_nothing() {
        let line = r#"{"session_id":"1b4e28ba-2fa1-11d2-883f-0016d3cca427","uuid":"6f9619ff-8b86-d011-b42d-00c04fc964ff","id":"toolu_01ABCdefGHIjklMNOpqrSTU","cwd":"C:\\Users\\Ada\\AppData\\Local\\Temp\\rec-abc123","email":"ada@corp.io"}"#;
        let once = scrubber().line(line);
        assert_eq!(Scrubber::new().line(&once), once);
        assert!(leaks(&once).is_empty(), "{:?}", leaks(&once));
        // Two UUIDs (each also ending in a hex token), the id, the email
        // and the user folder.
        assert_eq!(leaks(line).len(), 7, "{:?}", leaks(line));
        assert!(leaks(r#"{"p":"/c/Users/<user>/x","q":"/home/<user>"}"#).is_empty());
        assert_eq!(leaks(r#"{"p":"/home/ada/x"}"#), ["a user folder: ada"]);
        assert_eq!(
            leaks(r#"{"p":"C:\\Users\\Ada\\x"}"#),
            ["a user folder: Ada"]
        );
    }

    #[test]
    fn a_folder_name_cut_short_is_replaced() {
        let mut s = Scrubber::new();
        s.literal(
            r"C:\Users\Ada\Temp\oneiric-claude-recording-CxYz12",
            "<project>",
        );
        s.literal(r"C:\Users\Ada", "<home>");
        let scrubbed = s.line(
            r#"{"whole":"C:\\Users\\Ada\\Temp\\oneiric-claude-recording-CxYz12\\a.txt","promptPreview":"in C:\\Users\\Ada\\Temp\\oneiric-claude-recording-C…"}"#,
        );
        assert_eq!(
            scrubbed,
            r#"{"whole":"<project>\\a.txt","promptPreview":"in <home>\\Temp\\sample-project…"}"#
        );
        assert!(leaks(&scrubbed).is_empty());
    }

    #[test]
    fn workflow_run_ids_are_numbered_wherever_they_stand() {
        let mut s = Scrubber::new();
        let line = r#"{"runId":"wf_dc1a49d6-32a","scriptPath":"scripts\\two-words-wf_dc1a49d6-32a.js","other":"wf_00c0ffee-000"}"#;
        assert_eq!(leaks(line).len(), 2, "{:?}", leaks(line));
        let scrubbed = s.line(line);
        assert_eq!(
            scrubbed,
            r#"{"runId":"wf_00000001-000","scriptPath":"scripts\\two-words-wf_00000001-000.js","other":"wf_00000002-000"}"#
        );
        assert!(leaks(&scrubbed).is_empty());
        // Again, by a scrubber that starts from the scrubbed text.
        let mut again = Scrubber::new();
        again.seed(&scrubbed);
        assert_eq!(again.line(&scrubbed), scrubbed);
        assert_eq!(again.line("wf_dc1a49d6-32b"), "wf_00000003-000");
        // Not that shape.
        for text in ["wf_run", "wf_dc1a49d6-32abc", "xwf_dc1a49d6-32a"] {
            assert_eq!(s.line(text), text);
        }
    }

    #[test]
    fn the_usage_threshold_passed_is_flattened() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"status":"allowed_warning","surpassedThreshold":0.75}"#),
            r#"{"status":"allowed_warning","surpassedThreshold":0}"#
        );
    }

    #[test]
    fn long_hex_tokens_become_digits_of_the_same_length() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"others":{"264d05e766ec":{}},"pipe":"cc-msg-e4736175dd58ac0e6733a63ff1380424","again":"264D05E766EC","short":"abc123","word":"deadbeefcafe","n":"123456789012"}"#),
            r#"{"others":{"000000000001":{}},"pipe":"cc-msg-00000000000000000000000000000002","again":"000000000001","short":"abc123","word":"deadbeefcafe","n":"123456789012"}"#
        );
        assert!(leaks(&s.line(r#"{"k":"264d05e766ec"}"#)).is_empty());
        // After an escaped backslash, a token starts; after an escape
        // letter that is itself hex (`\b`), it starts one later.
        assert_eq!(
            s.line(r#"{"p":"Temp\\b756806cc543ad04\\x","q":"\bdeadbeef12345"}"#),
            r#"{"p":"Temp\\0000000000000003\\x","q":"\b0000000000004"}"#
        );
        assert_eq!(
            leaks(r#"{"k":"264d05e766ec"}"#),
            ["a hex token: 264d05e766ec"]
        );
    }

    #[test]
    fn leaks_reads_text_with_multibyte_characters() {
        let text = r#"{"dash":"a — b — c — d — e — f — g — h — i — j — k — l — m"}"#;
        assert!(leaks(text).is_empty());
    }

    #[test]
    fn secret_fields_get_a_fixed_value() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"credential_expires_at":"2026-12-25T05:41:06.295Z","x":"credential_expires_at"}"#),
            r#"{"credential_expires_at":"2000-01-01T00:00:00.000Z","x":"credential_expires_at"}"#
        );
    }

    #[test]
    fn short_secrets_are_ignored() {
        let mut s = Scrubber::new();
        s.literal("ab", "<x>");
        assert_eq!(s.line(r#"{"tab":"ab"}"#), r#"{"tab":"ab"}"#);
    }

    #[test]
    fn a_username_matches_only_at_word_boundaries() {
        let mut s = Scrubber::new();
        s.literal("max", "<user>");
        assert_eq!(
            s.line(r#"{"max_tokens":1,"p":"C:\\Users\\Max\\x","t":"hi max.","u":"maximum"}"#),
            r#"{"max_tokens":1,"p":"C:\\Users\\<user>\\x","t":"hi <user>.","u":"maximum"}"#
        );
    }

    #[test]
    fn a_username_followed_by_digits_is_found_but_not_one_followed_by_an_underscore() {
        let mut s = Scrubber::new();
        s.literal("max", "<user>");
        assert_eq!(
            s.line(
                r#"{"p":"C:\\Users\\Max2\\x","a":"max123","b":"max_tokens","c":"max3d","d":"2max"}"#
            ),
            r#"{"p":"C:\\Users\\<user>2\\x","a":"<user>123","b":"max_tokens","c":"max3d","d":"2max"}"#
        );
    }

    #[test]
    fn placeholders_are_never_scrubbed_again() {
        // Made-up identity whose names are words the placeholders use.
        let mut s = Scrubber::new();
        s.literal(r"C:\Users\user", "<home>");
        s.literal("user", "<user>");
        s.literal("home", "<host>");
        s.literal("example", "<real-name>");
        let line = r#"{"p":"C:\\Users\\user\\x","h":"home","e":"a@b.co"}"#;
        let once = s.line(line);
        assert_eq!(
            once,
            r#"{"p":"<home>\\x","h":"<host>","e":"user@example.com"}"#
        );
        assert_eq!(s.line(&once), once);
        assert!(
            s.leaks_in(&[&once]).is_empty(),
            "{:?}",
            s.leaks_in(&[&once])
        );
    }

    #[test]
    fn leaks_in_finds_what_the_literals_name_on_lines_and_in_joined_blocks() {
        let mut s = scrubber();
        // A name split across two deltas: in neither line alone.
        let lines = [
            r#"{"dir":"out","line":{"cwd":"C:\\Users\\Ada\\x"}}"#.to_owned(),
            r#"{"dir":"out","line":{"t":"by ada"}}"#.to_owned(),
            delta(0, "text_delta", "text", "hello A"),
            delta(0, "text_delta", "text", "da"),
        ];
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        assert_eq!(
            s.leaks_in(&refs),
            [
                "line 1: <home>",
                "line 1: <user>",
                "line 1: a user folder: Ada",
                "line 2: <user>",
                "the block streamed at line 3: <user>",
            ]
        );
        let scrubbed = s.file(&refs).unwrap();
        let scrubbed: Vec<&str> = scrubbed.iter().map(String::as_str).collect();
        assert!(
            s.leaks_in(&scrubbed).is_empty(),
            "{:?}",
            s.leaks_in(&scrubbed)
        );
    }

    #[test]
    fn public_addresses_are_kept() {
        let mut s = Scrubber::new();
        let line = r#"{"t":"Co-Authored-By: Claude <noreply@anthropic.com>"}"#;
        assert_eq!(s.line(line), line);
        assert!(leaks(line).is_empty(), "{:?}", leaks(line));
    }

    #[test]
    fn usage_numbers_are_flattened() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"resetsAt":1797633600,"x":{"utilization":0.35,"resets_at":1798034400,"at_limit":false}}"#),
            r#"{"resetsAt":946684800,"x":{"utilization":0,"resets_at":946684800,"at_limit":false}}"#
        );
    }

    #[test]
    fn plan_usage_in_a_get_usage_response_is_fixed() {
        let mut s = Scrubber::new();
        let line = r#"{"session":{"total_cost_usd":0.12,"total_duration_ms":5300},"subscription_type":"pro","rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":42,"utilization_precise":41.7,"resets_at":"2026-12-19T02:00:00.123456+00:00"},"seven_day":{"utilization":null,"utilization_precise":null,"resets_at":null},"model_scoped":[{"display_name":"Fable","utilization":3,"resets_at":"2026-12-24T09:00:00Z"}],"extra_usage":{"is_enabled":true,"monthly_limit":5000,"used_credits":1234.5,"utilization":24.7,"currency":"USD"}},"behaviors":null}"#;
        let once = s.line(line);
        assert_eq!(
            once,
            r#"{"session":{"total_cost_usd":0.12,"total_duration_ms":5300},"subscription_type":"pro","rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":0,"utilization_precise":0,"resets_at":"2000-01-01T00:00:00.000Z"},"seven_day":{"utilization":null,"utilization_precise":null,"resets_at":null},"model_scoped":[{"display_name":"Fable","utilization":0,"resets_at":"2000-01-01T00:00:00.000Z"}],"extra_usage":{"is_enabled":true,"monthly_limit":0,"used_credits":0,"utilization":0,"currency":"USD"}},"behaviors":null}"#
        );
        assert_eq!(Scrubber::new().line(&once), once);
    }

    #[test]
    fn local_usage_behaviors_are_dropped_whole() {
        // Named skills, plugins and MCP servers from the user's own
        // transcripts; `skip_behaviors` should keep them out, this makes
        // sure.
        let mut s = Scrubber::new();
        let line = r#"{"rate_limits":null,"behaviors":{"day":{"request_count":3,"behaviors":[{"key":"cron","pct":10,"count":1}],"sources":[{"name":"my-secret-mcp","pct":5}]},"note":"a } in \"text\""},"after":1,"text":"behaviors: not a field"}"#;
        let once = s.line(line);
        assert_eq!(
            once,
            r#"{"rate_limits":null,"behaviors":null,"after":1,"text":"behaviors: not a field"}"#
        );
        assert_eq!(Scrubber::new().line(&once), once);
    }

    #[test]
    fn an_api_retry_waiting_for_a_usage_limit_has_a_fixed_reset() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"type":"system","subtype":"api_retry","attempt":1,"retry_delay_ms":1800000,"error_status":429,"error":"rate_limit","usage_limit":{"rate_limit_type":"five_hour","resets_at":1797652800}}"#),
            r#"{"type":"system","subtype":"api_retry","attempt":1,"retry_delay_ms":1800000,"error_status":429,"error":"rate_limit","usage_limit":{"rate_limit_type":"five_hour","resets_at":946684800}}"#
        );
        assert_eq!(
            s.line(r#"{"overageStatus":"rejected","overageResetsAt":1798761600}"#),
            r#"{"overageStatus":"rejected","overageResetsAt":946684800}"#
        );
    }

    #[test]
    fn time_zone_names_are_replaced_and_are_leaks() {
        // A usage-limit message can say when the limit resets in the
        // user's own time zone.
        let mut s = Scrubber::new();
        let line = r#"{"text":"You've hit your limit · resets 3am (Europe/Warsaw)","b":"\nAmerica/Argentina/Buenos_Aires, America/Port-au-Prince.","c":"Europe/x europe/Paris Etc/UTC src/Asia/"}"#;
        assert_eq!(leaks(line).len(), 3, "{:?}", leaks(line));
        let once = s.line(line);
        assert_eq!(
            once,
            r#"{"text":"You've hit your limit · resets 3am (<timezone>)","b":"\n<timezone>, <timezone>.","c":"Europe/x europe/Paris Etc/UTC src/Asia/"}"#
        );
        assert!(leaks(&once).is_empty(), "{:?}", leaks(&once));
        assert_eq!(Scrubber::new().line(&once), once);
    }

    #[test]
    fn identifying_shapes_are_leaks_whoever_recorded() {
        for (text, kind) in [
            (r#"{"h":"DESKTOP-AB12CD3"}"#, "a host name"),
            (r#"{"h":"laptop-ZZ99ZZ9 x"}"#, "a host name"),
            (
                r#"{"s":"S-1-5-21-1004336348-1177238915-682003330-512"}"#,
                "a Windows SID",
            ),
            (r#"{"k":"sk-ant-api03-abc"}"#, "an API key"),
            (
                r#"{"j":"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig"}"#,
                "a JWT",
            ),
            (r#"{"ip":"192.168.1.20"}"#, "an IPv4 address"),
            (
                r#"{"p":"Temp\\oneiric-claude-recording-TK4sG1\\x"}"#,
                "a recording folder",
            ),
        ] {
            let found = leaks(text);
            assert!(
                found.iter().any(|f| f.starts_with(kind)),
                "{text}: {found:?}"
            );
        }
        for text in [
            r#"{"ip":"127.0.0.1","v":"2.1.352","w":"10.0.26300.1","h":"DESKTOP-ABC"}"#,
            r#"{"p":"Temp\\sample-project\\x"}"#,
        ] {
            assert!(leaks(text).is_empty(), "{text}: {:?}", leaks(text));
        }
    }

    /// A delta line of block `index` in API message `msg` carrying `field`.
    fn delta(index: u32, kind: &str, field: &str, text: &str) -> String {
        let delta = json!({"type": kind, field: text});
        format!(
            r#"{{"dir":"out","line":{{"type":"stream_event","event":{{"type":"content_block_delta","index":{index},"delta":{delta}}},"session_id":"s","parent_tool_use_id":null,"api_message_id":"m"}}}}"#
        )
    }

    fn chunk(line: &str) -> String {
        let record: Value = serde_json::from_str(line).unwrap();
        let delta = &record["line"]["event"]["delta"];
        let field = delta_field(delta["type"].as_str().unwrap()).unwrap();
        delta[field].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_path_split_across_deltas_is_scrubbed_and_the_deltas_kept() {
        let input = r#"{"file_path": "C:\\Users\\Ada\\AppData\\Local\\Temp\\rec-abc123\\hello.txt", "who": "Ada"}"#;
        let pieces = [
            &input[..18],
            &input[18..24],
            &input[24..31],
            &input[31..60],
            &input[60..],
        ];
        let mut lines: Vec<String> = pieces
            .iter()
            .map(|p| delta(1, "input_json_delta", "partial_json", p))
            .collect();
        // Text deltas of another block, interleaved.
        lines.insert(2, delta(0, "text_delta", "text", "I am in C:\\Users\\A"));
        lines.push(delta(0, "text_delta", "text", "da\\x now"));
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let out = scrubber().file(&refs).unwrap();
        assert_eq!(out.len(), lines.len());
        let json: String = [0, 1, 3, 4, 5].iter().map(|i| chunk(&out[*i])).collect();
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed,
            json!({"file_path": "<project>\\hello.txt", "who": "<user>"})
        );
        let text: String = [2, 6].iter().map(|i| chunk(&out[*i])).collect();
        assert_eq!(text, "I am in <home>\\x now");
        // A cut inside a placeholder moves to its end: the second delta
        // holds the whole placeholder, the third keeps only what followed.
        assert_eq!(chunk(&out[6]), "\\x now");
        for line in &out {
            assert!(leaks(line).is_empty(), "{line}: {:?}", leaks(line));
        }
        // The rest of each line is scrubbed as before, and again changes nothing.
        let again: Vec<&str> = out.iter().map(String::as_str).collect();
        assert_eq!(Scrubber::new().file(&again).unwrap(), out);
    }

    #[test]
    fn deltas_after_a_stop_start_a_new_block() {
        let stop = r#"{"dir":"out","line":{"type":"stream_event","event":{"type":"content_block_stop","index":0},"session_id":"s","parent_tool_use_id":null,"api_message_id":"m"}}"#;
        let lines = [
            delta(0, "text_delta", "text", "a"),
            stop.to_owned(),
            delta(0, "text_delta", "text", "b"),
        ];
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let blocks = streamed_blocks(&refs);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].lines, [2]);
    }

    #[test]
    fn a_seeded_scrubber_numbers_after_the_placeholders_already_there() {
        let old = r#"{"a":"00000000-0000-0000-0000-000000000007","b":"toolu_000000000000000000000004","c":"000000000009"}"#;
        let mut s = Scrubber::new();
        s.seed(old);
        assert_eq!(s.line(old), old);
        assert_eq!(
            s.line(r#"{"a":"1b4e28ba-2fa1-11d2-883f-0016d3cca427","b":"toolu_01ABCdefGHIjklMNOpqrSTU","c":"264d05e766ec"}"#),
            r#"{"a":"00000000-0000-0000-0000-000000000008","b":"toolu_000000000000000000000005","c":"000000000010"}"#
        );
    }
}
