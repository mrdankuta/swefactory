//! Ticket detail: attempts, freeze hash, acceptance criteria, checks, and the Run buttons.

use super::*;

// --- ticket detail (ticket #30, spec #27) ---------------------------------
//
// Bea taps a board card and lands here: the issue body in plain words,
// then the per-ticket attempt history newest-first with the outcome
// summary (the story, failure cause first) before the bounded transcript
// tail (the evidence). Same read-only contract as the board and `log`:
// `gh issue view` via `run_gh_output` (FACTORY_GH_BIN-overridable), ledger
// + logs via `dispatch_state_dir` (FACTORY_STATE_DIR-overridable). No git
// calls, no writes. Rendering is pure over `TicketDetail` fixtures so
// endpoint tests assert markers without scraping a browser.

/// Transcript lines shown per attempt on the detail page. Matches
/// LOG_DEFAULT_TAIL so the page and `factory log <n>` tell the same
/// bounded story; callers pass an explicit `tail` (0 means full) and the
/// views carry a `truncated` flag whenever older lines were dropped.
pub const TICKET_DETAIL_TAIL: usize = 50;

/// One attempt as the detail page sees it: summary first, then the
/// bounded transcript tail. Field-for-field the `factory log --json` row
/// so prose and JSON shapes carry the same facts.
#[derive(Debug, Clone, PartialEq)]
pub struct TicketAttemptView {
    pub attempt_no: u64,
    pub status: String,
    pub summary: String,
    pub base: String,
    pub head: String,
    pub started: String,
    pub finished: String,
    pub exit_code: i32,
    pub transcript: String,
    pub truncated: bool,
}

/// One ticket as the detail page sees it: body plus attempt history plus
/// the latest attempt's normalized agent conversation (ticket #93).
#[derive(Debug, Clone, PartialEq)]
pub struct TicketDetail {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub state: String,
    pub attempts: Vec<TicketAttemptView>,
    /// Latest attempt's conversation pane (the same items
    /// `factory log --transcript` renders). `None` when the ticket has no
    /// attempts; `Some` with `session: None` when no session was recorded.
    pub transcript: Option<TicketTranscriptPane>,
}

/// Calm sentence when the ticket has no attempts yet (Bea: ready, not broken).
pub fn ticket_no_attempts_sentence() -> &'static str {
    "No attempts yet \u{2014} this ticket is waiting to be picked up."
}

/// Calm sentence when `gh` has no such issue (never a bare 500).
pub fn ticket_missing_sentence(raw: &str) -> String {
    format!(
        "There is no ticket {raw} that the factory can see \u{2014} it may be closed, mistyped, or outside this repo."
    )
}

/// Read-only single-issue fetch via the `gh` seam. `None` on any failure
/// (bad number, missing CLI, unknown issue): the page renders its calm
/// missing-ticket sentence instead of a 500. No writes, no side effects.
pub fn fetch_ticket_issue(number: u64) -> Option<BoardIssue> {
    let num = number.to_string();
    let out = match run_gh_output(&[
        "issue",
        "view",
        &num,
        "--json",
        "number,title,body,labels,state",
    ]) {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => return None,
    };
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    let n = v.get("number").and_then(|n| n.as_u64())?;
    if n == 0 {
        return None;
    }
    Some(BoardIssue {
        number: n,
        title: v
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        body: v
            .get("body")
            .and_then(|b| b.as_str())
            .unwrap_or("")
            .to_string(),
        labels: gh_labels(&v),
        state: v
            .get("state")
            .and_then(|s| s.as_str())
            .unwrap_or("open")
            .to_string(),
    })
}

/// Read-only per-ticket attempt history, newest-first, summaries before
/// bounded transcripts: the same rows `cmd_log` prints, as structs. Sort
/// order matches `cmd_log` exactly (attempt_no, then id, descending).
/// Missing/unreadable ledger reads as no attempts. Read-only.
pub fn ticket_attempt_views(ticket: u64, tail: usize) -> Vec<TicketAttemptView> {
    let state = dispatch_state_dir();
    let ledger = load_ledger(&state);
    let mut entries: Vec<&DispatchAttempt> = ledger
        .attempts
        .iter()
        .filter(|a| a.ticket == ticket)
        .collect();
    entries.sort_by(|a, b| b.attempt_no.cmp(&a.attempt_no).then(b.id.cmp(&a.id)));
    entries
        .into_iter()
        .map(|a| {
            let full = log_read_transcript(&state, a);
            let (shown, truncated) = log_tail(&full, tail);
            TicketAttemptView {
                attempt_no: a.attempt_no,
                status: a.status.clone(),
                summary: log_summary(a),
                base: a.base_commit.clone(),
                head: a.head_commit.clone(),
                started: a.started_at.clone(),
                finished: a.finished_at.clone(),
                exit_code: a.exit_code,
                transcript: shown,
                truncated,
            }
        })
        .collect()
}

/// Read-only detail assembly: issue body plus attempt history. `None`
/// when `gh` has no such issue; `Some` with possibly-empty attempts
/// otherwise. Read-only.
pub fn ticket_detail(number: u64, tail: usize) -> Option<TicketDetail> {
    fetch_ticket_issue(number).map(|issue| TicketDetail {
        number: issue.number,
        title: issue.title,
        body: issue.body,
        labels: issue.labels,
        state: issue.state,
        attempts: ticket_attempt_views(number, tail),
        transcript: ticket_transcript_pane(number),
    })
}

/// JSON shape for the detail: the same facts as the prose page with the
/// same bounded transcripts, so machines and Bea read one story.
pub fn ticket_detail_json(detail: &TicketDetail) -> serde_json::Value {
    let attempts: Vec<serde_json::Value> = detail
        .attempts
        .iter()
        .map(|a| {
            // Machine verdict (ticket #105): same tag-first decision as
            // the human transcript. Null when no verdict recorded yet.
            let verdict = verdict_of_transcript(&a.transcript);
            serde_json::json!({
                "attempt": a.attempt_no,
                "slot": format!("T{}-a{}", detail.number, a.attempt_no),
                "status": a.status,
                "summary": a.summary,
                "verdict": verdict,
                "base": a.base,
                "head": a.head,
                "started": a.started,
                "finished": a.finished,
                "exit_code": a.exit_code,
                "transcript": a.transcript,
                "truncated": a.truncated,
            })
        })
        .collect();
    serde_json::json!({
        "ticket": detail.number,
        "title": detail.title,
        "body": detail.body,
        "labels": detail.labels,
        "state": detail.state,
        "attempts": attempts,
        "transcript_pane": detail.transcript.as_ref().map(|p| serde_json::json!({
            "ticket": p.ticket,
            "attempt": p.attempt_no,
            "slot": p.slot,
            "session": p.session,
            "items": p.items,
            "total": p.total,
            "truncated": p.truncated,
            "partial": p.partial,
        })),
    })
}

// --- ticket detail + Run buttons (ticket #138, spec #135) ------------------
//
// The detail pane joins three seams: the tracker (`BoardIssue` via the
// `gh` seam), the watched factory cache (freeze hash from
// `factory/.cache/SPEC-<spec>.md`, the file the daemon file-watches),
// and `hc` terminal state (per-attempt terminals). Run buttons invoke
// the existing command functions directly (`cmd_sync`, the check
// adapter the `check` command runs, `cmd_handoff`) and map the exit to
// an inline pass/fail with the cause named. UI copy uses the domain
// glossary terms exactly (AgentRunner, session identity, verdict tag).

/// Spec issue whose freeze the detail pane carries (spec #135).
pub const TICKET_SPEC_ISSUE: u64 = 135;

/// Inline Run-button result: pass/fail plus the named cause, matching
/// CLI exit semantics (0 means pass).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TicketRunOutcome {
    pub command: String,
    pub passed: bool,
    pub cause: String,
}

/// Pure exit-to-outcome mapping so tests assert the inline
/// pass/fail without spawning commands. Empty causes fall back to the
/// command's own exit wording.
pub fn run_outcome(command: &str, code: i32, cause: &str) -> TicketRunOutcome {
    let cause = cause.trim();
    TicketRunOutcome {
        command: command.to_string(),
        passed: code == 0,
        cause: if cause.is_empty() {
            if code == 0 {
                format!("{command} passed")
            } else {
                format!("{command} failed with exit {code}")
            }
        } else {
            cause.to_string()
        },
    }
}

/// Freeze hash from the watched factory cache (the file-watched join:
/// `factory sync` writes it, the daemon re-reads it). `None` when the
/// cache is absent or has no hash yet.
pub fn ticket_freeze_hash() -> Option<String> {
    let (hash, _) = read_cache(TICKET_SPEC_ISSUE)?;
    if hash.is_empty() {
        None
    } else {
        Some(hash)
    }
}

/// Calm sentence when the watched cache has no freeze yet.
pub fn ticket_freeze_missing_sentence() -> &'static str {
    "No spec freeze cached yet \u{2014} run factory sync 135 to snapshot the approved spec."
}

// --- ticket detail + Run buttons in the desktop shell (ticket #153, spec #149) ---
//
// Same detail-plus-runs join as ticket #138, but served through the
// desktop shell seams: the freeze hash comes from the watched factory
// cache for the desktop spec (#149), joined with tracker + hc state,
// and the Run buttons invoke the existing command functions through
// the Tauri backend (`ticket_detail`, `run_sync`, `run_check`,
// `run_handoff`, all in-process factory_lib calls).

/// Spec issue whose freeze the desktop detail pane carries (spec #149).
pub const DESKTOP_DETAIL_SPEC_ISSUE: u64 = 149;

/// Freeze hash from the watched factory cache for the desktop spec.
/// `None` when the cache is absent or has no hash yet.
pub fn ticket_detail_freeze_hash() -> Option<String> {
    let (hash, _) = read_cache(DESKTOP_DETAIL_SPEC_ISSUE)?;
    if hash.is_empty() {
        None
    } else {
        Some(hash)
    }
}

/// Calm sentence when the watched cache has no desktop-spec freeze yet.
pub fn ticket_detail_freeze_missing_sentence() -> String {
    format!(
        "No spec freeze cached yet \u{2014} run factory sync {} to snapshot the approved spec.",
        DESKTOP_DETAIL_SPEC_ISSUE
    )
}

/// Desktop detail-plus-runs fragment: the shared runs fragment over the
/// detail, with the freeze joined from the watched factory cache for
/// spec #149. Pure over the detail plus the freeze so tests assert
/// markers without a server.
pub fn desktop_detail_runs_html(detail: &TicketDetail, freeze_hash: Option<&str>) -> String {
    let mut html = ticket_detail_fragment_html(detail);
    html.push_str("<section data-detail-runs>");
    match freeze_hash {
        Some(hash) => html.push_str(&format!(
            "<p data-freeze-hash>Spec freeze <code>{}</code> from the watched factory cache.</p>",
            escape_html(hash)
        )),
        None => html.push_str(&format!(
            "<p data-freeze-missing>{}</p>",
            ticket_detail_freeze_missing_sentence()
        )),
    }
    let criteria = ticket_acceptance_criteria(&detail.body);
    if criteria.is_empty() {
        html.push_str(
            "<p data-acceptance-criteria-empty>No acceptance criteria listed on this ticket.</p>",
        );
    } else {
        html.push_str("<ul data-acceptance-criteria>");
        for item in &criteria {
            html.push_str(&format!("<li data-criterion>{}</li>", escape_html(item)));
        }
        html.push_str("</ul>");
    }
    html.push_str(&format!(
        "<pre data-checks-output>{}</pre>",
        escape_html(&ticket_checks_output(detail))
    ));
    html.push_str("<div data-run-buttons>");
    for command in ["sync", "check", "handoff"] {
        html.push_str(&format!(
            "<button data-run=\"{command}\" data-ticket=\"{}\">Run {command}</button>",
            detail.number
        ));
    }
    html.push_str("</div>");
    html.push_str("<p data-runner-note>Runs execute through the AgentRunner seam; results join the session identity ledger with the latest verdict tag.</p>");
    html.push_str("</section>");
    html
}

/// Desktop detail-plus-runs JSON: the shared runs JSON over the detail,
/// with the freeze joined from the watched factory cache for spec #149.
pub fn desktop_detail_runs_json(
    detail: &TicketDetail,
    freeze_hash: Option<&str>,
) -> serde_json::Value {
    ticket_detail_runs_json(detail, freeze_hash)
}

/// Acceptance criteria: the `- [ ]` checklist lines under the
/// `## Acceptance criteria` heading of the ticket body. Empty when the
/// ticket carries no checklist.
pub fn ticket_acceptance_criteria(body: &str) -> Vec<String> {
    let mut criteria = Vec::new();
    let mut in_section = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#") {
            in_section =
                trimmed.trim_start_matches('#').trim().to_lowercase() == "acceptance criteria";
            continue;
        }
        if in_section {
            let item = trimmed
                .strip_prefix("- [ ]")
                .or_else(|| trimmed.strip_prefix("- [x]"))
                .or_else(|| trimmed.strip_prefix("- [X]"))
                .map(str::trim);
            if let Some(item) = item {
                if !item.is_empty() {
                    criteria.push(item.to_string());
                }
            }
        }
    }
    criteria
}

/// Latest checks output for the detail: the newest attempt's summary
/// plus its `hc` terminal (the `hc` seam join), or the calm
/// no-attempts sentence when nothing has run yet.
pub fn ticket_checks_output(detail: &TicketDetail) -> String {
    match detail.attempts.first() {
        None => ticket_no_attempts_sentence().to_string(),
        Some(latest) => {
            let terminals = board_attempt_terminals();
            let terminal = terminals
                .get(&detail.number)
                .map(|t| format!(" (hc terminal: {t})"))
                .unwrap_or_default();
            format!(
                "attempt {}: {} (exit {}){terminal}",
                latest.attempt_no, latest.summary, latest.exit_code
            )
        }
    }
}

/// Run `sync` for the ticket through the existing command function and
/// map its exit to an inline outcome with the cause named.
pub fn ticket_run_sync(issue: &str) -> TicketRunOutcome {
    let code = cmd_sync(false, issue);
    run_outcome(
        "sync",
        code,
        if code == 0 {
            "sync passed \u{2014} freeze matches the watched factory cache"
        } else {
            "sync failed \u{2014} freeze drift or unreachable tracker"
        },
    )
}

/// Run the check adapter (the same script `factory check` discovers
/// via `$FACTORY_CHECK_ADAPTER` or `scripts/factory-check`) and map
/// its exit to an inline outcome. `run_check` diverges via process
/// exit, so the backend spawns the adapter instead of calling it.
pub fn ticket_run_check() -> TicketRunOutcome {
    let adapter = std::env::var_os("FACTORY_CHECK_ADAPTER")
        .map(std::path::PathBuf::from)
        .or_else(discover_adapter);
    let Some(adapter) = adapter else {
        return run_outcome("check", 1, "check failed \u{2014} no check adapter found");
    };
    let status = std::process::Command::new(&adapter).status();
    match status {
        Ok(s) if s.success() => run_outcome("check", 0, "check passed"),
        Ok(s) => run_outcome(
            "check",
            s.code().unwrap_or(1),
            &format!(
                "check failed \u{2014} adapter {} exited {}",
                adapter.display(),
                s
            ),
        ),
        Err(e) => run_outcome("check", 1, &format!("check failed \u{2014} {e}")),
    }
}

/// Run `handoff` for the ticket through the existing command function
/// and map its exit to an inline outcome with the cause named.
pub fn ticket_run_handoff(issue: &str, signal: &str) -> TicketRunOutcome {
    let code = cmd_handoff(issue, signal, None, false);
    run_outcome(
        "handoff",
        code,
        if code == 0 {
            "handoff passed \u{2014} handoff posted to the ticket issue"
        } else {
            "handoff failed \u{2014} tracker unreachable or bad signal"
        },
    )
}

/// Detail-plus-runs fragment: the existing detail fragment followed by
/// the freeze/criteria/checks join and the Run buttons. Pure over the
/// detail plus the watched-cache freeze so tests assert markers
/// without a server: `data-freeze-hash` (or `data-freeze-missing`),
/// `data-acceptance-criteria` with one `data-criterion` per item,
/// `data-checks-output`, and one `data-run` button per command.
/// The runner note names the AgentRunner seam, the session identity
/// join, and the verdict tag payload with glossary-exact terms.
pub fn ticket_detail_runs_fragment_html(
    detail: &TicketDetail,
    freeze_hash: Option<&str>,
) -> String {
    let mut html = ticket_detail_fragment_html(detail);
    html.push_str("<section data-detail-runs>");
    match freeze_hash {
        Some(hash) => html.push_str(&format!(
            "<p data-freeze-hash>Spec freeze <code>{}</code> from the watched factory cache.</p>",
            escape_html(hash)
        )),
        None => html.push_str(&format!(
            "<p data-freeze-missing>{}</p>",
            ticket_freeze_missing_sentence()
        )),
    }
    let criteria = ticket_acceptance_criteria(&detail.body);
    if criteria.is_empty() {
        html.push_str(
            "<p data-acceptance-criteria-empty>No acceptance criteria listed on this ticket.</p>",
        );
    } else {
        html.push_str("<ul data-acceptance-criteria>");
        for item in &criteria {
            html.push_str(&format!("<li data-criterion>{}</li>", escape_html(item)));
        }
        html.push_str("</ul>");
    }
    html.push_str(&format!(
        "<pre data-checks-output>{}</pre>",
        escape_html(&ticket_checks_output(detail))
    ));
    html.push_str("<div data-run-buttons>");
    for command in ["sync", "check", "handoff"] {
        html.push_str(&format!(
            "<button data-run=\"{command}\" data-ticket=\"{}\">Run {command}</button>",
            detail.number
        ));
    }
    html.push_str("</div>");
    html.push_str("<p data-runner-note>Runs execute through the AgentRunner seam; results join the session identity ledger with the latest verdict tag.</p>");
    html.push_str("</section>");
    html
}

/// JSON view for the detail-plus-runs pane: the existing detail JSON
/// joined with the watched-cache freeze, acceptance criteria, and
/// latest checks output.
pub fn ticket_detail_runs_json(
    detail: &TicketDetail,
    freeze_hash: Option<&str>,
) -> serde_json::Value {
    let mut value = ticket_detail_json(detail);
    value["freeze_hash"] = freeze_hash
        .map(serde_json::Value::from)
        .unwrap_or(serde_json::Value::Null);
    value["acceptance_criteria"] = serde_json::Value::Array(
        ticket_acceptance_criteria(&detail.body)
            .into_iter()
            .map(serde_json::Value::from)
            .collect(),
    );
    value["checks_output"] = serde_json::Value::from(ticket_checks_output(detail));
    value
}

/// Fragment HTML for one ticket (the polling unit). Pure over the detail
/// so tests assert markers without a server: `data-ticket` plus
/// `data-ticket-body`, per-attempt `data-attempt` with `data-summary`
/// before `data-transcript`, `data-truncated` naming the bound when older
/// lines were dropped, and the agent-conversation pane
/// (`data-transcript-pane`) rendering the same normalized items
/// `factory log --transcript` shows.
pub fn ticket_detail_fragment_html(detail: &TicketDetail) -> String {
    let mut html = String::new();
    html.push_str(&format!(
        "<section data-ticket=\"{}\"><h2>Ticket #{} {}</h2><div data-ticket-body>{}</div>",
        detail.number,
        detail.number,
        escape_html(&detail.title),
        escape_html(&detail.body),
    ));
    if detail.attempts.is_empty() {
        html.push_str(&format!(
            "<p data-no-attempts>{}</p>",
            ticket_no_attempts_sentence()
        ));
    } else {
        html.push_str("<ol data-attempts>");
        for a in &detail.attempts {
            html.push_str(&format!(
                "<li data-attempt=\"{}\"><p data-summary>{}</p>",
                a.attempt_no,
                escape_html(&a.summary),
            ));
            if a.transcript.is_empty() {
                html.push_str("<p data-transcript-empty>(no transcript yet)</p>");
            } else {
                html.push_str(&format!(
                    "<pre data-transcript>{}</pre>",
                    escape_html(&a.transcript)
                ));
            }
            if a.truncated {
                let shown = a.transcript.lines().count();
                html.push_str(&format!(
                    "<p data-truncated>Showing the last {shown} lines \u{2014} older lines are hidden. Full transcript: <code>factory log {} --tail 0</code>.</p>",
                    detail.number
                ));
            }
            html.push_str("</li>");
        }
        html.push_str("</ol>");
    }
    if let Some(pane) = detail.transcript.as_ref() {
        html.push_str(&ticket_transcript_pane_html(pane));
    }
    html
}
