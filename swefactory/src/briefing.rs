//! Reviewer verdict tags, answers routing, and brief/prompt composition.

use super::*;

pub(crate) fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

/// Trailing `VERDICT: accept|changes_requested` wins.
pub(crate) fn parse_verdict(text: &str) -> Option<String> {
    let mut verdict = None;
    for line in text.lines() {
        if line.contains("VERDICT:") {
            if line.contains("changes_requested") {
                verdict = Some("changes_requested".to_string());
            } else if line.contains("accept") {
                verdict = Some("accept".to_string());
            }
        }
    }
    verdict
}

// --- typed reviewer verdicts (ticket #105, spec #103 slice 1) -------------
//
// The reviewer's decision is a machine-checked fact, not prose to squint
// at. The reviewer ends stdout with the familiar human `VERDICT:` line
// plus a `<verdict>{"decision": ...}</verdict>` tag; the tag is
// authoritative, the line stays for readability. Extraction is
// last-match-wins (a reviewer that drafts then corrects itself is judged
// on its final word); a fenced tag body is unwrapped so fence or no fence
// reads the same. A missing tag or an invalid payload is a typed failure
// carrying ticket, attempt, and report path — never a silent misread.
// `parse_verdict` above stays untouched: transcripts keep rendering the
// human line byte-identical, and pre-tag transcripts still read through
// `verdict_of_transcript`'s legacy fallback.
//
/// Why the tag parse can fail: absent entirely, or present but unusable.
/// Ticket/attempt/report travel in the rendered message, not here, so this
/// stays pure and unit-pinnable.
#[derive(Debug, Clone, PartialEq)]
pub enum VerdictTagError {
    Missing,
    Invalid { raw: String, reason: String },
}

/// Extract the authoritative review decision from stdout: the LAST
/// `<verdict>...</verdict>` tag's `decision` (`accept` |
/// `changes_requested`). Pure. Fence or no fence, same verdict.
///
/// # Examples
/// ```
/// use factory_lib::{parse_verdict_tag, VerdictTagError};
/// assert_eq!(
///     parse_verdict_tag("notes\nVERDICT: accept\n<verdict>{\"decision\":\"accept\"}</verdict>\n"),
///     Ok("accept".to_string())
/// );
/// assert_eq!(parse_verdict_tag("VERDICT: accept\n"), Err(VerdictTagError::Missing));
/// ```
pub fn parse_verdict_tag(text: &str) -> Result<String, VerdictTagError> {
    // Last-match-wins: scan every non-overlapping tag pair, keep the last.
    let mut last: Option<&str> = None;
    let mut rest = text;
    while let Some(open) = rest.find("<verdict>") {
        let after = &rest[open + "<verdict>".len()..];
        let Some(close) = after.find("</verdict>") else {
            break;
        };
        last = Some(&after[..close]);
        rest = &after[close + "</verdict>".len()..];
    }
    let Some(body) = last else {
        return Err(VerdictTagError::Missing);
    };
    let mut inner = body.trim().to_string();
    // Fenced body: drop the opening fence line (``` or ```json) and the
    // closing fence line so fence or no fence reads the same.
    if inner.starts_with("```") {
        let mut lines: Vec<&str> = inner.lines().collect();
        lines.remove(0);
        if lines
            .last()
            .is_some_and(|l| l.trim_start().starts_with("```"))
        {
            lines.pop();
        }
        inner = lines.join("\n").trim().to_string();
    }
    let raw = body.to_string();
    let invalid = |reason: &str| VerdictTagError::Invalid {
        raw: raw.clone(),
        reason: reason.to_string(),
    };
    let value: serde_json::Value =
        serde_json::from_str(&inner).map_err(|e| invalid(&format!("bad JSON: {e}")))?;
    let decision = value
        .get("decision")
        .and_then(|d| d.as_str())
        .ok_or_else(|| invalid("missing `decision` string"))?;
    match decision {
        "accept" | "changes_requested" => Ok(decision.to_string()),
        other => Err(invalid(&format!("unknown decision {other:?}"))),
    }
}

/// Loud typed failure for a missing/unusable verdict tag: names the ticket,
/// the attempt, and the report path; invalid payloads attach the raw
/// matched text. Pure, so status/log/train render the identical sentence.
pub fn verdict_error_message(
    ticket: u64,
    attempt: u64,
    report: &str,
    err: &VerdictTagError,
) -> String {
    match err {
        VerdictTagError::Missing => format!(
            "DISPATCH: review step failed for ticket #{ticket} attempt {attempt}: missing `<verdict>` tag (report: {report}). The reviewer must end with a `VERDICT:` line plus a `<verdict>{{\"decision\": ...}}</verdict>` tag; silent reviewers never read as accepted."
        ),
        VerdictTagError::Invalid { raw, reason } => format!(
            "DISPATCH: review step failed for ticket #{ticket} attempt {attempt}: invalid `<verdict>` payload ({reason}) (report: {report}). Matched text: {raw}"
        ),
    }
}

/// Display-time verdict for one transcript: the tag when present and valid,
/// else the legacy `VERDICT:` line (pre-tag transcripts keep reading as
/// before). Powers every human + machine surface identically.
pub fn verdict_of_transcript(text: &str) -> Option<String> {
    parse_verdict_tag(text).ok().or_else(|| parse_verdict(text))
}

pub(crate) enum TicketOutcome {
    Done,
    /// Admission refused: the human-readable reason (e.g. "not ready",
    /// "waiting on open deps: #9") feeds the dry-run worker plan, which
    /// names every skip instead of silently dropping it.
    Skipped(String),
    /// Dry-run survey only: the ticket would be admitted this pass
    /// (`resume`: continue its checkpoint vs open a fresh attempt).
    /// Never produced outside dry-run; changes nothing, writes nothing.
    DryRunAdmit {
        resume: bool,
    },
}

// --- answer delivery (ticket #44, spec #41) -------------------------------
//
// Proof that a Bea reply reaches running work. The loop reads Bea's
// answers HERE (see the read site in `cmd_dispatch_ticket`, just above the
// brief composition): structured `Answer[id]` lines in the ticket's issue
// comments, snapshotted once per attempt and appended to the brief.
//
// Locked routing rule (spec #41):
// - Structured `Answer[id]` (legacy shapes tolerated, broken markers
//   refused — see `parse_answer_line`).
// - Atomic boundary: the snapshot happens at brief-composition time. An
//   answer Bea posts mid-attempt structurally waits for the next attempt
//   — the running worker never sees it.
// - Single-use: delivery keys persist in the ledger BEFORE implement runs,
//   so a crash or retry never redelivers an answer.
// The same words travel bash-side inside the brief (`ANSWER_ROUTING_RULE`),
// because the worker is a shell-out subprocess that reads only the brief.
// If the tooling ever needs a format change, that is an upstream issue —
// never a local invention.

/// One parsed Bea reply: the question `id` it answers, her `body` words,
/// and whether it arrived in a `legacy` (pre-structured) shape.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAnswer {
    pub id: String,
    pub body: String,
    pub legacy: bool,
}

/// What one comment line is: a deliverable answer, a broken marker with
/// the reason it was refused, or chatter the loop must ignore.
#[derive(Debug, Clone, PartialEq)]
pub enum AnswerLine {
    Valid(ParsedAnswer),
    Malformed(String),
    NotAnAnswer,
}

pub(crate) fn answer_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Parse one comment line. Structured `Answer[id]: body` (exact-case
/// marker) is valid; a case-folded marker or the bracket-less
/// `Answer id: body` shape is valid but flagged legacy; a line that
/// reaches for the marker and misses (empty/bad id, missing colon, empty
/// reply) is malformed with the reason; everything else is chatter. Pure.
pub fn parse_answer_line(line: &str) -> AnswerLine {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return AnswerLine::NotAnAnswer;
    }
    let lower = trimmed.to_ascii_lowercase();
    let Some(after) = lower.strip_prefix("answer") else {
        return AnswerLine::NotAnAnswer;
    };
    // Byte offset of the marker end; the marker is ASCII so lower and
    // trimmed share indices. Keep the original case for id/body.
    let rest = &trimmed["answer".len()..];
    let marker_exact = trimmed.starts_with("Answer");
    match after.chars().next() {
        // `Answer[id]: body` (or case-folded marker → legacy).
        Some('[') => {
            let legacy = !marker_exact;
            let Some(end) = rest.find(']') else {
                return AnswerLine::Malformed(format!(
                    "malformed Answer line {line:?}: missing `]`"
                ));
            };
            let id = rest[1..end].trim();
            if id.is_empty() {
                return AnswerLine::Malformed(format!("malformed Answer line {line:?}: empty id"));
            }
            if !answer_id_ok(id) {
                return AnswerLine::Malformed(format!(
                    "malformed Answer line {line:?}: id {id:?} must be [A-Za-z0-9_-]+"
                ));
            }
            let after_bracket = rest[end + 1..].trim_start();
            let Some(body) = after_bracket.strip_prefix(':') else {
                return AnswerLine::Malformed(format!(
                    "malformed Answer line {line:?}: missing `:` after id"
                ));
            };
            let body = body.trim();
            if body.is_empty() {
                return AnswerLine::Malformed(format!(
                    "malformed Answer line {line:?}: empty reply"
                ));
            }
            AnswerLine::Valid(ParsedAnswer {
                id: id.to_string(),
                body: body.to_string(),
                legacy,
            })
        }
        // Bare `Answer:` / `answer` with nothing after: a missed marker.
        None | Some(':') => {
            AnswerLine::Malformed(format!("malformed Answer line {line:?}: missing id"))
        }
        // Bracket-less legacy `Answer id: body` (any marker case).
        Some(c) if c.is_whitespace() => {
            let tail = rest.trim_start();
            let token_end = tail.find(|c: char| c.is_whitespace()).unwrap_or(tail.len());
            let token = &tail[..token_end];
            let Some(id) = token.strip_suffix(':') else {
                return AnswerLine::Malformed(format!(
                    "malformed Answer line {line:?}: missing `:` after id"
                ));
            };
            if !answer_id_ok(id) {
                return AnswerLine::Malformed(format!(
                    "malformed Answer line {line:?}: id {id:?} must be [A-Za-z0-9_-]+"
                ));
            }
            let body = tail[token_end..].trim();
            if body.is_empty() {
                return AnswerLine::Malformed(format!(
                    "malformed Answer line {line:?}: empty reply"
                ));
            }
            AnswerLine::Valid(ParsedAnswer {
                id: id.to_string(),
                body: body.to_string(),
                legacy: true,
            })
        }
        // `Answers from Bea`, `answering ...`: chatter, not a marker.
        _ => AnswerLine::NotAnAnswer,
    }
}

/// Scan every line of every comment in order. First occurrence per id
/// wins (one answer per question per snapshot); broken markers accumulate
/// reasons and deliver nothing. Pure.
pub fn collect_answers(comments: &[String]) -> (Vec<ParsedAnswer>, Vec<String>) {
    let mut valid = Vec::new();
    let mut malformed = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for comment in comments {
        for line in comment.lines() {
            match parse_answer_line(line) {
                AnswerLine::Valid(answer) => {
                    if seen.insert(answer.id.clone()) {
                        valid.push(answer);
                    }
                }
                AnswerLine::Malformed(reason) => malformed.push(reason),
                AnswerLine::NotAnAnswer => {}
            }
        }
    }
    (valid, malformed)
}

/// Delivery key for single-use: same id re-answered in new words is a new
/// key (Bea corrected herself); anything else already handed out waits out.
/// Pure.
pub fn answer_delivery_key(ticket: u64, answer: &ParsedAnswer) -> String {
    let hash = body_hash(&answer.body);
    format!(
        "{ticket}:{}:{}",
        answer.id,
        hash.chars().take(16).collect::<String>()
    )
}

/// Answers not yet handed to any brief for this ticket. Pure.
pub fn pending_answers(
    all: &[ParsedAnswer],
    delivered: &[String],
    ticket: u64,
) -> Vec<ParsedAnswer> {
    all.iter()
        .filter(|a| !delivered.contains(&answer_delivery_key(ticket, a)))
        .cloned()
        .collect()
}

/// The bash-side pin of the routing rule: injected into every brief that
/// carries answers, because the worker is a shell-out subprocess that
/// reads only the brief. If the tooling ever needs a format change, file
/// an upstream issue — never invent a new format here.
pub const ANSWER_ROUTING_RULE: &str = "Routing rule (pinned): Bea's replies arrive as structured `Answer[id]` issue comments. The loop snapshots them when composing this brief — anything posted mid-attempt waits for the next attempt (atomic boundary). Each answer is delivered once (single-use): consume it from this brief and never ask for it again. If this rule cannot be followed with the current tooling, stop and report instead of inventing a new format.";

// --- PromptArgs (ticket #106, spec #103 slice 3) --------------------------
//
// Prompt briefs declare the values they interpolate instead of silently
// stringing them together. The composer knows exactly three keys:
// `{{BASE_COMMIT}}`, `{{HEAD_COMMIT}}`, `{{SPEC_FREEZE}}` (later keys extend
// `PROMPT_ARG_NAMES`). Referencing an undeclared key — an unknown name, or
// a known name with no value declared for this phase — fails composition
// with an error naming the key. A declared-but-unused value warns (naming
// the key) while composition proceeds, so prompt drift surfaces instead of
// rendering silently. Templates without placeholders render byte-identical.
// The scanner only treats `{{KEY}}` (trimmed, non-empty, `[A-Za-z0-9_]+`)
// as a reference; malformed or unterminated braces pass through literally,
// so legacy prose and ticket bodies never misfire. Substitution is
// host-side string replacement only: values are never executed, and
// sandbox-side `!command` expansion is explicitly not built.

/// The three placeholder names the brief composer knows, in canonical order.
pub const PROMPT_ARG_NAMES: [&str; 3] = ["BASE_COMMIT", "HEAD_COMMIT", "SPEC_FREEZE"];

/// Declared values for brief composition (ticket #106). `None` means the
/// value is not declared for this phase — referencing its placeholder
/// then fails composition naming the key.
#[derive(Debug, Default, Clone)]
pub struct PromptArgs {
    pub base_commit: Option<String>,
    pub head_commit: Option<String>,
    pub spec_freeze: Option<String>,
}

impl PromptArgs {
    pub fn new(
        base_commit: Option<String>,
        head_commit: Option<String>,
        spec_freeze: Option<String>,
    ) -> Self {
        Self {
            base_commit,
            head_commit,
            spec_freeze,
        }
    }

    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        match name {
            "BASE_COMMIT" => self.base_commit.as_deref(),
            "HEAD_COMMIT" => self.head_commit.as_deref(),
            "SPEC_FREEZE" => self.spec_freeze.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn is_declared(&self, name: &str) -> bool {
        self.value(name).is_some()
    }
}

/// A composed brief: the substituted text plus one warning per declared
/// value the template never used. Warnings never block composition.
#[derive(Debug, Clone)]
pub struct ComposedBrief {
    pub text: String,
    pub warnings: Vec<String>,
}

/// Extract distinct `{{KEY}}` placeholder names in first-appearance order.
/// Only trimmed, non-empty, `[A-Za-z0-9_]+` interiors count; anything else
/// (malformed, unterminated, shell-looking) is literal prose.
pub(crate) fn prompt_refs(template: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let bytes = template.as_bytes();
    let mut i = 0;
    while i + 2 <= bytes.len() {
        if &bytes[i..i + 2] != b"{{" {
            i += 1;
            continue;
        }
        let rest = &template[i + 2..];
        let Some(end) = rest.find("}}") else {
            break;
        };
        let inner = rest[..end].trim();
        if !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            if !refs.iter().any(|r| r == inner) {
                refs.push(inner.to_string());
            }
            i += 2 + end + 2;
        } else {
            // Not a placeholder: emit `{{` literally and keep scanning so
            // a key nested after junk still resolves.
            i += 2;
        }
    }
    refs
}

/// Compose a prompt template against declared values (ticket #106).
///
/// - Each `{{KEY}}` must be a known name with a declared value, else
///   `Err` naming the key.
/// - Each declared value the template never references yields one warning
///   naming the key — but only when the template uses at least one
///   placeholder, so legacy keyless briefs render (and run) exactly as
///   today. Composition always proceeds on warnings.
/// - Pure string substitution: nothing is executed, ever.
pub fn compose_brief(template: &str, args: &PromptArgs) -> Result<ComposedBrief, String> {
    let refs = prompt_refs(template);
    for key in &refs {
        if !PROMPT_ARG_NAMES.contains(&key.as_str()) {
            return Err(format!(
                "brief references undeclared prompt arg {{{{{key}}}}} (known args: {})",
                PROMPT_ARG_NAMES.join(", ")
            ));
        }
        if !args.is_declared(key) {
            return Err(format!(
                "brief references {{{{{key}}}}} with no value declared for this phase"
            ));
        }
    }
    // Single substitution pass. `{{` / `}}` are ASCII so every split point
    // is a char boundary and non-ASCII prose copies through untouched.
    // Padded shapes (`{{ KEY }}`) resolve like the bare form.
    let mut text = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 <= bytes.len() && &bytes[i..i + 2] == b"{{" {
            let rest = &template[i + 2..];
            match rest.find("}}") {
                Some(end) => {
                    let inner = rest[..end].trim();
                    let is_ref = !inner.is_empty()
                        && inner
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
                    if is_ref {
                        // Validated above: known name with a declared value.
                        let value = args.value(inner).expect("checked declared above");
                        text.push_str(value);
                        i += 2 + end + 2;
                    } else {
                        // Not a placeholder: emit `{{` literally and keep
                        // scanning, mirroring `prompt_refs` so nesting
                        // resolves identically in both passes.
                        text.push_str("{{");
                        i += 2;
                    }
                }
                None => {
                    text.push_str(&template[i..]);
                    break;
                }
            }
        } else {
            // ASCII `{{` check above guarantees `i` is a char boundary;
            // advance one full char to stay boundary-safe on multibyte text.
            let ch = template[i..].chars().next().expect("non-empty tail");
            text.push(ch);
            i += ch.len_utf8();
        }
    }
    let mut warnings = Vec::new();
    if !refs.is_empty() {
        for name in PROMPT_ARG_NAMES {
            if args.is_declared(name) && !refs.iter().any(|r| r == name) {
                warnings.push(format!(
                    "brief declares prompt arg {{{{{name}}}}} but never uses it"
                ));
            }
        }
    }
    Ok(ComposedBrief { text, warnings })
}

/// Latest SPEC-APPROVED hash across already-fetched issue comment bodies, if
/// any (ticket #106): last-match-wins, mirroring `fetch_approved`, but with
/// no extra `gh` call so brief composition stays host-side and hermetic.
pub(crate) fn approved_freeze(comment_bodies: &[String]) -> Option<String> {
    let mut approved = None;
    for body in comment_bodies {
        if let Some(hash) = extract_approved_hash(body) {
            approved = Some(hash);
        }
    }
    approved
}

/// Compose a prompt-template file through PromptArgs (ticket #106): the
/// template interpolates, the brief body stays verbatim (callers append it
/// after). Warnings print to stderr and composition proceeds; errors return
/// naming the undeclared key for the caller to fail loudly.
pub(crate) fn compose_prompt_template(template: &str, args: &PromptArgs) -> Result<String, String> {
    compose_brief(template, args).map(|composed| {
        for warning in &composed.warnings {
            eprintln!("factory prompt: warning: {warning}");
        }
        composed.text
    })
}

/// The brief section a worker reads: her answers verbatim, then the
/// pinned rule. Pure over inputs so transcripts, stored briefs, and tests
/// agree byte-for-byte.
pub fn render_answers_section(answers: &[ParsedAnswer]) -> String {
    let mut out = String::from("## Answers from Bea\n\n");
    for answer in answers {
        if answer.legacy {
            out.push_str(&format!(
                "- {}: {} (legacy format)\n",
                answer.id, answer.body
            ));
        } else {
            out.push_str(&format!("- {}: {}\n", answer.id, answer.body));
        }
    }
    out.push('\n');
    out.push_str(ANSWER_ROUTING_RULE);
    out.push('\n');
    out
}
