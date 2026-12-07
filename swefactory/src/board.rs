//! The local web board: issue-to-column model, page/fragment rendering, and its handlers.

use super::*;

// --- web board (ticket #29, spec #27) ------------------------------------
//
// `factory ui` (alias `factory serve`) serves Bea's home: issues as
// cards in columns, polling fragments, calm empty states. Same-binary
// Axum, server-rendered Askama HTML, no JS build, no websockets.
//
// Data flows read-only through the existing seams: `gh issue list` via
// `run_gh_output` (overridable with FACTORY_GH_BIN), the dispatch ledger
// via `dispatch_state_dir` (overridable with FACTORY_STATE_DIR), and
// `git log --grep` via `run_git` (overridable with FACTORY_GIT_BIN).
// Rendering is pure over `BoardIssue` fixtures so endpoint tests never
// need the network.

/// One open issue as the board sees it (labels drive the column).
#[derive(Debug, Clone, PartialEq)]
pub struct BoardIssue {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub state: String,
}

/// One rendered card: status, cost, and what changed in plain words.
/// `terminal` names the persistent terminal running this ticket, if any
/// (ticket #127); the fragment renders it as an attach command.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardCard {
    pub number: u64,
    pub title: String,
    pub status_text: String,
    pub cost_text: String,
    pub changed_text: String,
    pub labels: Vec<String>,
    pub terminal: String,
}

/// One board column: a label-mapped lane of cards.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardColumn {
    pub id: &'static str,
    pub title: &'static str,
    pub cards: Vec<BoardCard>,
}

/// Fixed column order (Bea's reading order): needs-you first, done last.
/// (id, title) pairs; `board_column_for_labels` maps labels into them.
pub const BOARD_COLUMNS: &[(&str, &str)] = &[
    ("needs-you", "Needs you"),
    ("ready", "Ready to build"),
    ("running", "Being built"),
    ("review", "In review"),
    ("done", "Done"),
    ("open", "New work"),
];

/// Poll interval for the board fragment (spec: board ~15s).
pub const BOARD_POLL_MS: u64 = 15_000;

pub(crate) fn has_label(labels: &[String], name: &str) -> bool {
    labels.iter().any(|l| l.eq_ignore_ascii_case(name))
}

/// Map issue labels to a column (id, title). First match wins in Bea
/// priority order: blocked/needs-* → ready → running → review →
/// accepted/integrated → fallback open. Pure: unit-tested without `gh`.
pub fn board_column_for_labels(labels: &[String]) -> (&'static str, &'static str) {
    if has_label(labels, "blocked")
        || has_label(labels, "needs-info")
        || has_label(labels, "needs-you")
    {
        return ("needs-you", "Needs you");
    }
    if has_label(labels, "review") {
        return ("review", "In review");
    }
    if has_label(labels, "running") {
        return ("running", "Being built");
    }
    if has_label(labels, "ready") {
        return ("ready", "Ready to build");
    }
    if has_label(labels, "accepted") || has_label(labels, "integrated") {
        return ("done", "Done");
    }
    ("open", "New work")
}

/// Bea-readable status for one card. The optional attempt status is the
/// dispatcher's latest word for the ticket (e.g. `impl_running`); labels
/// alone still read as a sentence when there is no attempt yet.
pub fn board_status_text(labels: &[String], attempt: Option<&str>) -> String {
    let (id, _) = board_column_for_labels(labels);
    let base = match id {
        "needs-you" => "Waiting on you \u{2014} a question needs your answer.",
        "ready" => "Ready to build.",
        "running" => "Being built now.",
        "review" => "In review \u{2014} automation is checking the work.",
        "done" => "Done \u{2014} accepted.",
        _ => "New \u{2014} waiting to be picked up.",
    };
    match attempt {
        None => base.to_string(),
        Some(s) => match s {
            "impl_running" => format!("{base} An implement attempt is running."),
            "review_running" => format!("{base} A review attempt is running."),
            "impl_failed" => format!("{base} The last attempt failed during implement."),
            "review_failed" => format!("{base} The reviewer asked for changes."),
            "review_done" | "impl_done" => {
                format!("{base} The last attempt finished: {s}.")
            }
            other if other.ends_with("_interrupted") => {
                format!("{base} The last attempt was paused and can resume.")
            }
            other => format!("{base} Last attempt: {other}."),
        },
    }
}

/// Bea-readable cost for one card: the first `Cost:` line in the body, or
/// a calm sentence when the issue names no cost.
pub fn board_cost_text(body: &str) -> String {
    for line in body.lines() {
        let t = line.trim();
        if t.len() > 5 && t[..5].eq_ignore_ascii_case("cost:") {
            let value = t[5..].trim();
            if !value.is_empty() {
                return format!("Cost: {value}");
            }
        }
    }
    "Cost not estimated yet.".to_string()
}

/// Bea-readable what-changed for one card: the newest `git log` hit that
/// mentions the ticket, or a calm sentence when nothing landed yet.
pub fn board_changed_text(hits: &[String]) -> String {
    match hits.iter().find(|h| !h.trim().is_empty()) {
        Some(h) => format!("What changed: {}", h.trim()),
        None => "No changes recorded yet.".to_string(),
    }
}

/// Group issues into the fixed column order. `attempts` maps ticket →
/// latest attempt status; `changes` maps ticket → `git log` hit lines;
/// `terminals` maps ticket → latest persistent-terminal address.
/// Pure over fixtures: the seam endpoint tests assert.
pub fn board_issues_to_columns(
    issues: &[BoardIssue],
    attempts: &std::collections::HashMap<u64, String>,
    changes: &std::collections::HashMap<u64, Vec<String>>,
    terminals: &std::collections::HashMap<u64, String>,
) -> Vec<BoardColumn> {
    let mut cols: Vec<BoardColumn> = BOARD_COLUMNS
        .iter()
        .map(|(id, title)| BoardColumn {
            id,
            title,
            cards: Vec::new(),
        })
        .collect();
    for issue in issues {
        let (id, _) = board_column_for_labels(&issue.labels);
        let empty: Vec<String> = Vec::new();
        let hits = changes.get(&issue.number).unwrap_or(&empty);
        let status = attempts.get(&issue.number).map(|s| s.as_str());
        let terminal = terminals.get(&issue.number).cloned().unwrap_or_default();
        let terminal = if status.is_some_and(attempt_may_be_live) {
            terminal
        } else {
            String::new()
        };
        let card = BoardCard {
            number: issue.number,
            title: issue.title.clone(),
            status_text: board_status_text(&issue.labels, status),
            cost_text: board_cost_text(&issue.body),
            changed_text: board_changed_text(hits),
            labels: issue.labels.clone(),
            terminal,
        };
        if let Some(col) = cols.iter_mut().find(|c| c.id == id) {
            col.cards.push(card);
        }
    }
    cols
}

/// Calm sentence for a fully empty board (Bea: ready, not broken).
pub fn board_empty_sentence() -> &'static str {
    "No work is waiting \u{2014} your board is clear and ready for the next idea."
}

/// Calm sentence for an empty column.
pub fn board_column_empty_sentence() -> &'static str {
    "Nothing here right now."
}

pub(crate) fn gh_labels(value: &serde_json::Value) -> Vec<String> {
    match value.get("labels") {
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|l| match l {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Object(m) => m
                    .get("name")
                    .and_then(|n| n.as_str())
                    .map(|s| s.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Read-only issue fetch: open issues with labels + bodies. On any `gh`
/// failure returns empty (the board renders its calm empty state, never
/// a 500 for a missing CLI). No writes, no side effects.
pub fn fetch_board_issues() -> Vec<BoardIssue> {
    let out = match run_gh_output(&[
        "issue",
        "list",
        "--state",
        "open",
        "--limit",
        "50",
        "--json",
        "number,title,body,labels,state",
    ]) {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => return Vec::new(),
    };
    let items: Vec<serde_json::Value> = match serde_json::from_str(&out) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    items
        .iter()
        .map(|v| BoardIssue {
            number: v.get("number").and_then(|n| n.as_u64()).unwrap_or(0),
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
            labels: gh_labels(v),
            state: v
                .get("state")
                .and_then(|s| s.as_str())
                .unwrap_or("open")
                .to_string(),
        })
        .filter(|i| i.number != 0)
        .collect()
}

/// Read-only: latest attempt status per ticket from the dispatch ledger.
/// Missing/unreadable ledger reads as no attempts (empty board lanes).
pub fn board_attempt_status() -> std::collections::HashMap<u64, String> {
    let state = dispatch_state_dir();
    let ledger = load_ledger(&state);
    let mut map = std::collections::HashMap::new();
    for a in &ledger.attempts {
        map.insert(a.ticket, a.status.clone());
    }
    map
}

/// Read-only: latest persistent-terminal address per ticket (ticket #127).
/// Only attempts that recorded a terminal contribute; an empty map reads
/// as no live terminals anywhere.
pub fn board_attempt_terminals() -> std::collections::HashMap<u64, String> {
    let state = dispatch_state_dir();
    let ledger = load_ledger(&state);
    let mut map = std::collections::HashMap::new();
    for a in &ledger.attempts {
        if !a.terminal.is_empty() {
            map.insert(a.ticket, a.terminal.clone());
        }
    }
    map
}

/// Read-only: newest `git log` lines mentioning `#<ticket>` (same seam
/// `reconcile` uses). Failures read as no changes.
pub fn board_changed_hits(ticket: u64) -> Vec<String> {
    let pattern = format!("#{ticket}");
    let base = drift_base();
    run_git(&["log", &base, "--oneline", "--grep", &pattern], None)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .take(3)
                .map(|l| l.to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Read-only board assembly: issues × attempts × git hits × terminals.
pub fn board_data() -> Vec<BoardColumn> {
    let issues = fetch_board_issues();
    let attempts = board_attempt_status();
    let terminals = board_attempt_terminals();
    let mut changes = std::collections::HashMap::new();
    for issue in &issues {
        changes.insert(issue.number, board_changed_hits(issue.number));
    }
    board_issues_to_columns(&issues, &attempts, &changes, &terminals)
}

pub(crate) fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Fragment HTML for the board columns (the polling unit). Pure over
/// columns so tests assert markers without a server.
pub fn board_fragment_html(columns: &[BoardColumn]) -> String {
    let total: usize = columns.iter().map(|c| c.cards.len()).sum();
    let mut html = String::new();
    if total == 0 {
        html.push_str(&format!(
            "<section data-board-empty><p>{}</p></section>",
            board_empty_sentence()
        ));
    }
    html.push_str("<section data-board-columns>");
    for col in columns {
        html.push_str(&format!(
            "<section data-column=\"{}\"><h2>{} ({})</h2>",
            col.id,
            col.title,
            col.cards.len()
        ));
        if col.cards.is_empty() {
            html.push_str(&format!(
                "<p data-empty-column>{}</p>",
                board_column_empty_sentence()
            ));
        }
        for card in &col.cards {
            let terminal_html = if card.terminal.is_empty() {
                String::new()
            } else {
                format!(
                    "<p data-terminal>Live terminal: <code>hc attach {}</code></p>",
                    escape_html(&card.terminal)
                )
            };
            html.push_str(&format!(
                "<article data-card=\"{}\" data-column=\"{}\"><h3>#{} {}</h3><p data-status>{}</p><p data-cost>{}</p><p data-changed>{}</p>{}<a data-detail-link href=\"/tickets/{}\">Open detail</a></article>",
                card.number,
                col.id,
                card.number,
                escape_html(&card.title),
                escape_html(&card.status_text),
                escape_html(&card.cost_text),
                escape_html(&card.changed_text),
                terminal_html,
                card.number,
            ));
        }
        html.push_str("</section>");
    }
    html.push_str("</section>");
    html
}

#[derive(Template)]
#[template(source = "<main><p>factory {{ version }} ok</p></main>", ext = "html")]
pub(crate) struct HealthTemplate<'a> {
    pub(crate) version: &'a str,
}

/// Handler-shaped health fragment: proves Askama renders in-process.
pub fn web_health_response() -> String {
    HealthTemplate {
        version: env!("CARGO_PKG_VERSION"),
    }
    .render()
    .expect("health template renders")
}

/// Board stylesheet (spec #27 Bea-first): hand-written embedded CSS — the
/// binary is hermetic, so no frameworks and no external fonts. Trello-style
/// lanes: horizontal strip, fixed-width lanes with their own vertical
/// scroll. Selectors hook the same `data-*` attributes the tests pin.
pub(crate) const SITE_CSS: &str = "*{box-sizing:border-box}body{margin:0;background:#faf8f4;color:#2b2721;font-family:-apple-system,BlinkMacSystemFont,\"Segoe UI\",Roboto,Helvetica,Arial,sans-serif;line-height:1.45}\n\
header.site{padding:20px 28px 12px;border-bottom:1px solid #e5e1d8}\n\
header.site h1{margin:0;font-size:22px;letter-spacing:-.01em}\n\
header.site p{margin:4px 0;color:#6b655a;font-size:14px}\n\
header.site nav{margin-top:10px;font-size:14px}\n\
header.site nav a{color:#3b6fd4;text-decoration:none;margin-right:4px}\n\
header.site nav a:hover{text-decoration:underline}\n\
main{padding:20px 28px 96px;max-width:1280px}\n\
code{background:#f1ede4;border-radius:4px;padding:1px 6px;font-size:.92em}\n\
pre{background:#232228;color:#e8e6e1;border-radius:10px;padding:14px 16px;overflow-x:auto;font-size:12.5px;line-height:1.5;max-width:100%}\n\
table{border-collapse:collapse;font-size:14px}\n\
th{text-align:left;font-size:11px;text-transform:uppercase;letter-spacing:.08em;color:#6b655a;padding:8px 10px;border-bottom:2px solid #e5e1d8}\n\
td{padding:8px 10px;border-bottom:1px solid #ece7db;vertical-align:top}\n\
button,input[type=submit]{font:inherit;font-weight:600;border:1px solid #d8d2c4;background:#fff;color:#2b2721;border-radius:999px;padding:8px 18px;cursor:pointer}\n\
button:hover,input[type=submit]:hover{background:#f1ede4}\n\
input[type=text],input:not([type]),textarea,select{font:inherit;border:1px solid #d8d2c4;border-radius:8px;padding:8px 12px;background:#fff;color:#2b2721;max-width:100%}\n\
form{margin:12px 0}\n\
label{display:block;font-size:13px;font-weight:600;margin:10px 0 4px;color:#4a4438}\n\
details{margin:12px 0}\n\
summary{cursor:pointer;color:#4a4438;font-weight:600}\n\
[data-board-columns]{display:flex;gap:16px;overflow-x:auto;padding-bottom:16px;scroll-snap-type:x proximity}\n\
[data-column]{flex:1 0 220px;max-width:340px;scroll-snap-align:start;max-height:calc(100vh - 240px);overflow-y:auto;background:#fff;border:1px solid #e5e1d8;border-radius:12px;padding:12px;margin:0}\n\
[data-column]>h2{margin:0 0 10px;font-size:13px;text-transform:uppercase;letter-spacing:.06em;color:#6b655a}\n\
[data-card]{background:#fffdf8;border:1px solid #e5e1d8;border-left:4px solid #b9b2a4;border-radius:8px;padding:10px 12px;margin:0 0 10px}\n\
[data-column=\"needs-you\"] [data-card]{border-left-color:#c2410c}\n\
[data-column=\"review\"] [data-card]{border-left-color:#6d5bd0}\n\
[data-column=\"done\"] [data-card]{border-left-color:#4d7c0f}\n\
[data-column=\"running\"] [data-card]{border-left-color:#0284c7}\n\
[data-card] h3{margin:0 0 6px;font-size:15px}\n\
[data-card] [data-status]{display:inline-block;margin:0 0 6px;font-size:12px;font-weight:600;background:#f1ede4;border-radius:10px;padding:3px 10px;color:#4a4438}\n\
[data-card] [data-cost],[data-card] [data-changed]{margin:2px 0;font-size:13px;color:#6b655a}\n\
[data-card] [data-detail-link]{display:inline-block;margin-top:8px;font-size:13px;font-weight:600;color:#3b6fd4;text-decoration:none}\n\
[data-empty-column],[data-board-empty] p,[data-attempts-empty] p,[data-git-empty] p,[data-empty-tree],[data-no-train] p,[data-onboard-empty]{color:#8a8378;font-size:14px;font-style:italic}\n\
[data-ticket]>h2{margin-top:0}\n\
[data-ticket-body]{background:#fff;border:1px solid #e5e1d8;border-radius:12px;padding:14px 18px;max-width:860px}\n\
ol[data-attempts]{list-style:none;margin:16px 0 0;padding:0;max-width:960px}\n\
li[data-attempt]{border-left:3px solid #d8d2c4;padding:0 0 4px 16px;margin:0 0 16px}\n\
li[data-attempt] [data-summary]{font-weight:600;margin:0 0 8px}\n\
[data-truncated]{font-size:13px;color:#8a8378}\n\
[data-attempt]{background:#fff;border:1px solid #e5e1d8;border-radius:12px;padding:12px 16px;margin:0 0 12px;max-width:960px}\n\
[data-attempt]>h3{margin:0 0 8px;font-size:15px}\n\
[data-attempt][data-status*=\"fail\"]{border-left:4px solid #b91c1c}\n\
[data-attempt][data-status*=\"accept\"],[data-attempt][data-status*=\"done\"]{border-left:4px solid #4d7c0f}\n\
[data-stop-controls]{display:flex;gap:10px}\n\
[data-stop-controls] form{margin:0}\n\
[data-stop=\"halted\"]{background:#fef2f2;border:1px solid #fecaca;border-radius:10px;padding:10px 14px;max-width:960px}\n\
[data-stop=\"running\"]{color:#4d7c0f}\n\
[data-where]{font-size:13px;color:#6b655a}\n\
[data-worktrees]{margin-top:20px;max-width:960px}\n\
[data-worktrees] ul{list-style:none;padding:0}\n\
[data-worktrees] li{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12.5px;background:#fff;border:1px solid #e5e1d8;border-radius:8px;padding:6px 10px;margin:0 0 6px;overflow-x:auto;white-space:nowrap}\n\
[data-git-log],[data-branches]{max-width:960px}\n\
[data-commit],[data-branch]{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12.5px;background:#fff;border:1px solid #e5e1d8;border-radius:8px;padding:6px 10px;margin:0 0 6px;overflow-x:auto;white-space:nowrap}\n\
[data-file-view] pre{max-width:1100px}\n\
[data-diff]{max-width:1100px}\n\
[data-member]{background:#fff;border:1px solid #e5e1d8;border-radius:10px;padding:10px 14px;margin:0 0 10px;max-width:960px}\n\
[data-member-verdict]{display:inline-block;font-size:12px;font-weight:700;border-radius:999px;padding:2px 10px;background:#f1ede4}\n\
[data-member-verdict*=\"accept\"]{background:#dcfce7;color:#365314}\n\
[data-done-feed]{margin-top:16px}\n\
[data-done-feed] summary{cursor:pointer;color:#6b655a;font-size:14px}\n\
\n";
/// Live-stream upgrade for one fragment container (ticket #84, spec
/// #66): the container names its scope stream plus the documented
/// silence bound, and the hidden banner carries calm copy with one
/// re-attach action. The script is progressive enhancement only — each
/// page keeps its polling hook exactly as it is, so with streams
/// unreachable the views render and refresh identically.
pub(crate) fn stream_viewer_html(container_id: &str) -> String {
    format!(
        "<p data-stream-banner hidden>You're seeing the last update \u{2014} the live view disconnected. \
        <button type=\"button\" data-stream-reattach>Re-attach</button></p>\
        <script>(function(){{\
        var el=document.getElementById('{id}');\
        if(!el||!window.EventSource)return;\
        var url=el.getAttribute('data-stream-url');\
        var silence=parseInt(el.getAttribute('data-stream-silence-after-ms')||'{dflt}',10);\
        var banner=document.querySelector('[data-stream-banner]');\
        var btn=document.querySelector('[data-stream-reattach]');\
        var es=null,timer=null;\
        function show(){{if(banner)banner.hidden=false;}}\
        function hide(){{if(banner)banner.hidden=true;}}\
        function stop(){{if(es){{try{{es.close();}}catch(_e){{}}es=null;}}if(timer){{clearTimeout(timer);timer=null;}}}}\
        function arm(){{if(timer)clearTimeout(timer);timer=setTimeout(function(){{stop();show();}},silence);}}\
        function apply(data){{try{{var p=JSON.parse(data);if(p&&p.html!==undefined)el.innerHTML=p.html;}}catch(_e){{}}arm();}}\
        function attach(){{stop();hide();try{{es=new EventSource(url);}}catch(_e){{return;}}\
        es.addEventListener('hello',function(e){{try{{var h=JSON.parse(e.data);if(h&&h.silence_after_ms)silence=parseInt(h.silence_after_ms,10);}}catch(_e){{}}arm();}});\
        es.addEventListener('snapshot',function(e){{apply(e.data);}});\
        es.addEventListener('delta',function(e){{apply(e.data);}});\
        es.addEventListener('reattach',function(e){{stop();show();}});}}\
        if(btn)btn.addEventListener('click',function(){{attach();}});\
        attach();}})();</script>",
        id = container_id,
        dflt = STREAM_SILENCE_AFTER_MS,
    )
}

/// Full board page: columns plus the polling hook that refreshes only
/// the fragment (no full reloads). Pure over columns for testing.
pub fn board_page_html(columns: &[BoardColumn]) -> String {
    let fragment = board_fragment_html(columns);
    let version = env!("CARGO_PKG_VERSION");
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
    <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
    <title>Factory board</title><style>{}</style></head>\
    <body><header class=\"site\"><h1>Factory board</h1>\
    <p>Bea's home for the work being built. Matches <code>factory status</code> + <code>factory log</code>.</p>\
    <nav><a href=\"/\">Board</a> | <a href=\"/dispatch\">Dispatcher live</a> | <a href=\"/git\">Git</a> | <a href=\"/files\">Files</a> | <a href=\"/train\">Train review</a></nav>\
    <p data-version>factory {version}</p></header>\
    <main><div id=\"board\" data-board-fragment=\"/fragments/board\" data-poll-ms=\"{}\" data-stream-scope=\"board\" data-stream-url=\"/streams/board\" data-stream-silence-after-ms=\"{}\" data-stream-partial-ms=\"{}\">\
    {fragment}</div>{}</main>\
    <script>(function(){{var el=document.getElementById('board');if(!el)return;var url=el.getAttribute('data-board-fragment');var ms=parseInt(el.getAttribute('data-poll-ms')||'15000',10);\
    setInterval(function(){{fetch(url).then(function(r){{return r.text();}}).then(function(h){{el.innerHTML=h;}}).catch(function(){{}});}},ms);}})();</script>\
    </body></html>",
        SITE_CSS,
        BOARD_POLL_MS,
        STREAM_SILENCE_AFTER_MS,
        STREAM_PARTIAL_MS,
        stream_viewer_html("board"),
    )
}

/// "Start here" banner for a folder that is not a factory project yet:
/// the web UI is the front door, so the board points at onboarding
/// instead of sitting empty. Empty when the project is initialised.
pub fn start_here_banner_html(initialized: bool) -> String {
    if initialized {
        return String::new();
    }
    "<p data-start-here style=\"background:#fff7e6;border:1px solid #e5c98a;border-radius:10px;padding:12px 16px\">\
     <strong>This folder is not a factory project yet.</strong> \
     <a href=\"/onboard\">Start here: set it up</a> \
     (or run <code>factory init</code> in a terminal).</p>"
        .to_string()
}

/// Board page with the start-here banner when the project is not seeded.
pub fn board_page_html_for(columns: &[BoardColumn], initialized: bool) -> String {
    let page = board_page_html(columns);
    let banner = start_here_banner_html(initialized);
    if banner.is_empty() {
        return page;
    }
    page.replacen("<main>", &format!("<main>{banner}"), 1)
}

pub(crate) async fn board_page_handler() -> axum::response::Html<String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    axum::response::Html(board_page_html_for(
        &board_data(),
        project_initialized(&cwd),
    ))
}

pub(crate) async fn board_fragment_handler() -> axum::response::Html<String> {
    axum::response::Html(board_fragment_html(&board_data()))
}
