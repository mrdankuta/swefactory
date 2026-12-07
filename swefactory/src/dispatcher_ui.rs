//! The live dispatcher screen (attempts, task graph, worktrees) and its handlers.

use super::*;

// --- dispatcher live (ticket #31, spec #27) ---------------------------------
//
// The status/tail/worktree ritual as one polling view: live attempts in
// slot lanes, STOP state with STOP/Resume control, per-attempt streaming
// log tails, worktree list. Same-binary Axum, server-rendered HTML,
// polling fragment (~3s), no websockets.
//
// Reads flow through the existing seams: the dispatch ledger via
// `dispatch_state_dir` (overridable with FACTORY_STATE_DIR), transcripts
// via the log-dir files the dispatcher writes, worktrees via
// `git worktree list` (`run_git`, overridable with FACTORY_GIT_BIN).
// Writes flow only through the loop controls: the POST handlers below
// call `cmd_dispatch_stop` / `cmd_dispatch_resume`, the same functions
// the CLI calls. GETs never mutate (snapshot-tested like the board).

/// Poll interval for the dispatcher fragment (spec: dispatcher-live ~3s).
pub const DISPATCHER_POLL_MS: u64 = 3_000;

/// Transcript tail (lines) per attempt on the live screen. Matches the
/// `factory log` default: bounded context, newest lines stream.
pub const DISPATCHER_LOG_TAIL: usize = LOG_DEFAULT_TAIL;

/// One live attempt as the dispatcher screen sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct DispatcherAttemptView {
    pub ticket: u64,
    pub attempt_no: u64,
    pub slot: String,
    pub status: String,
    pub summary: String,
    pub transcript_tail: String,
    pub truncated: bool,
    pub worktree: String,
    pub branch: String,
    pub started: String,
    pub finished: String,
}

/// One live task node as the dispatcher screen sees it: the observable
/// task graph (ticket #74, spec #66 follow-up) rendered beside the slot
/// lanes, so the dispatcher-live stream carries the graph. Field-for-field
/// the `factory dispatch graph --json` row, so prose and machine surfaces
/// carry the same facts.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskGraphNodeView {
    pub id: String,
    pub ticket: u64,
    pub attempt: u64,
    pub kind: String,
    pub status: String,
    pub owner: String,
    pub waits_on: Vec<String>,
}

/// The live screen: attempts in slot lanes + STOP state + worktrees.
#[derive(Debug, Clone, PartialEq)]
pub struct DispatcherData {
    pub attempts: Vec<DispatcherAttemptView>,
    pub stopped: bool,
    pub worktrees: Vec<String>,
    pub max_concurrent: usize,
    /// Where the effective level comes from (ticket #92): `concurrency_source`.
    /// The UI shows it beside the control so both surfaces agree at all times.
    pub concurrency_source: String,
    /// Live task-graph nodes (ticket #74): the same live rows
    /// `factory dispatch graph` lists, so the polling fragment and the
    /// dispatcher-live stream carry the current graph. Empty reads as
    /// the calm empty section, never a 500.
    pub tasks: Vec<TaskGraphNodeView>,
}

/// Calm sentence for zero attempts (ready, not broken).
pub fn dispatcher_empty_sentence() -> &'static str {
    "No attempts yet \u{2014} the dispatcher is idle and ready for the next ticket."
}

/// Calm sentence for an attempt with no log lines yet.
pub fn dispatcher_no_transcript_sentence() -> &'static str {
    "No transcript yet \u{2014} the attempt has not written any log lines."
}

/// Calm sentence for zero checked-out worktrees.
pub fn dispatcher_no_worktrees_sentence() -> &'static str {
    "No worktrees checked out right now \u{2014} nothing is running, so there is nothing to tidy."
}

/// Calm sentence for an empty task graph (mirrors the CLI's empty line).
pub fn task_graph_empty_sentence() -> &'static str {
    "No live tasks \u{2014} the graph is empty."
}

/// Read-only live task-graph rows for the dispatcher screen: every live
/// task of every attempt as one node, owner edge and waits included.
/// Same live filter and sort as `cmd_dispatch_graph`, so the screen, the
/// CLI, and the dispatcher-live stream read one graph. Read-only: borrows
/// the already-loaded ledger, never writes.
pub(crate) fn live_task_graph_views(ledger: &DispatchLedger) -> Vec<TaskGraphNodeView> {
    let mut live: Vec<&LiveTask> = ledger
        .tasks
        .iter()
        .filter(|t| !is_task_terminal(&t.status))
        .collect();
    live.sort_by(|a, b| (a.ticket, a.attempt, &a.id).cmp(&(b.ticket, b.attempt, &b.id)));
    live.iter()
        .map(|t| TaskGraphNodeView {
            id: t.id.clone(),
            ticket: t.ticket,
            attempt: t.attempt,
            kind: task_kind_text(t).to_string(),
            status: t.status.clone(),
            owner: task_owner(t),
            waits_on: t.waits_on.clone(),
        })
        .collect()
}

/// Fragment HTML for the live task graph (the polling unit): one article
/// per live node keyed by task id, so a snapshot carries each node
/// exactly once and reconnects never duplicate. Pure over data so tests
/// assert markers without a server.
pub fn task_graph_fragment_html(tasks: &[TaskGraphNodeView]) -> String {
    let mut html = String::new();
    html.push_str("<section data-task-graph><h2>Live task graph</h2>");
    if tasks.is_empty() {
        html.push_str(&format!(
            "<p data-no-tasks>{}</p>",
            task_graph_empty_sentence()
        ));
    } else {
        html.push_str("<div data-task-nodes>");
        for t in tasks {
            let waits = if t.waits_on.is_empty() {
                "waits on nothing".to_string()
            } else {
                format!("waits on {}", t.waits_on.join(", "))
            };
            html.push_str(&format!(
                "<article data-task-node=\"{}\" data-ticket=\"{}\" data-attempt=\"{}\" data-kind=\"{}\" data-status=\"{}\" data-owner=\"{}\"><h3>{} {} {}</h3><p data-waits>{}</p></article>",
                escape_html(&t.id),
                t.ticket,
                t.attempt,
                escape_html(&t.kind),
                escape_html(&t.status),
                escape_html(&t.owner),
                escape_html(&t.id),
                escape_html(&t.kind),
                escape_html(&t.status),
                escape_html(&waits),
            ));
        }
        html.push_str("</div>");
    }
    html.push_str("</section>");
    html
}
/// Read-only: `git worktree list` lines. Failures read as none (the
/// screen renders its calm empty state, never a 500 for missing git).
pub(crate) fn dispatcher_worktree_lines() -> Vec<String> {
    run_git(&["worktree", "list"], None)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.to_string())
                .filter(|l| !l.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Read-only live assembly: ledger x transcripts x STOP x worktrees.
/// Missing/unreadable ledger reads as idle (no attempts, running).
pub fn dispatcher_data() -> DispatcherData {
    let state = dispatch_state_dir();
    let ledger = load_ledger(&state);
    let stopped = state.join("STOP").is_file();
    let worktrees = dispatcher_worktree_lines();
    let mut attempts = Vec::with_capacity(ledger.attempts.len());
    for a in &ledger.attempts {
        let slot = format!("T{}-a{}", a.ticket, a.attempt_no);
        let full = log_read_transcript(&state, a);
        let (tail, truncated) = log_tail(&full, DISPATCHER_LOG_TAIL);
        attempts.push(DispatcherAttemptView {
            ticket: a.ticket,
            attempt_no: a.attempt_no,
            slot,
            status: a.status.clone(),
            summary: log_summary(a),
            transcript_tail: tail,
            truncated,
            worktree: a.worktree.clone(),
            branch: a.branch.clone(),
            started: a.started_at.clone(),
            finished: a.finished_at.clone(),
        });
    }
    let max_concurrent = dispatch_max_concurrent();
    DispatcherData {
        attempts,
        stopped,
        worktrees,
        max_concurrent,
        concurrency_source: concurrency_source(&state).to_string(),
        tasks: live_task_graph_views(&ledger),
    }
}

/// Fragment HTML for the live screen (the polling unit). Pure over data
/// so tests assert markers without a server.
pub fn dispatcher_fragment_html(data: &DispatcherData) -> String {
    let mut html = String::new();
    html.push_str("<section data-dispatch>");
    if data.stopped {
        html.push_str("<p data-stop=\"halted\">STOP: dispatch loop is halted (STOP file present). Resume to let the loop schedule again.</p>");
    } else {
        html.push_str("<p data-stop=\"running\">STOP: dispatch loop running (no STOP file).</p>");
    }
    html.push_str("<div data-stop-controls><form method=\"post\" action=\"/dispatch/stop\" data-stop-form><button type=\"submit\">STOP the loop</button></form>");
    html.push_str("<form method=\"post\" action=\"/dispatch/resume\" data-resume-form><button type=\"submit\">Resume the loop</button></form></div>");
    html.push_str(&format!(
        "<p data-cli>Matches <code>factory dispatch status</code> + <code>factory dispatch graph</code> + <code>factory log &lt;ticket&gt; --tail</code> + <code>git worktree list</code>. Brake: <code>factory dispatch stop</code> / <code>factory dispatch resume</code>. Slots: up to {} concurrent.</p>",
        data.max_concurrent
    ));
    // Worker-pool control (ticket #92): the same setting the CLI flag
    // carries, with the same bounds and default. A change applies from
    // the next pass with no restart.
    html.push_str(&format!(
        "<section data-concurrency><p data-concurrency-level=\"{}\">Worker slots: {} concurrent (bounds {}-{}`).</p>\
        <p data-concurrency-source>Source: {}.</p>\
        <form method=\"post\" action=\"/dispatch/concurrency\" data-concurrency-form>\
        <label for=\"concurrency-level\">Worker slots ({}-{})</label>\
        <input id=\"concurrency-level\" name=\"level\" value=\"{}\">\
        <button type=\"submit\">Set worker slots</button></form></section>",
        data.max_concurrent,
        data.max_concurrent,
        CONCURRENCY_MIN,
        CONCURRENCY_MAX,
        escape_html(&data.concurrency_source),
        CONCURRENCY_MIN,
        CONCURRENCY_MAX,
        data.max_concurrent,
    ));
    if data.attempts.is_empty() {
        html.push_str(&format!(
            "<section data-attempts-empty><p>{}</p></section>",
            dispatcher_empty_sentence()
        ));
    } else {
        html.push_str("<section data-attempts>");
        for a in &data.attempts {
            html.push_str(&format!(
                "<article data-attempt=\"{}\" data-slot=\"{}\" data-ticket=\"{}\" data-status=\"{}\"><h3>#{ticket} attempt {n} ({slot}) \u{2014} {status}</h3><p data-summary>{summary}</p>",
                escape_html(&a.slot),
                escape_html(&a.slot),
                a.ticket,
                escape_html(&a.status),
                ticket = a.ticket,
                n = a.attempt_no,
                slot = escape_html(&a.slot),
                status = escape_html(&a.status),
                summary = escape_html(&a.summary),
            ));
            if !a.branch.is_empty() || !a.worktree.is_empty() {
                html.push_str(&format!(
                    "<p data-where>Branch <code>{}</code> at <code>{}</code>. Tail: <code>factory log {} --tail {}</code>.</p>",
                    escape_html(&a.branch),
                    escape_html(&a.worktree),
                    a.ticket,
                    DISPATCHER_LOG_TAIL,
                ));
            }
            if a.transcript_tail.is_empty() {
                html.push_str(&format!(
                    "<p data-no-transcript>{}</p>",
                    dispatcher_no_transcript_sentence()
                ));
            } else {
                if a.truncated {
                    html.push_str(&format!(
                        "<p data-truncated>(showing last {} lines)</p>",
                        DISPATCHER_LOG_TAIL
                    ));
                }
                html.push_str(&format!(
                    "<pre data-log-tail>{}</pre>",
                    escape_html(&a.transcript_tail)
                ));
            }
            html.push_str("</article>");
        }
        html.push_str("</section>");
    }
    html.push_str(&task_graph_fragment_html(&data.tasks));
    html.push_str("<section data-worktrees><h2>Worktrees</h2>");
    if data.worktrees.is_empty() {
        html.push_str(&format!(
            "<p data-no-worktrees>{}</p>",
            dispatcher_no_worktrees_sentence()
        ));
    } else {
        html.push_str("<ul>");
        for w in &data.worktrees {
            html.push_str(&format!("<li>{}</li>", escape_html(w)));
        }
        html.push_str("</ul>");
    }
    html.push_str("</section>");
    html.push_str("</section>");
    html
}

/// Calm missing-ticket fragment (Bea: a sentence, never a bare 500).
pub fn ticket_missing_fragment_html(raw: &str) -> String {
    format!(
        "<section data-ticket-missing><p>{}</p></section>",
        escape_html(&ticket_missing_sentence(raw))
    )
}

/// Full detail page: body plus attempt history with the polling hook that
/// refreshes only the fragment (no full reloads). Pure over the detail
/// for testing.
pub fn ticket_detail_page_html(detail: &TicketDetail) -> String {
    let fragment = ticket_detail_fragment_html(detail);
    let version = env!("CARGO_PKG_VERSION");
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Ticket #{} \u{2014} Factory</title><style>{}</style></head>\
<body><header class=\"site\"><h1>Ticket #{}</h1>\
<p>Body, attempts, and transcript tails. Matches <code>factory log {}</code>.</p>\
<p data-version>factory {version}</p></header>\
<main><div id=\"ticket\" data-ticket-fragment=\"/fragments/ticket/{}\" data-poll-ms=\"{}\" data-stream-scope=\"ticket\" data-stream-url=\"/streams/ticket/{}\" data-stream-silence-after-ms=\"{}\" data-stream-partial-ms=\"{}\">\
{fragment}</div>{}</main>\
<script>(function(){{var el=document.getElementById('ticket');if(!el)return;var url=el.getAttribute('data-ticket-fragment');var ms=parseInt(el.getAttribute('data-poll-ms')||'15000',10);\
setInterval(function(){{fetch(url).then(function(r){{return r.text();}}).then(function(h){{el.innerHTML=h;}}).catch(function(){{}});}},ms);}})();</script>\
</body></html>",
        detail.number, SITE_CSS,
        detail.number, detail.number, detail.number, BOARD_POLL_MS,
        detail.number, STREAM_SILENCE_AFTER_MS, STREAM_PARTIAL_MS,
        stream_viewer_html("ticket"),
    )
}

/// Calm missing-ticket page (404 body, still a sentence).
pub fn ticket_missing_page_html(raw: &str) -> String {
    let fragment = ticket_missing_fragment_html(raw);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Ticket not found \u{2014} Factory</title><style>{}</style></head>\
<body><header class=\"site\"><h1>Ticket not found</h1></header><main>{fragment}</main></body></html>",
        SITE_CSS,
    )
}

pub(crate) async fn ticket_page_handler(
    axum::extract::Path(raw): axum::extract::Path<String>,
) -> (axum::http::StatusCode, axum::response::Html<String>) {
    match parse_issue_number(&raw)
        .ok()
        .and_then(|n| ticket_detail(n, TICKET_DETAIL_TAIL))
    {
        Some(detail) => (
            axum::http::StatusCode::OK,
            axum::response::Html(ticket_detail_page_html(&detail)),
        ),
        None => (
            axum::http::StatusCode::NOT_FOUND,
            axum::response::Html(ticket_missing_page_html(&raw)),
        ),
    }
}

pub(crate) async fn ticket_fragment_handler(
    axum::extract::Path(raw): axum::extract::Path<String>,
) -> (axum::http::StatusCode, axum::response::Html<String>) {
    match parse_issue_number(&raw)
        .ok()
        .and_then(|n| ticket_detail(n, TICKET_DETAIL_TAIL))
    {
        Some(detail) => (
            axum::http::StatusCode::OK,
            axum::response::Html(ticket_detail_fragment_html(&detail)),
        ),
        None => (
            axum::http::StatusCode::NOT_FOUND,
            axum::response::Html(ticket_missing_fragment_html(&raw)),
        ),
    }
}

pub(crate) async fn ticket_api_handler(
    axum::extract::Path(raw): axum::extract::Path<String>,
) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
    match parse_issue_number(&raw)
        .ok()
        .and_then(|n| ticket_detail(n, TICKET_DETAIL_TAIL))
    {
        Some(detail) => (
            axum::http::StatusCode::OK,
            axum::Json(ticket_detail_json(&detail)),
        ),
        None => (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({"error": ticket_missing_sentence(&raw)})),
        ),
    }
}

/// Handler shape for UI tickets: board page + polling fragment + health,
/// plus the ticket detail slice (page + fragment + JSON). All GETs are
/// read-only observers (same contract as `status`/`log`).
/// Full dispatcher page: live fragment plus the polling hook that
/// refreshes only the fragment (no full reloads). Pure over data.
pub fn dispatcher_page_html(data: &DispatcherData) -> String {
    let fragment = dispatcher_fragment_html(data);
    let version = env!("CARGO_PKG_VERSION");
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Factory dispatcher</title><style>{}</style></head>\
<body><header class=\"site\"><h1>Factory dispatcher</h1>\
<p>The status/tail/worktree ritual as one live view, with the live task graph beside the slot lanes. Matches <code>factory dispatch status</code> + <code>factory dispatch graph</code> + <code>factory log &lt;ticket&gt; --tail</code>.</p>\
<nav><a href=\"/\">Board</a> | <a href=\"/dispatch\">Dispatcher live</a> | <a href=\"/git\">Git</a> | <a href=\"/files\">Files</a> | <a href=\"/train\">Train review</a></nav>\
<p data-version>factory {version}</p></header>\
<main><div id=\"dispatch\" data-dispatch-fragment=\"/fragments/dispatch\" data-poll-ms=\"{}\" data-stream-scope=\"dispatcher-live\" data-stream-url=\"/streams/dispatch\" data-stream-silence-after-ms=\"{}\" data-stream-partial-ms=\"{}\">\
{fragment}</div>{}</main>\
<script>(function(){{var el=document.getElementById('dispatch');if(!el)return;var url=el.getAttribute('data-dispatch-fragment');var ms=parseInt(el.getAttribute('data-poll-ms')||'3000',10);\
setInterval(function(){{fetch(url).then(function(r){{return r.text();}}).then(function(h){{el.innerHTML=h;}}).catch(function(){{}});}},ms);}})();</script>\
</body></html>",
        SITE_CSS,
        DISPATCHER_POLL_MS,
        STREAM_SILENCE_AFTER_MS,
        STREAM_PARTIAL_MS,
        stream_viewer_html("dispatch"),
    )
}

/// GET /dispatch: the live screen. Read-only observer.
pub async fn dispatcher_page_handler() -> axum::response::Html<String> {
    axum::response::Html(dispatcher_page_html(&dispatcher_data()))
}

/// GET /fragments/dispatch: the polling unit. Read-only observer.
pub async fn dispatcher_fragment_handler() -> axum::response::Html<String> {
    axum::response::Html(dispatcher_fragment_html(&dispatcher_data()))
}

/// POST /dispatch/stop: halt the loop through the loop controls (the
/// same `cmd_dispatch_stop` the CLI calls), then back to the screen.
pub async fn dispatcher_stop_handler() -> axum::response::Redirect {
    let _ = cmd_dispatch_stop(false);
    axum::response::Redirect::to("/dispatch")
}

/// POST /dispatch/resume: restart the loop through the loop controls
/// (the same `cmd_dispatch_resume` the CLI calls), then back.
pub async fn dispatcher_resume_handler() -> axum::response::Redirect {
    let _ = cmd_dispatch_resume(false);
    axum::response::Redirect::to("/dispatch")
}

/// Worker-slot form for POST /dispatch/concurrency (one field: the new
/// level as text, so out-of-bounds input fails calmly instead of 400ing
/// on an empty body).
#[derive(Debug, serde::Deserialize)]
pub struct ConcurrencyForm {
    pub level: String,
}

/// POST /dispatch/concurrency: persist the operator's level through the
/// same bounds the CLI enforces, then back to the screen. The next pass
/// reads it with no restart. Out-of-bounds input is refused with the
/// bounds named and nothing written.
pub async fn dispatcher_concurrency_handler(
    axum::Form(form): axum::Form<ConcurrencyForm>,
) -> Result<axum::response::Redirect, (axum::http::StatusCode, String)> {
    match set_concurrency_level(&dispatch_state_dir(), form.level.trim()) {
        Ok(_) => Ok(axum::response::Redirect::to("/dispatch")),
        Err(e) => Err((axum::http::StatusCode::UNPROCESSABLE_ENTITY, e)),
    }
}
