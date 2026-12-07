//! Live event streams (SSE) with shared render loops and per-viewer change detection.

use super::*;

// --- live event streams (ticket #83, spec #66) ---------------------------------
//
// Read-only Server-Sent Events on the existing serve surface; polling is
// untouched (every polling fragment keeps serving byte-identical
// bytes with streams on or off). One connection serves one scope in v1:
// `board`, `ticket`, or `dispatcher-live` — each pushing exactly the facts
// the matching polling view already shows, as whole-fragment snapshots
// and whole-fragment deltas. No new facts, no mutations, no auth change,
// no bind change (loopback by default, `--allow-remote` as before).
//
// Wire order per connection: `hello` (contract version, scope, server
// time, plus the live rules: keepalive, silence bound, buffer bound,
// partial-output bound) then one `snapshot` (current fragment bytes)
// then `commit` + `delta` pairs only when the fragment bytes move: one
// compact commit entry beside each full-state delta, so a consumer that
// never wants full state still learns what moved. Plus SSE keepalive
// comments at the documented interval. Reconnects start from a fresh snapshot and are
// never a replay (the middle is simply missed; `status`/`log` stay the
// record). A connection that delivers no bytes for `silence_after_ms`
// counts as dead: the viewer says so and offers one re-attach action.
// A viewer with `buffer_bound` deltas still queued is disconnected with
// a terminal `reattach` instruction instead of buffering forever. A
// client that sends `?version=` older or newer than
// `STREAM_CONTRACT_VERSION` gets a loud 400 instead of a stream, so
// mismatched viewers fail at hello instead of rendering garbage.
//
// Consumers converge within `STREAM_KEEPALIVE_MS`: the change-detection
// tick runs at a fifth of the keepalive (clamped to 25ms..=1s), so two
// viewers attached to one scope read identical bytes no later than the
// keepalive beat after a move. `FACTORY_STREAM_KEEPALIVE_MS` overrides
// the interval (the hermetic suite shortens it; unset reads as default).

/// Stream contract version named in every hello. Additive changes ride
/// the same version; anything breaking advances this and old viewers
/// fail loudly at hello (spec #66 testing decision).
pub const STREAM_CONTRACT_VERSION: u64 = 1;

/// Documented keepalive interval (ms): a quiet connection past this is
/// the most staleness two viewers can disagree by, and the beat the
/// suite shortens via `FACTORY_STREAM_KEEPALIVE_MS`. Matches the board
/// poll beat (~15s) so streams feel like the views they mirror.
pub const STREAM_KEEPALIVE_MS: u64 = 15_000;

/// Effective keepalive interval (ms): the env override when it parses,
/// the documented default otherwise. Read-only.
pub fn stream_keepalive_ms() -> u64 {
    std::env::var("FACTORY_STREAM_KEEPALIVE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(STREAM_KEEPALIVE_MS)
}

/// Documented silence bound (ms): a connection that delivers no bytes
/// (not even a keepalive comment) for this long counts as dead; the
/// viewer says so and offers one re-attach action. Three quiet
/// keepalives: long enough that one missed beat never reads as death,
/// short enough that a half-open socket never pretends to be live.
/// The suite shortens it via `FACTORY_STREAM_SILENCE_AFTER_MS`.
pub const STREAM_SILENCE_AFTER_MS: u64 = 3 * STREAM_KEEPALIVE_MS;

/// Effective silence bound (ms): the env override when it parses,
/// the documented default otherwise. Read-only.
pub fn stream_silence_after_ms() -> u64 {
    std::env::var("FACTORY_STREAM_SILENCE_AFTER_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(STREAM_SILENCE_AFTER_MS)
}

/// Documented partial-output interval (ms): running tool output
/// (attempt transcript tails) becomes visible within this bound while
/// the call is still going. Sub-second by design: a long run must read
/// as watchable, not stalled. The transcript-bearing scopes
/// (dispatcher-live, ticket) check for output at this cadence even when
/// the keepalive is long; the suite shortens it further via
/// `FACTORY_STREAM_PARTIAL_MS`.
pub const STREAM_PARTIAL_MS: u64 = 500;

/// Effective partial-output interval (ms): the env override when it
/// parses, the documented default otherwise. Read-only.
pub fn stream_partial_ms() -> u64 {
    std::env::var("FACTORY_STREAM_PARTIAL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(STREAM_PARTIAL_MS)
}

/// Documented per-connection buffer bound (events): the most deltas the
/// server will hold for one slow viewer. Past it the viewer is
/// disconnected with a re-attach instruction instead of buffering
/// forever — the backlog is dropped because every delta already carries
/// whole-fragment state, so the next attach lands current anyway. The
/// suite tightens it via `FACTORY_STREAM_BUFFER_BOUND`.
pub const STREAM_BUFFER_BOUND: usize = 16;

/// Effective buffer bound (events): the env override when it parses,
/// the documented default otherwise. Read-only. Clamped so hello,
/// snapshot, and at least one delta always fit before backpressure.
pub fn stream_buffer_bound() -> usize {
    std::env::var("FACTORY_STREAM_BUFFER_BOUND")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .map(|v| v.clamp(2, 1024))
        .unwrap_or(STREAM_BUFFER_BOUND)
}
/// Change-detection tick (ms): a fifth of the keepalive, clamped so
/// slow defaults stay cheap and short test beats stay responsive.
pub(crate) fn stream_tick_ms(keepalive_ms: u64) -> u64 {
    (keepalive_ms / 5).clamp(25, 1_000)
}

/// Server time for the hello payload: unix epoch seconds. Read-only.
pub(crate) fn stream_server_time_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Hello payload: contract version, scope, server time, and the live
/// rules (effective keepalive, silence bound, buffer bound) so the
/// viewer reads the-documented behavior from the wire. The ticket scope
/// also names its ticket number. Pure over inputs except the effective
/// rule values, which read the process env like the handlers do.
pub fn stream_hello_json(scope: &str, ticket: Option<u64>) -> serde_json::Value {
    let mut hello = serde_json::json!({
        "version": STREAM_CONTRACT_VERSION,
        "scope": scope,
        "server_time": stream_server_time_secs(),
        "keepalive_ms": stream_keepalive_ms(),
        "silence_after_ms": stream_silence_after_ms(),
        "buffer_bound": stream_buffer_bound(),
        "partial_ms": stream_partial_ms(),
    });
    if let Some(n) = ticket {
        hello["ticket"] = serde_json::Value::from(n);
    }
    hello
}

/// Compact commit entry for one emitted change (ticket #74): scope,
/// per-connection sequence, content hash of the new state, server time,
/// and the human entries describing what moved. The ticket scope also
/// names its ticket. Pure over inputs except the server time.
pub(crate) fn stream_commit_json(
    scope: &StreamScope,
    seq: u64,
    commit_id: &str,
    changes: &[String],
) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "scope": scope.name(),
        "seq": seq,
        "commit": commit_id,
        "server_time": stream_server_time_secs(),
        "changes": changes,
    });
    if let Some(n) = scope.ticket() {
        entry["ticket"] = serde_json::Value::from(n);
    }
    entry
}

/// One per-scope stream source: the exact bytes the matching polling
/// fragment serves, re-read on every tick. Deltas compare these bytes,
/// so a stream can only ever push what polling already shows.
#[derive(Debug, Clone)]
pub(crate) enum StreamScope {
    Board,
    Ticket { number: u64, raw: String },
    DispatcherLive,
}

impl StreamScope {
    /// Scope name as the hello carries it (spec: board, ticket,
    /// dispatcher-live — one scope per connection in v1).
    pub(crate) fn name(&self) -> &'static str {
        match self {
            StreamScope::Board => "board",
            StreamScope::Ticket { .. } => "ticket",
            StreamScope::DispatcherLive => "dispatcher-live",
        }
    }

    /// Stream URL serving one scope (v1: one connection serves one scope).
    /// The re-attach instruction names this path as the way back.
    pub(crate) fn stream_path(&self) -> String {
        match self {
            StreamScope::Board => "/streams/board".to_string(),
            StreamScope::Ticket { number, .. } => format!("/streams/ticket/{number}"),
            StreamScope::DispatcherLive => "/streams/dispatch".to_string(),
        }
    }

    /// Ticket number for the hello payload (`None` off the ticket scope).
    pub(crate) fn ticket(&self) -> Option<u64> {
        match self {
            StreamScope::Ticket { number, .. } => Some(*number),
            _ => None,
        }
    }

    /// Change-detection tick for this scope (ms): a fifth of the
    /// keepalive, clamped so slow defaults stay cheap and short test
    /// beats stay responsive. Transcript-bearing scopes (dispatcher-live,
    /// ticket) additionally cap at the partial-output interval, so running
    /// output surfaces within the documented sub-second bound while the
    /// call is still going. Board cards only move on ledger commits, so
    /// the board keeps the keepalive-derived beat.
    pub(crate) fn tick_ms(&self, keepalive_ms: u64) -> u64 {
        let tick = stream_tick_ms(keepalive_ms);
        match self {
            StreamScope::Board => tick,
            StreamScope::Ticket { .. } | StreamScope::DispatcherLive => {
                tick.min(stream_partial_ms())
            }
        }
    }

    /// Current fragment bytes for this scope plus the compact commit
    /// state they derive from: one read of the polling seams renders the
    /// full html and distills the small JSON the `commit` entries carry.
    /// A stream can only ever push what polling already shows.
    pub(crate) fn snapshot(&self) -> (String, serde_json::Value) {
        match self {
            StreamScope::Board => {
                let data = board_data();
                let html = board_fragment_html(&data);
                (html, board_commit_state(&data))
            }
            StreamScope::Ticket { number, raw } => match ticket_detail(*number, TICKET_DETAIL_TAIL)
            {
                Some(detail) => {
                    let html = ticket_detail_fragment_html(&detail);
                    (html, ticket_commit_state(&detail))
                }
                None => (
                    ticket_missing_fragment_html(raw),
                    serde_json::json!({"missing": raw}),
                ),
            },
            StreamScope::DispatcherLive => {
                let data = dispatcher_data();
                let html = dispatcher_fragment_html(&data);
                (html, dispatcher_commit_state(&data))
            }
        }
    }

    /// One-line human entries describing what moved between two commit
    /// states of this scope. Pure over the states for testing; the
    /// producer calls it once per emitted change, so every `delta` rides
    /// with exactly one `commit` entry beside it.
    pub(crate) fn summarize_change(
        &self,
        old: &serde_json::Value,
        new: &serde_json::Value,
    ) -> Vec<String> {
        match self {
            StreamScope::Board => summarize_board_change(old, new),
            StreamScope::Ticket { .. } => summarize_ticket_change(old, new),
            StreamScope::DispatcherLive => summarize_dispatcher_change(old, new),
        }
    }
}

/// Compact commit feed (ticket #74, spec #66 follow-up): one `commit`
/// entry per emitted change, beside the full-state `snapshot`/`delta`
/// events on the same connection. A consumer that never wants full
/// state listens to `commit` entries only and still learns what moved:
/// scope, per-connection sequence, content hash of the new state, and
/// one-line human entries. Commit states distill the same polling-seam
/// read the html renders from, so the feed can only ever describe what
/// polling already shows. Pure builders and diffs over data/JSON so
/// tests pin them without a server.
///
/// Compact commit state for one board snapshot: per-card column plus
/// status text. Diffs key on issue number.
pub(crate) fn board_commit_state(columns: &[BoardColumn]) -> serde_json::Value {
    let cards: Vec<serde_json::Value> = columns
        .iter()
        .flat_map(|c| {
            c.cards.iter().map(|card| {
                serde_json::json!({
                    "column": c.id,
                    "number": card.number,
                    "title": card.title,
                    "status": card.status_text,
                })
            })
        })
        .collect();
    serde_json::json!({"cards": cards})
}

/// Compact commit state for one ticket snapshot: issue state plus per-
/// attempt status and transcript length. Diffs key on attempt number.
pub(crate) fn ticket_commit_state(detail: &TicketDetail) -> serde_json::Value {
    let attempts: Vec<serde_json::Value> = detail
        .attempts
        .iter()
        .map(|a| {
            serde_json::json!({
                "n": a.attempt_no,
                "status": a.status,
                "tail_lines": a.transcript.lines().count(),
            })
        })
        .collect();
    serde_json::json!({
        "ticket": detail.number,
        "state": detail.state,
        "title": detail.title,
        "attempts": attempts,
    })
}

/// Compact commit state for one dispatcher snapshot: STOP flag, per-slot
/// status plus transcript length, live task nodes, and worktrees. Diffs
/// key attempts on slot and tasks on node id.
pub(crate) fn dispatcher_commit_state(data: &DispatcherData) -> serde_json::Value {
    let attempts: Vec<serde_json::Value> = data
        .attempts
        .iter()
        .map(|a| {
            serde_json::json!({
                "slot": a.slot,
                "status": a.status,
                "tail_lines": a.transcript_tail.lines().count(),
            })
        })
        .collect();
    let tasks: Vec<serde_json::Value> = data
        .tasks
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "kind": t.kind,
                "status": t.status,
                "owner": t.owner,
            })
        })
        .collect();
    serde_json::json!({
        "stopped": data.stopped,
        "attempts": attempts,
        "tasks": tasks,
        "worktrees": data.worktrees,
        // The pool level rides the commit feed (finding #6): a UI write
        // that changes the level must be as audible as a STOP or a new
        // attempt — otherwise the live pane stays silent on it.
        "max_concurrent": data.max_concurrent,
    })
}

/// Items of one commit-state array, in order. Missing reads as empty.
pub(crate) fn commit_state_items(state: &serde_json::Value, key: &str) -> Vec<serde_json::Value> {
    state
        .get(key)
        .and_then(|v| v.as_array())
        .map(|a| a.to_vec())
        .unwrap_or_default()
}

/// String field of one commit-state item. Missing reads as empty.
pub(crate) fn commit_field(item: &serde_json::Value, field: &str) -> String {
    item.get(field)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// Board diff keyed on issue number: joins, leaves, column moves, and
/// card updates. Sorted so the entry order is deterministic.
pub(crate) fn summarize_board_change(
    old: &serde_json::Value,
    new: &serde_json::Value,
) -> Vec<String> {
    let mut before: std::collections::BTreeMap<u64, (String, String)> =
        std::collections::BTreeMap::new();
    for card in commit_state_items(old, "cards") {
        if let Some(n) = card.get("number").and_then(|v| v.as_u64()) {
            before.insert(
                n,
                (commit_field(&card, "column"), commit_field(&card, "status")),
            );
        }
    }
    let mut out = Vec::new();
    for card in commit_state_items(new, "cards") {
        let Some(n) = card.get("number").and_then(|v| v.as_u64()) else {
            continue;
        };
        let column = commit_field(&card, "column");
        let status = commit_field(&card, "status");
        match before.remove(&n) {
            None => out.push(format!("#{n} joined {column}")),
            Some((old_column, _)) if old_column != column => {
                out.push(format!("#{n} {old_column}\u{2192}{column}"))
            }
            Some((_, old_status)) if old_status != status => {
                out.push(format!("#{n} updated: {status}"))
            }
            _ => {}
        }
    }
    for n in before.keys() {
        out.push(format!("#{n} left"));
    }
    out.sort();
    out
}

/// Ticket diff keyed on attempt number: starts, transitions, transcript
/// growth, and leaves, plus an issue-level update marker. Sorted.
pub(crate) fn summarize_ticket_change(
    old: &serde_json::Value,
    new: &serde_json::Value,
) -> Vec<String> {
    let mut out = Vec::new();
    if old.get("state") != new.get("state") || old.get("title") != new.get("title") {
        out.push("ticket updated".to_string());
    }
    let mut before: std::collections::BTreeMap<u64, (String, i64)> =
        std::collections::BTreeMap::new();
    for a in commit_state_items(old, "attempts") {
        if let Some(n) = a.get("n").and_then(|v| v.as_u64()) {
            let lines = a.get("tail_lines").and_then(|v| v.as_i64()).unwrap_or(0);
            before.insert(n, (commit_field(&a, "status"), lines));
        }
    }
    for a in commit_state_items(new, "attempts") {
        let Some(n) = a.get("n").and_then(|v| v.as_u64()) else {
            continue;
        };
        let status = commit_field(&a, "status");
        let lines = a.get("tail_lines").and_then(|v| v.as_i64()).unwrap_or(0);
        match before.remove(&n) {
            None => out.push(format!("attempt {n} started")),
            Some((old_status, old_lines)) => {
                if old_status != status {
                    out.push(format!("attempt {n} {old_status}\u{2192}{status}"));
                }
                if lines != old_lines {
                    out.push(format!("attempt {n} {:+} lines", lines - old_lines));
                }
            }
        }
    }
    for n in before.keys() {
        out.push(format!("attempt {n} left"));
    }
    out.sort();
    out
}

/// Dispatcher diff: STOP toggles, per-slot starts/transitions/output
/// growth/leaves, task joins/leaves/transitions, worktree moves. Sorted.
pub(crate) fn summarize_dispatcher_change(
    old: &serde_json::Value,
    new: &serde_json::Value,
) -> Vec<String> {
    let mut out = Vec::new();
    if old.get("stopped") != new.get("stopped") {
        out.push(
            if new
                .get("stopped")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                "STOP halted".to_string()
            } else {
                "dispatch loop resumed".to_string()
            },
        );
    }
    let old_level = old.get("max_concurrent").and_then(|v| v.as_u64());
    let new_level = new.get("max_concurrent").and_then(|v| v.as_u64());
    if old_level != new_level {
        match (old_level, new_level) {
            (Some(o), Some(n)) => out.push(format!("worker slots {o}\u{2192}{n}")),
            (None, Some(n)) => out.push(format!("worker slots \u{2192}{n}")),
            _ => {}
        }
    }
    let mut before: std::collections::BTreeMap<String, (String, i64)> =
        std::collections::BTreeMap::new();
    for a in commit_state_items(old, "attempts") {
        let lines = a.get("tail_lines").and_then(|v| v.as_i64()).unwrap_or(0);
        before.insert(
            commit_field(&a, "slot"),
            (commit_field(&a, "status"), lines),
        );
    }
    for a in commit_state_items(new, "attempts") {
        let slot = commit_field(&a, "slot");
        if slot.is_empty() {
            continue;
        }
        let status = commit_field(&a, "status");
        let lines = a.get("tail_lines").and_then(|v| v.as_i64()).unwrap_or(0);
        match before.remove(&slot) {
            None => out.push(format!("+attempt {slot}")),
            Some((old_status, old_lines)) => {
                if old_status != status {
                    out.push(format!("{slot} {old_status}\u{2192}{status}"));
                }
                if lines != old_lines {
                    out.push(format!("{slot} {:+} lines", lines - old_lines));
                }
            }
        }
    }
    for slot in before.keys() {
        out.push(format!("-attempt {slot}"));
    }
    let mut old_tasks: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for t in commit_state_items(old, "tasks") {
        old_tasks.insert(commit_field(&t, "id"), commit_field(&t, "status"));
    }
    for t in commit_state_items(new, "tasks") {
        let id = commit_field(&t, "id");
        if id.is_empty() {
            continue;
        }
        let status = commit_field(&t, "status");
        match old_tasks.remove(&id) {
            None => out.push(format!("+task {id}")),
            Some(old_status) if old_status != status => {
                out.push(format!("task {id} {old_status}\u{2192}{status}"))
            }
            _ => {}
        }
    }
    for id in old_tasks.keys() {
        out.push(format!("-task {id}"));
    }
    if old.get("worktrees") != new.get("worktrees") {
        out.push("worktrees moved".to_string());
    }
    out.sort();
    out
}

/// Short content hash naming one emitted state commit: two viewers that
/// read the same state compute the same id, so the compact feed stays
/// comparable across connections. Hex of the sha256, truncated.
pub(crate) fn stream_commit_id(html: &str) -> String {
    let digest = Sha256::digest(html.as_bytes());
    format!("{digest:x}")[..16].to_string()
}

/// `?version=` gate: present and mismatched means a loud 400 naming the
/// expected contract (fail at hello, never render garbage). Pure over
/// inputs for testing.
pub(crate) fn stream_version_error(requested: Option<u64>) -> Option<String> {
    match requested {
        Some(v) if v != STREAM_CONTRACT_VERSION => Some(format!(
            "stream contract mismatch: client asked for version {v}, server speaks version {STREAM_CONTRACT_VERSION} — refresh the viewer to match the server"
        )),
        _ => None,
    }
}

/// Bounded per-connection queue between the producer task and Axum's
/// `Sse` body. Deltas that arrive while the viewer has `buffer_bound`
/// events still queued are dropped as a batch — every delta already
/// carries whole-fragment state, so the middle is simply missed and the
/// next attach lands current anyway. The batch collapse ends in one
/// terminal `reattach` event (calm copy plus one action) and the stream
/// closes: the server never buffers without bound, and closing every
/// client still changes nothing about the loop.
pub(crate) struct StreamShared {
    pub(crate) inner: std::sync::Mutex<StreamInner>,
}

pub(crate) struct StreamInner {
    pub(crate) queue:
        std::collections::VecDeque<Result<axum::response::sse::Event, std::convert::Infallible>>,
    pub(crate) closed: bool,
    pub(crate) waker: Option<std::task::Waker>,
}

impl StreamShared {
    /// Queue one event unless the stream already ended.
    pub(crate) fn push(self: &std::sync::Arc<Self>, event: axum::response::sse::Event) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return false;
        }
        guard.queue.push_back(Ok(event));
        if let Some(waker) = guard.waker.take() {
            waker.wake();
        }
        true
    }

    /// Queue one delta, or disconnect a stalled viewer: when `buffer_bound`
    /// events are still queued, the backlog collapses into the terminal
    /// `reattach` instruction and the stream ends. Returns false when the
    /// producer must exit (stalled or closed).
    pub(crate) fn push_delta(
        self: &std::sync::Arc<Self>,
        event: axum::response::sse::Event,
        scope: &StreamScope,
        buffer_bound: usize,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return false;
        }
        if guard.queue.len() >= buffer_bound {
            guard.queue.clear();
            guard.queue.push_back(Ok(stream_reattach_event(scope)));
            guard.closed = true;
            if let Some(waker) = guard.waker.take() {
                waker.wake();
            }
            return false;
        }
        guard.queue.push_back(Ok(event));
        if let Some(waker) = guard.waker.take() {
            waker.wake();
        }
        true
    }

    /// Mark the stream ended (client gone, or slow-viewer disconnect).
    /// The producer checks this every tick and exits, so dead connections
    /// hold no tasks and no buffers.
    pub(crate) fn mark_closed(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
    }

    /// True once the stream ended for any reason.
    pub(crate) fn is_closed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).closed
    }
}

/// Axum's handle on one connection: pops queued events until the queue
/// is empty and closed. Dropping it (client gone) marks the shared
/// state closed so the producer task exits on its next tick.
pub(crate) struct StreamChannel {
    pub(crate) shared: std::sync::Arc<StreamShared>,
}

impl Drop for StreamChannel {
    fn drop(&mut self) {
        self.shared.mark_closed();
    }
}

impl futures_core::Stream for StreamChannel {
    type Item = Result<axum::response::sse::Event, std::convert::Infallible>;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let mut guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(event) = guard.queue.pop_front() {
            return std::task::Poll::Ready(Some(event));
        }
        if guard.closed {
            return std::task::Poll::Ready(None);
        }
        guard.waker = Some(cx.waker().clone());
        std::task::Poll::Pending
    }
}

/// Terminal instruction for a viewer disconnected past the buffer bound:
/// calm copy (nothing stopped, the middle was missed) plus one action
/// (re-open the same stream URL). Pure over the scope for testing.
pub(crate) fn stream_reattach_event(scope: &StreamScope) -> axum::response::sse::Event {
    let payload = serde_json::to_string(&serde_json::json!({
        "message": "This live view fell behind and was disconnected \u{2014} nothing stopped. Re-attach to see current state.",
        "action": "Re-attach",
        "stream": scope.stream_path(),
    }))
    .unwrap_or_else(|_| "{}".to_string());
    axum::response::sse::Event::default()
        .event("reattach")
        .data(payload)
}

/// Single-line JSON envelope for snapshot/delta payloads: one `data:`
/// line per event however large the fragment grows.
pub(crate) fn stream_html_envelope(html: &str) -> String {
    serde_json::to_string(&serde_json::json!({ "html": html }))
        .unwrap_or_else(|_| "{\"html\":\"\"}".to_string())
}

/// Shared per-scope snapshot cache (ticket #142): N simultaneous
/// connections on one scope share a single fragment render for the same
/// state instead of forking `gh`/`git` per connection per tick. Entries
/// are fresh for one change-detection tick; concurrent attaches inside
/// the window read the cached bytes. Stale entries are still served when
/// a render is already outstanding (skip ticks while a render is in
/// flight), so a starved runtime degrades to fewer deltas, never a
/// silent stream past the deadline.
pub(crate) fn stream_cache_key(scope: &StreamScope) -> String {
    let env = [
        std::env::var("FACTORY_STATE_DIR").unwrap_or_default(),
        std::env::var("FACTORY_GH_BIN").unwrap_or_default(),
        std::env::var("FACTORY_GIT_BIN").unwrap_or_default(),
    ]
    .join("\0");
    let scope_part = match scope {
        StreamScope::Board => "board".to_string(),
        StreamScope::Ticket { number, .. } => format!("ticket:{number}"),
        StreamScope::DispatcherLive => "dispatch".to_string(),
    };
    format!("{scope_part}\0{env}")
}

/// Cheap fingerprint of the ledger state backing every scope (no
/// subprocesses): the dispatch ledger bytes plus log file sizes/mtimes.
/// Board/gh/git outputs only move with dispatcher activity in practice,
/// and a staleness cap below bounds any residual drift to one keepalive.
pub(crate) fn stream_state_fingerprint() -> String {
    let dir = std::env::var("FACTORY_STATE_DIR").unwrap_or_default();
    if dir.is_empty() {
        return String::new();
    }
    let mut fp = String::new();
    let ledger = std::path::Path::new(&dir).join("dispatch.json");
    fp.push_str(&std::fs::read_to_string(&ledger).unwrap_or_default());
    fp.push('\0');
    let logs = std::path::Path::new(&dir).join("logs");
    if let Ok(entries) = std::fs::read_dir(&logs) {
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            let path = logs.join(&name);
            let meta = std::fs::metadata(&path);
            let (len, mtime) = match meta {
                Ok(m) => (
                    m.len(),
                    m.modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0),
                ),
                Err(_) => (0, 0),
            };
            fp.push_str(&format!("{name}:{len}:{mtime}\0"));
        }
    }
    fp
}

/// Cached snapshot bytes per scope key: html, commit state, ledger
/// fingerprint, and render time.
pub(crate) type StreamSnapshotEntry = (String, serde_json::Value, String, std::time::Instant);
pub(crate) type StreamSnapshotCache =
    std::sync::Mutex<std::collections::HashMap<String, StreamSnapshotEntry>>;

pub(crate) fn stream_cache_store() -> &'static StreamSnapshotCache {
    static STORE: std::sync::OnceLock<StreamSnapshotCache> = std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn stream_inflight_store() -> &'static std::sync::Mutex<std::collections::HashSet<String>>
{
    static INFLIGHT: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    INFLIGHT.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// Cached render for one scope: entries are shared across connections
/// while the ledger fingerprint is unchanged (a quiet loop costs one
/// fingerprint read per tick, not N subprocess renders). A moved
/// fingerprint re-renders once (concurrent callers singleflight onto
/// the outstanding render); entries older than `stale_after_ms` also
/// re-render to bound drift from non-ledger seams. While a render is
/// outstanding, tick callers read the stale bytes so the stream degrades
/// to fewer deltas, never silence.
pub(crate) fn stream_cached_snapshot(
    key: &str,
    stale_after_ms: u64,
    render: impl FnOnce() -> (String, serde_json::Value),
) -> (String, serde_json::Value) {
    let fingerprint = stream_state_fingerprint();
    if let Some((html, state, _, _)) = stream_cache_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .filter(|(_, _, fp, at)| {
            *fp == fingerprint && at.elapsed().as_millis() < u128::from(stale_after_ms.max(1))
        })
        .map(|(h, s, fp, at)| (h.clone(), s.clone(), fp.clone(), *at))
    {
        return (html, state);
    }
    // Skip ticks while a render is outstanding: serve stale bytes so
    // the stream degrades to fewer deltas, never silence. A caller with
    // no bytes at all renders directly (rare first-attach race: two
    // simultaneous fresh attaches may render twice, then share).
    if stream_inflight_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(key)
    {
        if let Some((html, state, _, _)) = stream_cache_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .map(|(h, s, fp, at)| (h.clone(), s.clone(), fp.clone(), *at))
        {
            return (html, state);
        }
    }
    stream_inflight_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.to_string());
    let (html, state) = render();
    let fingerprint = stream_state_fingerprint();
    stream_inflight_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key);
    stream_cache_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            key.to_string(),
            (
                html.clone(),
                state.clone(),
                fingerprint,
                std::time::Instant::now(),
            ),
        );
    (html, state)
}

/// Spawn the per-connection producer and return its channel: hello,
/// then a whole snapshot, then a delta whenever the scope's fragment
/// bytes move. Read-only: the producer only re-reads the polling seams.
/// Past `buffer_bound` queued deltas the viewer is disconnected with a
/// re-attach instruction (the shared queue collapses, the stream ends).
pub(crate) fn spawn_stream_producer(
    scope: StreamScope,
    keepalive_ms: u64,
    buffer_bound: usize,
) -> StreamChannel {
    let shared = std::sync::Arc::new(StreamShared {
        inner: std::sync::Mutex::new(StreamInner {
            queue: std::collections::VecDeque::new(),
            closed: false,
            waker: None,
        }),
    });
    let producer = shared.clone();
    tokio::spawn(async move {
        let hello = serde_json::to_string(&stream_hello_json(scope.name(), scope.ticket()))
            .unwrap_or_else(|_| "{}".to_string());
        if !producer.push(
            axum::response::sse::Event::default()
                .event("hello")
                .data(hello),
        ) {
            return;
        }
        let scope_key = stream_cache_key(&scope);
        // Staleness cap is one keepalive: the documented bound two
        // viewers may disagree by. Quiet loops share one render per
        // cap window instead of one fork storm per connection per tick.
        let (mut last_html, mut last_state) =
            stream_cached_snapshot(&scope_key, keepalive_ms, || scope.snapshot());
        let mut seq: u64 = 0;
        if !producer.push(
            axum::response::sse::Event::default()
                .event("snapshot")
                .data(stream_html_envelope(&last_html)),
        ) {
            return;
        }
        // Per-connection commit sequence: the first emitted change is
        // seq 1, so a compact-feed consumer can tell a missed middle
        // (a gap in seq) from a quiet loop.
        let mut ticks = tokio::time::interval(std::time::Duration::from_millis(
            scope.tick_ms(keepalive_ms),
        ));
        ticks.tick().await;
        loop {
            ticks.tick().await;
            if producer.is_closed() {
                return;
            }
            let (now_html, now_state) =
                stream_cached_snapshot(&scope_key, keepalive_ms, || scope.snapshot());
            if now_html != last_html {
                seq += 1;
                let mut changes = scope.summarize_change(&last_state, &now_state);
                if changes.is_empty() {
                    changes.push("state moved".to_string());
                }
                let commit = serde_json::to_string(&stream_commit_json(
                    &scope,
                    seq,
                    &stream_commit_id(&now_html),
                    &changes,
                ))
                .unwrap_or_else(|_| "{}".to_string());
                last_html = now_html;
                last_state = now_state;
                // One entry per commit, announced before the full state
                // it derives from; the pair travels together past the
                // same backpressure bound.
                if !producer.push_delta(
                    axum::response::sse::Event::default()
                        .event("commit")
                        .data(commit),
                    &scope,
                    buffer_bound,
                ) {
                    return;
                }
                let event = axum::response::sse::Event::default()
                    .event("delta")
                    .data(stream_html_envelope(&last_html));
                if !producer.push_delta(event, &scope, buffer_bound) {
                    return;
                }
            }
        }
    });
    StreamChannel { shared }
}

/// Shared stream opener: version gate, then hello/snapshot/deltas with
/// the keepalive beat. The `Sse` response carries
/// `text/event-stream` + `no-cache`; unknown tickets never reach here
/// (their handlers 404 first, like the polling fragments).
pub(crate) fn open_stream(
    scope: StreamScope,
    keepalive_ms: u64,
) -> axum::response::Sse<axum::response::sse::KeepAliveStream<StreamChannel>> {
    axum::response::Sse::new(spawn_stream_producer(
        scope,
        keepalive_ms,
        stream_buffer_bound(),
    ))
    .keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(std::time::Duration::from_millis(keepalive_ms)),
    )
}

/// Optional `?version=` query: absent means "speak current".
#[derive(Debug, serde::Deserialize)]
pub(crate) struct StreamQuery {
    pub(crate) version: Option<u64>,
}

/// GET /streams/board: hello, snapshot, then board deltas. Read-only.
pub(crate) async fn stream_board_handler(
    axum::extract::Query(query): axum::extract::Query<StreamQuery>,
) -> Result<
    axum::response::Sse<axum::response::sse::KeepAliveStream<StreamChannel>>,
    (axum::http::StatusCode, String),
> {
    if let Some(err) = stream_version_error(query.version) {
        return Err((axum::http::StatusCode::BAD_REQUEST, err));
    }
    Ok(open_stream(StreamScope::Board, stream_keepalive_ms()))
}

/// GET /streams/ticket/{number}: hello, snapshot, then detail deltas.
/// Unknown tickets 404 calmly (same shape as the polling fragment).
pub(crate) async fn stream_ticket_handler(
    axum::extract::Path(raw): axum::extract::Path<String>,
    axum::extract::Query(query): axum::extract::Query<StreamQuery>,
) -> Result<
    axum::response::Sse<axum::response::sse::KeepAliveStream<StreamChannel>>,
    (axum::http::StatusCode, String),
> {
    if let Some(err) = stream_version_error(query.version) {
        return Err((axum::http::StatusCode::BAD_REQUEST, err));
    }
    match parse_issue_number(&raw)
        .ok()
        .filter(|n| ticket_detail(*n, TICKET_DETAIL_TAIL).is_some())
    {
        Some(number) => Ok(open_stream(
            StreamScope::Ticket { number, raw },
            stream_keepalive_ms(),
        )),
        None => Err((
            axum::http::StatusCode::NOT_FOUND,
            ticket_missing_page_html(&raw),
        )),
    }
}

/// GET /streams/dispatch: hello, snapshot, then dispatcher-live deltas.
/// Read-only (the POST stop/resume controls stay the only writers).
pub(crate) async fn stream_dispatch_handler(
    axum::extract::Query(query): axum::extract::Query<StreamQuery>,
) -> Result<
    axum::response::Sse<axum::response::sse::KeepAliveStream<StreamChannel>>,
    (axum::http::StatusCode, String),
> {
    if let Some(err) = stream_version_error(query.version) {
        return Err((axum::http::StatusCode::BAD_REQUEST, err));
    }
    Ok(open_stream(
        StreamScope::DispatcherLive,
        stream_keepalive_ms(),
    ))
}
