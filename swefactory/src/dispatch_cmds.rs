//! `factory dispatch` subcommands: once, daemon, graph, wait, memo, status, stop, resume, abort, self-test.

use super::*;

/// One scheduling pass over ready tickets. `on_machine` rides the
/// persistent-terminal experiment (ticket #128); `None` preserves the
/// historical subprocess behavior byte-for-byte.
#[allow(clippy::too_many_arguments)]
pub fn cmd_dispatch_once(
    json: bool,
    dry_run: bool,
    idempotency_key: Option<&str>,
    concurrency: Option<usize>,
    timeout_impl: Option<u64>,
    timeout_review: Option<u64>,
    persistent_terminal: bool,
    on_machine: Option<String>,
) -> i32 {
    let state = dispatch_state_dir();
    for sub in ["logs", "worktrees", "tmp"] {
        if let Err(e) = std::fs::create_dir_all(state.join(sub)) {
            eprintln!("dispatch: cannot create {}: {e}", state.join(sub).display());
            return 1;
        }
    }
    let Some(_lock) = DispatchLock::acquire(state.join(".lock")) else {
        println!("dispatch: another dispatcher holds the lock — exiting");
        return 0;
    };
    if on_machine.is_some() && !persistent_terminal {
        eprintln!("dispatch: --on needs --persistent-terminal (remote scheduling rides the persistent terminal)");
        return 1;
    }
    let mut ledger = load_ledger(&state);
    // Stale-lease reaper (ticket #61, spec #59): running rows under the
    // lock are dead workers, so they become resumable checkpoints before
    // the STOP gate and the slot gate see them. Dry-run writes nothing.
    if !dry_run {
        reap_stale_leases(&state, &mut ledger);
    }
    // STOP mid-attempt leaves resumable checkpoints: the reaper above
    // already converted any in-flight attempt, so halting here is safe
    // and a later `dispatch resume` + pass resumes the same attempt.
    if state.join("STOP").is_file() {
        println!(
            "dispatch: STOP file present — exiting (run `factory dispatch resume` to clear it)"
        );
        if json {
            println!("{{\"stopped\":true,\"attempted\":0}}");
        }
        return 0;
    }
    // Auto-finish (T35) runs before the ticket survey so a human-merged
    // train closes even on passes with no open tickets. Read-only fetch
    // first, unmerged trains untouched, dry-run changes nothing.
    maybe_auto_finish(&state, dry_run);
    // One setting, two surfaces (ticket #92): the flag, the env, and the
    // UI-persisted file resolve here, every pass, with no restart.
    let max_concurrent = match resolve_max_concurrent(concurrency, &state) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let max_attempts = dispatch_max_attempts();
    // One bundle for the whole pass (ticket #92): every admission gate
    // and phase bound reads these values, never a re-resolved copy.
    let tuning = PassTuning {
        max_attempts,
        max_concurrent,
        timeout_impl,
        timeout_review,
        persistent_terminal,
        on_machine,
    };
    // Effective bounded-wait values (ticket #94): flags win over env.
    // Dry-run announces them; every pass states them the same way.
    let impl_secs = implement_timeout_secs(timeout_impl);
    let review_secs = review_timeout_secs(timeout_review);
    if dry_run {
        println!(
            "dry-run: {} (no writes)",
            timeout_bounds_line(impl_secs, review_secs)
        );
    }
    if dispatch_active(&ledger) >= max_concurrent {
        println!(
            "dispatch: {} active, at capacity — exiting",
            dispatch_active(&ledger)
        );
        return 0;
    }
    let list_text = match dgh(&[
        "issue", "list", "--state", "open", "--label", "ticket", "--limit", "30", "--json",
        "number",
    ]) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dispatch: {e}");
            return 1;
        }
    };
    let list: Vec<serde_json::Value> = serde_json::from_str(&list_text).unwrap_or_default();
    // Oldest-ready-first: the tracker lists newest-first, but a pass works
    // the queue in ascending ticket order so older tickets starve never.
    // Numberless items sort last and are skipped below, as before.
    let mut list = list;
    list.sort_by_key(|item| {
        item.get("number")
            .and_then(|n| n.as_u64())
            .or_else(|| item.as_u64())
            .unwrap_or(u64::MAX)
    });
    // Exactly-once keys (ticket #62, spec #59): the key binds to this
    // pass's operation fingerprint on first use. A repeat inside the
    // retention window replays the stored outcome (no double-admit, no
    // re-send); reuse across different operations is rejected. Expired
    // records read as absent so the same key admits anew. Dry-run
    // surveys stay side-effect free and record nothing.
    let surveyed: Vec<u64> = list
        .iter()
        .map(|item| {
            item.get("number")
                .and_then(|n| n.as_u64())
                .or_else(|| item.as_u64())
                .unwrap_or(0)
        })
        .filter(|t| *t != 0)
        .collect();
    let operation = idempotency_operation(&surveyed);
    let key: Option<String> = idempotency_key
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string);
    ledger.idempotency_keys.retain(idempotency_live);
    if let Some(ref k) = key {
        if let Some(rec) = ledger
            .idempotency_keys
            .iter()
            .find(|r| r.key == *k)
            .cloned()
        {
            if rec.operation == operation {
                println!(
                    "dispatch: idempotency key '{k}' replayed attempt {} for ticket #{} (status {}) \u{2014} no new attempt admitted",
                    rec.attempt_no, rec.ticket, rec.status
                );
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "stopped": false,
                            "attempted": 0,
                            "idempotency_key": k,
                            "replayed": true,
                            "operation": operation,
                            "ticket": rec.ticket,
                            "attempt_no": rec.attempt_no,
                            "status": rec.status,
                        })
                    );
                }
                return 0;
            }
            println!(
                "dispatch: idempotency key '{k}' already used for a different operation (stored '{}', this pass '{operation}') \u{2014} rejected",
                rec.operation
            );
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "stopped": false,
                        "attempted": 0,
                        "idempotency_key": k,
                        "rejected": true,
                        "error": format!("idempotency key '{k}' already used for a different operation"),
                    })
                );
            }
            return 1;
        }
    }
    if list.is_empty() {
        println!("dispatch: no open tickets");
        return 0;
    }
    let attempts_before = ledger.attempts.len();
    // Worker pool (ticket #92): every admission shares one ledger under
    // one mutex with short-lived leaf guards, so workers overlap only in
    // real work (subprocesses in isolated slots) while ledger writes stay
    // serialized. Dry-run and serial mode keep the historical survey loop
    // byte-for-byte; parallel mode admits waves of up to N workers.
    let shared = SharedLedger::new(ledger);
    let mut attempted = 0u64;
    if dry_run {
        // Sequential survey, deterministic order, zero writes: collect
        // every outcome, then print one worker plan naming each.
        let mut decisions: Vec<(u64, PlanDecision)> = Vec::new();
        for item in &list {
            let ticket = item
                .get("number")
                .and_then(|n| n.as_u64())
                .or_else(|| item.as_u64())
                .unwrap_or(0);
            if ticket == 0 {
                continue;
            }
            match cmd_dispatch_ticket(&state, &shared, ticket, true, tuning.clone()) {
                TicketOutcome::DryRunAdmit { resume } => {
                    decisions.push((ticket, PlanDecision::Admit { resume }));
                }
                TicketOutcome::Skipped(reason) => {
                    decisions.push((ticket, PlanDecision::Skip(reason)));
                }
                TicketOutcome::Done => {}
            }
        }
        println!(
            "{}",
            render_worker_plan(&build_worker_plan(max_concurrent, &decisions))
        );
    } else if max_concurrent == 1 {
        // Serial pass, exactly as before: one ticket at a time, same
        // lines, same ledger transitions, STOP gated at pass start only.
        // (Halt-admission mid-pass is the parallel wave path below.)
        for item in &list {
            // Named binding: guard temporaries in a condition live for
            // the whole statement (see the resume gate above).
            let live_now = dispatch_active(&lock_ledger(&shared));
            if live_now >= max_concurrent {
                println!("dispatch: capacity reached");
                break;
            }
            let ticket = item
                .get("number")
                .and_then(|n| n.as_u64())
                .or_else(|| item.as_u64())
                .unwrap_or(0);
            if ticket == 0 {
                continue;
            }
            match cmd_dispatch_ticket(&state, &shared, ticket, false, tuning.clone()) {
                TicketOutcome::Done => {
                    attempted += 1;
                    if let Err(e) = save_shared_ledger(&state, &shared) {
                        eprintln!("dispatch: {e}");
                        return 1;
                    }
                }
                TicketOutcome::Skipped(_) | TicketOutcome::DryRunAdmit { .. } => {}
            }
        }
    } else {
        // Parallel waves: up to N workers run their attempts
        // simultaneously in isolated slots; the rest wait with a calm
        // line naming them. A panicked worker never sticks a lease: the
        // next pass's reaper converts its row into a resumable
        // checkpoint. STOP between waves halts admission; the joined
        // wave already finished its phases.
        // Wave admission respects live rows, not just the survey list
        // (finding #4): already-active tickets never consume a wave slot,
        // and every wave re-checks capacity first — a concurrent pass
        // sharing the slots can no longer push a wave past max_concurrent.
        let tickets: Vec<u64> = list
            .iter()
            .map(|item| {
                item.get("number")
                    .and_then(|n| n.as_u64())
                    .or_else(|| item.as_u64())
                    .unwrap_or(0)
            })
            .filter(|t| *t != 0)
            .filter(|t| {
                !lock_ledger(&shared).attempts.iter().any(|a| {
                    a.ticket == *t && (a.status == "impl_running" || a.status == "review_running")
                })
            })
            .collect();
        let waves = tickets.len().div_ceil(max_concurrent.max(1));
        let mut rest = tickets.as_slice();
        let mut wave = 0usize;
        while !rest.is_empty() {
            if wave > 0 && stop_now(&state) {
                println!("{STOP_HALT_LINE}");
                break;
            }
            // Re-check capacity at every wave start: live rows from a
            // concurrent pass (or a wave that admitted resumes) count.
            let live = dispatch_active(&lock_ledger(&shared));
            if live >= max_concurrent {
                println!("dispatch: capacity reached");
                break;
            }
            let n = (max_concurrent - live).min(rest.len());
            let (now, later) = rest.split_at(n);
            if waves > 1 {
                let waiting = if later.is_empty() {
                    "queue clear".to_string()
                } else {
                    format!("waiting for a free slot: {}", tickets_word(later))
                };
                println!(
                    "dispatch: wave {}/{}: admitting {}; {}",
                    wave + 1,
                    waves,
                    tickets_word(now),
                    waiting
                );
            }
            std::thread::scope(|s| {
                let mut handles = Vec::new();
                for t in now {
                    handles.push(
                        s.spawn(|| cmd_dispatch_ticket(&state, &shared, *t, false, tuning.clone())),
                    );
                }
                for (ticket, handle) in now.iter().zip(handles) {
                    match handle.join() {
                        Ok(TicketOutcome::Done) => {
                            attempted += 1;
                        }
                        Ok(TicketOutcome::Skipped(_)) | Ok(TicketOutcome::DryRunAdmit { .. }) => {}
                        Err(_) => {
                            println!("dispatch: worker for #{ticket} panicked — its lease will be reaped next pass");
                        }
                    }
                }
            });
            if let Err(e) = save_shared_ledger(&state, &shared) {
                eprintln!("dispatch: {e}");
                return 1;
            }
            rest = later;
            wave += 1;
        }
    }
    let mut ledger = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    println!("dispatch: pass complete ({attempted} attempted)");
    if let Some(k) = key {
        if !dry_run {
            let (ticket, attempt_no, status) = ledger.attempts[attempts_before..]
                .first()
                .map(|a| (a.ticket, a.attempt_no, a.status.clone()))
                .unwrap_or((0, 0, "skipped".to_string()));
            ledger.idempotency_keys.retain(|r| r.key != k);
            ledger.idempotency_keys.push(IdempotencyRecord {
                key: k.clone(),
                operation: operation.clone(),
                ticket,
                attempt_no,
                status: status.clone(),
                stored_at: now_stamp(),
            });
            if let Err(e) = save_ledger(&state, &ledger) {
                eprintln!("dispatch: {e}");
                return 1;
            }
            if ticket == 0 {
                println!("dispatch: idempotency key '{k}' admitted no attempts");
            } else {
                println!(
                    "dispatch: idempotency key '{k}' admitted attempt {attempt_no} for ticket #{ticket} (status {status})"
                );
            }
        }
        if json {
            let (ticket, attempt_no, status) = ledger
                .idempotency_keys
                .iter()
                .find(|r| r.key == k)
                .map(|r| (r.ticket, r.attempt_no, r.status.clone()))
                .unwrap_or((0, 0, "skipped".to_string()));
            println!(
                "{}",
                serde_json::json!({
                    "stopped": false,
                    "attempted": attempted,
                    "idempotency_key": k,
                    "replayed": false,
                    "operation": operation,
                    "ticket": ticket,
                    "attempt_no": attempt_no,
                    "status": status,
                })
            );
        }
    } else if json {
        println!(
            "{{\"stopped\":false,\"attempted\":{attempted}}}",
            attempted = attempted
        );
    }
    0
}

pub fn cmd_dispatch_daemon(
    json: bool,
    interval: u64,
    concurrency: Option<usize>,
    timeout_impl: Option<u64>,
    timeout_review: Option<u64>,
) -> i32 {
    let state = dispatch_state_dir();
    println!("dispatch daemon every {interval}s (STOP with: factory dispatch stop)");
    if json {
        println!(r#"{{"daemon":true,"interval":{interval}}}"#);
    }
    // The startup --concurrency flag is consumed once (see below).
    let mut first_pass = true;
    loop {
        // Each pass is exactly `dispatch once`: same ledger, same logs,
        // same worker slots (re-resolved every pass, so a UI change
        // applies without restarting the daemon). The startup --concurrency
        // flag sets the initial level only (persisted on the first pass so
        // the UI agrees); it never shadows later UI writes. The lock is
        // per-pass (acquired and released inside `cmd_dispatch_once`), so
        // concurrent `once` processes share slots with the daemon exactly
        // as they do today.
        if first_pass {
            if let Some(n) = concurrency {
                if let Err(e) = set_concurrency_level(&state, &n.to_string()) {
                    eprintln!("{e}");
                    return 1;
                }
            }
            first_pass = false;
        }
        let code = cmd_dispatch_once(
            json,
            false,
            None,
            None,
            timeout_impl,
            timeout_review,
            false,
            None,
        );
        if code != 0 {
            // Transient failure: report and retry next interval instead of
            // killing autonomous operation (bash `set -e` would abort here;
            // continuing is the load-bearing choice for daemon mode).
            eprintln!("dispatch daemon: pass exited {code} — retrying in {interval}s");
        }
        if state.join("STOP").is_file() {
            println!("dispatch: STOP file present — daemon halting (run `factory dispatch resume` to clear it)");
            return 0;
        }
        if interval > 0 {
            std::thread::sleep(std::time::Duration::from_secs(interval));
        }
    }
}

// ---------------------------------------------------------------------------
// LIVE TASK GRAPH (ticket #70, spec #59 follow-up)
//
// One observable graph of everything live for the dispatcher screen and
// debugging: every live task of an attempt is a node with its owner edge
// (owning task, or the attempt itself), kind, status, and what it is
// waiting on. Read-only like all observers: fs::read only, no ledger,
// log, or worktree writes on this path, so opening and closing viewers
// changes nothing. Terminal tasks leave the graph on the ledger commit
// that marks them terminal (filtered here, never deleted here).
// ---------------------------------------------------------------------------

/// Read-only live task graph over the dispatch ledger.
/// `ticket_raw` optionally narrows to one ticket (e.g. "70" or "#70").
pub fn cmd_dispatch_graph(json: bool, ticket_raw: Option<&str>) -> i32 {
    let filter: Option<u64> = match ticket_raw {
        Some(raw) => match parse_issue_number(raw) {
            Ok(n) => Some(n),
            Err(e) => {
                eprintln!("graph: {e}");
                return 1;
            }
        },
        None => None,
    };
    let state = dispatch_state_dir();
    let ledger = match load_ledger_strict_for("graph", &state) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut live: Vec<&LiveTask> = ledger
        .tasks
        .iter()
        .filter(|t| !is_task_terminal(&t.status))
        .filter(|t| filter.map(|f| t.ticket == f).unwrap_or(true))
        .collect();
    live.sort_by(|a, b| (a.ticket, a.attempt, &a.id).cmp(&(b.ticket, b.attempt, &b.id)));
    let rows: Vec<serde_json::Value> = live
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "ticket": t.ticket,
                "attempt": t.attempt,
                "kind": task_kind_text(t),
                "status": t.status,
                "owner": task_owner(t),
                "waits_on": t.waits_on,
            })
        })
        .collect();
    if json {
        println!(
            "{}",
            serde_json::json!({"tasks": rows, "count": rows.len()})
        );
        return 0;
    }
    if rows.is_empty() {
        println!("No live tasks \u{2014} the graph is empty.");
        return 0;
    }
    println!("Live task graph \u{2014} {} live task(s).", rows.len());
    for t in &live {
        let waits = if t.waits_on.is_empty() {
            "waits_on=none".to_string()
        } else {
            format!("waits_on={}", t.waits_on.join(","))
        };
        println!(
            "{} {} {} owner={} {}",
            t.id,
            task_kind_text(t),
            t.status,
            task_owner(t),
            waits
        );
    }
    0
}

// ---------------------------------------------------------------------------
// CHILD-TASK WAITING POLICIES (ticket #68, spec #59 follow-up)
//
// A parent task owns child tasks (e.g. a verify split across suites) and
// waits with a stated policy: all-settled resumes only after every child
// is terminal; fail-fast aborts still-running siblings on the first child
// failure before the parent decides. Waiting runs no code — children
// finish outside the wait — and the resume point is checkpointed atomically
// (tmp + rename) like any phase. Outcomes and abort order are appended to
// the attempt transcript so `factory log` shows them.
// ---------------------------------------------------------------------------

/// `true` for a failed child outcome (triggers fail-fast aborts).
pub(crate) fn is_task_failed(status: &str) -> bool {
    status == "failed" || status.ends_with("_failed")
}

/// Transcript file for one attempt: the ledger `log_path` when set, else
/// the conventional `<state>/logs/T<ticket>-a<attempt>.log`.
pub(crate) fn wait_log_path(
    state: &std::path::Path,
    ledger: &DispatchLedger,
    ticket: u64,
    attempt: u64,
) -> PathBuf {
    if let Some(a) = ledger
        .attempts
        .iter()
        .find(|a| a.ticket == ticket && a.attempt_no == attempt)
    {
        if !a.log_path.is_empty() {
            return PathBuf::from(&a.log_path);
        }
    }
    state.join(format!("logs/T{ticket}-a{attempt}.log"))
}

pub(crate) fn wait_append(
    state: &std::path::Path,
    ledger: &DispatchLedger,
    ticket: u64,
    attempt: u64,
    line: &str,
) {
    let path = wait_log_path(state, ledger, ticket, attempt);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    append_log(&path, &format!("{line}\n"));
}

/// Wait on a parent task's children with the stated policy over fixture
/// ledger state. `ticket_raw` optionally narrows the parent lookup.
/// Exit 0 on waiting/resumed; nonzero with the cause named on bad input
/// or unreadable state. The global `--json` flag selects machine output
/// carrying the same facts structurally.
pub fn cmd_dispatch_wait(
    json: bool,
    ticket_raw: Option<&str>,
    parent_id: &str,
    policy_raw: &str,
) -> i32 {
    let policy = policy_raw.trim().to_ascii_lowercase().replace('_', "-");
    if policy != "all-settled" && policy != "fail-fast" {
        eprintln!("wait: invalid policy {policy_raw:?}: want all-settled or fail-fast");
        return 1;
    }
    let filter: Option<u64> = match ticket_raw {
        Some(raw) => match parse_issue_number(raw) {
            Ok(n) => Some(n),
            Err(e) => {
                eprintln!("wait: {e}");
                return 1;
            }
        },
        None => None,
    };
    if parent_id.trim().is_empty() {
        eprintln!("wait: missing --parent task id");
        return 1;
    }
    let state = dispatch_state_dir();
    let mut ledger = match load_ledger_strict_for("wait", &state) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let candidates: Vec<usize> = ledger
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.id == parent_id)
        .filter(|(_, t)| filter.map(|f| t.ticket == f).unwrap_or(true))
        .map(|(i, _)| i)
        .collect();
    if candidates.is_empty() {
        eprintln!("wait: unknown parent task {parent_id:?}");
        return 1;
    }
    if candidates.len() > 1 {
        eprintln!("wait: ambiguous parent task {parent_id:?}: pass --ticket to select one");
        return 1;
    }
    let pidx = candidates[0];
    let (pticket, pattempt) = (ledger.tasks[pidx].ticket, ledger.tasks[pidx].attempt);
    let child_idx: Vec<usize> = ledger
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.parent.as_deref() == Some(parent_id))
        .filter(|(_, t)| t.ticket == pticket && t.attempt == pattempt)
        .map(|(i, _)| i)
        .collect();
    if child_idx.is_empty() {
        eprintln!("wait: parent task {parent_id:?} owns no child tasks");
        return 1;
    }
    // Already terminal: idempotent re-read, no writes.
    if is_task_terminal(&ledger.tasks[pidx].status) {
        let outcome = ledger.tasks[pidx].status.clone();
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "parent": parent_id, "ticket": pticket, "attempt": pattempt,
                    "policy": policy, "state": "resumed", "outcome": outcome,
                    "children": [], "abort_order": [],
                })
            );
        } else {
            println!("resumed: parent {parent_id} already {outcome} (policy {policy})");
        }
        return 0;
    }
    let mut children: Vec<(String, String, bool)> = child_idx
        .iter()
        .map(|&i| {
            let t = &ledger.tasks[i];
            (t.id.clone(), t.status.clone(), t.replay_safe)
        })
        .collect();
    children.sort_by(|a, b| a.0.cmp(&b.0));
    let failed: Vec<(String, String, bool)> = children
        .iter()
        .filter(|(_, s, _)| is_task_failed(s))
        .cloned()
        .collect();
    let pending: Vec<(String, String, bool)> = children
        .iter()
        .filter(|(_, s, _)| !is_task_terminal(s))
        .cloned()
        .collect();
    let pending_ids: Vec<String> = pending.iter().map(|(id, _, _)| id.clone()).collect();

    // Simulated kill mid-wait: checkpoint the wait, then exit nonzero
    // before any resume/abort mutation. Children are untouched, so the
    // next pass resumes the same wait; only replay-safe children may run
    // again, and the wait itself never runs them.
    if std::env::var("FACTORY_KILL_WAIT").as_deref() == Ok("1")
        || std::env::var("FACTORY_KILL_WAIT").as_deref() == Ok(parent_id)
    {
        ledger.tasks[pidx].status = "waiting".to_string();
        ledger.tasks[pidx].waits_on = pending_ids.clone();
        ledger.tasks[pidx].wait_policy = policy.clone();
        if let Err(e) = save_ledger(&state, &ledger) {
            eprintln!("wait: {e}");
            return 1;
        }
        wait_append(
            &state,
            &ledger,
            pticket,
            pattempt,
            &format!(
                "WAIT: parent {parent_id} checkpointed waiting on {} (policy {policy})",
                pending_ids.join(",")
            ),
        );
        eprintln!(
            "wait: killed mid-wait on parent {parent_id} (resumable) — rerun resumes the same wait"
        );
        return 1;
    }

    // Fail-fast trigger: first failed child aborts still-running siblings
    // in sorted id order before the parent decides (parent records failed).
    if policy == "fail-fast" && !failed.is_empty() {
        let first_failed = failed[0].0.clone();
        let mut abort_order: Vec<String> = Vec::new();
        for (id, _, _) in &pending {
            if let Some(t) = ledger.tasks.iter_mut().find(|t| t.id == *id) {
                t.status = "aborted".to_string();
                t.waits_on.clear();
            }
            abort_order.push(id.clone());
        }
        ledger.tasks[pidx].status = "failed".to_string();
        ledger.tasks[pidx].waits_on.clear();
        ledger.tasks[pidx].wait_policy = policy.clone();
        if let Err(e) = save_ledger(&state, &ledger) {
            eprintln!("wait: {e}");
            return 1;
        }
        wait_append(
            &state,
            &ledger,
            pticket,
            pattempt,
            &format!("WAIT: child {first_failed} failed (policy fail-fast)"),
        );
        for id in &abort_order {
            wait_append(
                &state,
                &ledger,
                pticket,
                pattempt,
                &format!("WAIT: abort {id} after {first_failed} (fail-fast)"),
            );
        }
        wait_append(
            &state,
            &ledger,
            pticket,
            pattempt,
            &format!("WAIT: parent {parent_id} decides failed after abort (policy fail-fast)"),
        );
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "parent": parent_id, "ticket": pticket, "attempt": pattempt,
                    "policy": policy, "state": "resumed", "outcome": "failed",
                    "failed_child": first_failed,
                    "children": children.iter().map(|(id, status, replay_safe)| {
                        serde_json::json!({"id": id, "status": status, "replay_safe": replay_safe})
                    }).collect::<Vec<_>>(),
                    "abort_order": abort_order,
                })
            );
        } else {
            println!("resumed: parent {parent_id} decides failed (policy fail-fast) after child {first_failed} failed");
            for (id, status, _) in &children {
                println!("child {id} {status}");
            }
            for id in &abort_order {
                println!("abort {id} after {first_failed} (fail-fast)");
            }
        }
        return 0;
    }

    // Still waiting: checkpoint the wait and report what remains.
    if !pending.is_empty() {
        ledger.tasks[pidx].status = "waiting".to_string();
        ledger.tasks[pidx].waits_on = pending_ids.clone();
        ledger.tasks[pidx].wait_policy = policy.clone();
        if let Err(e) = save_ledger(&state, &ledger) {
            eprintln!("wait: {e}");
            return 1;
        }
        wait_append(
            &state,
            &ledger,
            pticket,
            pattempt,
            &format!(
                "WAIT: parent {parent_id} waiting on {} (policy {policy})",
                pending_ids.join(",")
            ),
        );
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "parent": parent_id, "ticket": pticket, "attempt": pattempt,
                    "policy": policy, "state": "waiting",
                    "pending": pending_ids,
                    "children": children.iter().map(|(id, status, replay_safe)| {
                        serde_json::json!({"id": id, "status": status, "replay_safe": replay_safe})
                    }).collect::<Vec<_>>(),
                })
            );
        } else {
            println!(
                "waiting: parent {parent_id} waits on {} (policy {policy})",
                pending_ids.join(", ")
            );
            for (id, status, _) in &children {
                println!("child {id} {status}");
            }
        }
        return 0;
    }

    // All children terminal: resume the parent with every outcome logged.
    let parent_outcome = if children.iter().any(|(_, s, _)| is_task_failed(s)) {
        "failed"
    } else {
        "done"
    };
    ledger.tasks[pidx].status = parent_outcome.to_string();
    ledger.tasks[pidx].waits_on.clear();
    ledger.tasks[pidx].wait_policy = policy.clone();
    if let Err(e) = save_ledger(&state, &ledger) {
        eprintln!("wait: {e}");
        return 1;
    }
    for (id, status, _) in &children {
        wait_append(
            &state,
            &ledger,
            pticket,
            pattempt,
            &format!("WAIT: child {id} {status}"),
        );
    }
    wait_append(
        &state,
        &ledger,
        pticket,
        pattempt,
        &format!("WAIT: parent {parent_id} resumed {parent_outcome} (policy {policy}); replay-safe children may rerun, others ran once"),
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "parent": parent_id, "ticket": pticket, "attempt": pattempt,
                "policy": policy, "state": "resumed", "outcome": parent_outcome,
                "children": children.iter().map(|(id, status, replay_safe)| {
                    serde_json::json!({"id": id, "status": status, "replay_safe": replay_safe})
                }).collect::<Vec<_>>(),
                "abort_order": [],
            })
        );
    } else {
        println!("resumed: parent {parent_id} {parent_outcome} (policy {policy})");
        for (id, status, _) in &children {
            println!("child {id} {status}");
        }
    }
    0
}

// ---------------------------------------------------------------------------
// DECISION MEMOS (ticket #67, spec #59 follow-up)
//
// Hooks and approvals that never ask twice. A first-write-wins memo cache
// scoped to the attempt: the first decision (approve deploy, allow a
// flagged tool call, answer a guard question) is stored, and after any
// restart the hook finds the stored answer instead of re-prompting.
// Identical outcome with or without a crash in between: the store rides
// the same temp-file + rename as every ledger write, so a kill between
// the two leaves the previous ledger (the FACTORY_MEMO_CRASH seam below
// exists only to pin that guarantee in tests: it writes tmp and exits
// before the rename, exactly like a kill -9 at that instant).
//
// Concurrency: memo writes take the same mkdir lock as `dispatch once`,
// so concurrent first-writes serialize and resolve to exactly one winner;
// losers observe the stored value. Scope is the attempt: the triple
// (ticket, attempt, key) is the cache line, and a fresh attempt number
// starts with an empty cache.
// ---------------------------------------------------------------------------

/// Memos stored for one attempt, in record order.
pub(crate) fn attempt_memos(
    ledger: &DispatchLedger,
    ticket: u64,
    attempt_no: u64,
) -> Vec<&DecisionMemo> {
    ledger
        .decision_memos
        .iter()
        .filter(|m| m.ticket == ticket && m.attempt == attempt_no)
        .collect()
}

/// One memo as machine-readable facts, shared by every JSON surface so no
/// fact lives only in prose.
pub(crate) fn memo_json(m: &DecisionMemo) -> serde_json::Value {
    serde_json::json!({
        "ticket": m.ticket,
        "attempt": m.attempt,
        "slot": format!("T{}-a{}", m.ticket, m.attempt),
        "key": m.key,
        "decision": m.decision,
        "stored_at": m.stored_at,
    })
}

/// Acquire the shared dispatch lock, retrying while a pass holds it. Memo
/// writes must serialize against `dispatch once` ledger writes as well as
/// each other, or a concurrent commit could lose one of the two updates.
pub(crate) fn memo_lock(state: &std::path::Path) -> Option<DispatchLock> {
    for _ in 0..200 {
        if let Some(lock) = DispatchLock::acquire(state.join(".lock")) {
            return Some(lock);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    None
}

/// Record a hook/approval decision or observe the stored one (ticket #67).
/// First-write-wins on (ticket, attempt, key); repeats print the stored
/// answer with a reuse marker and change nothing. Atomic (tmp + rename)
/// under the shared dispatch lock.
pub fn cmd_dispatch_memo(
    json: bool,
    ticket_raw: &str,
    attempt_no: u64,
    key_raw: &str,
    decision_raw: &str,
) -> i32 {
    let ticket = match parse_issue_number(ticket_raw) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("memo: {e}");
            return 1;
        }
    };
    let key = key_raw.trim().to_string();
    if key.is_empty() {
        eprintln!("memo: key must not be empty");
        return 1;
    }
    let decision = decision_raw.trim().to_string();
    if decision.is_empty() {
        eprintln!("memo: decision must not be empty");
        return 1;
    }
    fn print_reuse(
        json: bool,
        ticket: u64,
        attempt_no: u64,
        slot: &str,
        key: &str,
        decision: &str,
    ) {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "ticket": ticket,
                    "attempt": attempt_no,
                    "slot": slot,
                    "key": key,
                    "decision": decision,
                    "recorded": false,
                })
            );
        } else {
            println!(
                "Decision reused for ticket {ticket} attempt {attempt_no}: {key}={decision} (slot {slot}) — already decided, not asked again."
            );
        }
    }
    let state = dispatch_state_dir();
    let slot = format!("T{ticket}-a{attempt_no}");
    // Reuse is the resume path, so it stays lock-free like every other
    // observer: after a kill (even one that orphans the dispatch lock,
    // exactly as `dispatch once` under kill does) the hook still finds
    // the stored answer. Tmp + rename makes the load see the old or the
    // new ledger, never a torn one; a miss below falls through to the
    // locked write, which re-checks before storing.
    let ledger = load_ledger(&state);
    if let Some(stored) = ledger
        .decision_memos
        .iter()
        .find(|m| m.ticket == ticket && m.attempt == attempt_no && m.key == key)
    {
        print_reuse(json, ticket, attempt_no, &slot, &key, &stored.decision);
        return 0;
    }
    if let Err(e) = std::fs::create_dir_all(&state) {
        eprintln!("memo: cannot create {}: {e}", state.display());
        return 1;
    }
    let Some(_lock) = memo_lock(&state) else {
        eprintln!("memo: another dispatcher holds the lock — retry the hook");
        return 1;
    };
    // Re-check under the lock: a concurrent first-write may have won
    // while this hook waited, and losers must observe the stored value.
    let mut ledger = load_ledger(&state);
    if !ledger
        .attempts
        .iter()
        .any(|a| a.ticket == ticket && a.attempt_no == attempt_no)
    {
        eprintln!("memo: no such attempt T{ticket}-a{attempt_no} — the scope must exist before a hook records a decision");
        return 1;
    }
    if let Some(stored) = ledger
        .decision_memos
        .iter()
        .find(|m| m.ticket == ticket && m.attempt == attempt_no && m.key == key)
    {
        print_reuse(json, ticket, attempt_no, &slot, &key, &stored.decision);
        return 0;
    }
    ledger.decision_memos.push(DecisionMemo {
        ticket,
        attempt: attempt_no,
        key: key.clone(),
        decision: decision.clone(),
        stored_at: now_secs().to_string(),
    });
    if let Err(e) = std::fs::create_dir_all(&state) {
        eprintln!("memo: cannot create {}: {e}", state.display());
        return 1;
    }
    let tmp = state.join("dispatch.json.tmp");
    let text = match serde_json::to_string_pretty(&ledger) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("memo: cannot serialize ledger: {e}");
            return 1;
        }
    };
    if let Err(e) = std::fs::write(&tmp, &text) {
        eprintln!("memo: cannot write ledger: {e}");
        return 1;
    }
    // Test-only kill seam: behave exactly like a crash after the tmp
    // write but before the rename (orphaned tmp, previous ledger intact).
    if std::env::var("FACTORY_MEMO_CRASH").as_deref() == Ok("1") {
        std::process::exit(1);
    }
    if let Err(e) = std::fs::rename(&tmp, ledger_path(&state)) {
        eprintln!("memo: cannot replace ledger: {e}");
        return 1;
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "ticket": ticket,
                "attempt": attempt_no,
                "slot": slot,
                "key": key,
                "decision": decision,
                "recorded": true,
            })
        );
    } else {
        println!(
            "Decision recorded for ticket {ticket} attempt {attempt_no}: {key}={decision} (slot {slot}) — hooks reuse this answer instead of asking again."
        );
    }
    0
}

/// One ticket's spend line (ticket #92): per-attempt minutes from the
/// ledger's epoch stamps plus the shared cost statement. `None` minutes
/// mean the logs are missing or the attempt is still live — a gap, never
/// a zero. Cost is the shared not-yet-wired statement, never zero-filled,
/// so parallel spend reads as parallel lines, never a hidden total.
pub(crate) struct SpendRow {
    pub ticket: u64,
    pub attempts: usize,
    pub live: usize,
    pub per_attempt: Vec<(u64, Option<f64>)>,
    pub total_minutes: Option<f64>,
}

pub(crate) fn attempt_minutes_secs(started: &str, finished: &str) -> Option<f64> {
    if started.is_empty() || finished.is_empty() {
        return None;
    }
    let s = stamp_to_epoch_secs(started)?;
    let f = stamp_to_epoch_secs(finished)?;
    if f < s {
        return None;
    }
    Some((f - s) as f64 / 60.0)
}

/// Epoch seconds from every shape the loop's own stores emit (ticket #96
/// follow-up): bare integers (`now_stamp`), the pre-cutover UTC civil
/// `YYYY-MM-DD HH:MM:SS` the bash dispatcher wrote via SQLite
/// `datetime('now')`, and ISO-8601. Anything else is a gap (`None`).
/// Spend-local on purpose: reconcile metrics read through
/// `parse_epoch_secs` and must not move with presentation.
pub(crate) fn stamp_to_epoch_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    if let Some(n) = parse_civil_space_utc(s) {
        return Some(n);
    }
    parse_iso8601_epoch(s)
}

/// Strict UTC civil `YYYY-MM-DD HH:MM:SS` to epoch seconds. The shape the
/// bash dispatcher stored; assumed UTC exactly as written (matches
/// `format_stamp_human`'s render rule, so both eras agree).
pub(crate) fn parse_civil_space_utc(s: &str) -> Option<i64> {
    let (date_part, clock) = s.split_once(' ')?;
    if clock.contains(' ') || clock.contains('T') {
        return None;
    }
    let mut d = date_part.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() {
        return None;
    }
    let mut c = clock.split(':');
    let hh: i64 = c.next()?.parse().ok()?;
    let mm: i64 = c.next()?.parse().ok()?;
    let ss: i64 = c.next()?.parse().ok()?;
    if c.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Civil shape is fixed-width by construction; reject padding drift.
    if date_part.len() != 10 || clock.len() != 8 {
        return None;
    }
    Some(days_from_civil(y, m, day) * 86_400 + hh * 3_600 + mm * 60 + ss)
}

/// Human span for one attempt's timestamps (presentation): absolute
/// bounds in the one rule both eras share, plus a duration when both
/// ends parse — e.g. `started 2026-10-19 08:47:17, finished 2026-10-19
/// 09:58:14 (took 70.9 min)`. Unparseable ends omit the duration, never
/// error; an empty finish reads as started-only. The duration derives
/// from the same minutes the spend section totals, so both surfaces
/// agree per row.
pub(crate) fn human_span(started_raw: &str, finished_raw: &str) -> String {
    let started = format_stamp_human(started_raw);
    if finished_raw.trim().is_empty() {
        return format!("started {started}");
    }
    let finished = format_stamp_human(finished_raw);
    match attempt_minutes_secs(started_raw, finished_raw) {
        Some(mins) if mins >= 1.0 => {
            format!("started {started}, finished {finished} (took {mins:.1} min)")
        }
        Some(mins) => {
            format!(
                "started {started}, finished {finished} (took {:.0}s)",
                mins * 60.0
            )
        }
        None => format!("started {started}, finished {finished}"),
    }
}

/// Per-ticket spend rows in ascending ticket order (ticket #92). Pure
/// over the ledger so tests pin the math without the network.
pub(crate) fn spend_rows(ledger: &DispatchLedger) -> Vec<SpendRow> {
    let mut tickets: Vec<u64> = ledger.attempts.iter().map(|a| a.ticket).collect();
    tickets.sort_unstable();
    tickets.dedup();
    tickets
        .into_iter()
        .map(|ticket| {
            let mut rows: Vec<&DispatchAttempt> = ledger
                .attempts
                .iter()
                .filter(|a| a.ticket == ticket)
                .collect();
            rows.sort_by_key(|a| (a.attempt_no, a.id));
            let per_attempt: Vec<(u64, Option<f64>)> = rows
                .iter()
                .map(|a| {
                    (
                        a.attempt_no,
                        attempt_minutes_secs(&a.started_at, &a.finished_at),
                    )
                })
                .collect();
            let live = rows.iter().filter(|a| is_live_attempt(a)).count();
            let total_minutes = if per_attempt.iter().any(|(_, m)| m.is_none()) {
                None
            } else {
                Some(per_attempt.iter().map(|(_, m)| m.unwrap_or(0.0)).sum())
            };
            SpendRow {
                ticket,
                attempts: rows.len(),
                live,
                per_attempt,
                total_minutes,
            }
        })
        .collect()
}

/// One human spend line per ticket: minutes plus the shared cost
/// statement, so parallel tickets read as parallel lines.
pub(crate) fn spend_human_line(row: &SpendRow) -> String {
    let attempts = if row.attempts == 1 {
        "1 attempt".to_string()
    } else {
        format!("{} attempts", row.attempts)
    };
    let body = match row.total_minutes {
        Some(total) => {
            let parts: Vec<String> = row
                .per_attempt
                .iter()
                .map(|(n, m)| format!("a{n}: {:.2} min", m.unwrap_or(0.0)))
                .collect();
            format!("{total:.2} min total ({})", parts.join(", "))
        }
        None => "minutes pending".to_string(),
    };
    let live = if row.live > 0 {
        format!(" ({} live)", row.live)
    } else {
        String::new()
    };
    // `ticket N:` on purpose: the readable-views rule (ticket #90)
    // forbids `#`-led lines in human output, so the ticket reads as a
    // word, never as an internal ledger id.
    format!(
        "ticket {}: {attempts}{live}, {body}; {OUTCOME_COST_TEXT}",
        row.ticket
    )
}

pub(crate) fn spend_json(row: &SpendRow) -> serde_json::Value {
    serde_json::json!({
        "ticket": row.ticket,
        "attempts": row.attempts,
        "live": row.live,
        "total_minutes": row.total_minutes,
        "attempt_minutes": row.per_attempt.iter().map(|(n, m)| serde_json::json!({"attempt_no": n, "minutes": m})).collect::<Vec<_>>(),
        "cost_text": OUTCOME_COST_TEXT,
    })
}

pub fn cmd_dispatch_status(json: bool, all: bool) -> i32 {
    let state = dispatch_state_dir();
    let ledger = load_ledger(&state);
    let worktrees = run_git(&["worktree", "list"], None)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let stopped = state.join("STOP").is_file();
    if json {
        let wt_lines: Vec<&str> = worktrees.lines().collect();
        let memos: Vec<serde_json::Value> = ledger.decision_memos.iter().map(memo_json).collect();
        // Per-attempt idle facts ride beside the raw rows so scripts
        // decide resume-versus-alert on identical facts (ticket #86).
        let attempts: Vec<serde_json::Value> = ledger
            .attempts
            .iter()
            .map(|a| {
                let mut row = serde_json::to_value(a).unwrap_or(serde_json::Value::Null);
                if let Some(obj) = row.as_object_mut() {
                    obj.insert(
                        "idle_background".to_string(),
                        serde_json::Value::Bool(attempt_idle_background(
                            &ledger,
                            a.ticket,
                            a.attempt_no,
                        )),
                    );
                    obj.insert(
                        "background_running".to_string(),
                        serde_json::json!(attempt_background_running(
                            &ledger,
                            a.ticket,
                            a.attempt_no
                        )),
                    );
                }
                row
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({"attempts": attempts, "decision_memos": memos, "owned_tasks": ledger.owned_tasks, "abort_log": ledger.abort_log, "worktrees": wt_lines, "stopped": stopped, "timeouts": {"implement": implement_timeout_secs(None), "review": review_timeout_secs(None)}, "spend": spend_rows(&ledger).iter().map(spend_json).collect::<Vec<_>>()})
        );
    } else {
        // Human contract (ticket #90): an aligned-column table over live
        // attempts plus the most recent finished attempts (`--all` opts
        // into the full history), then a totals line carrying the loop
        // state. Internal ledger ids stay in `--json`; humans read slots.
        println!("== dispatch attempts ==");
        // Bounded waits (ticket #94): the effective bounds ride every
        // human status so an expiry's value is named where operators look.
        println!(
            "{}",
            timeout_bounds_line(implement_timeout_secs(None), review_timeout_secs(None))
        );
        // Pool level (ticket #92): the resolved slots and where they came
        // from ride the human status, so the opt-in state is visible
        // exactly where operators already look.
        {
            let state = dispatch_state_dir();
            let level = resolve_max_concurrent(None, &state).unwrap_or(CONCURRENCY_DEFAULT);
            println!("worker slots: {} ({})", level, concurrency_source(&state));
        }
        if ledger.attempts.is_empty() {
            println!("(none)");
        } else {
            let live: Vec<&DispatchAttempt> = ledger
                .attempts
                .iter()
                .filter(|a| is_live_attempt(a))
                .collect();
            let finished: Vec<&DispatchAttempt> = ledger
                .attempts
                .iter()
                .filter(|a| !is_live_attempt(a))
                .collect();
            let recent: Vec<&DispatchAttempt> = if all {
                finished.clone()
            } else {
                finished
                    .iter()
                    .rev()
                    .take(HISTORY_RECENT_LIMIT)
                    .copied()
                    .collect::<Vec<&DispatchAttempt>>()
                    .into_iter()
                    .rev()
                    .collect()
            };
            let shown: Vec<&DispatchAttempt> =
                live.iter().copied().chain(recent.iter().copied()).collect();
            // Column widths from the shown rows so the table aligns.
            let mut ticket_w = "TICKET".len();
            let mut attempt_w = "ATTEMPT".len();
            let mut status_w = "STATUS".len();
            let mut phase_w = "PHASE".len();
            let mut slot_w = "SLOT".len();
            let mut started_w = "STARTED".len();
            let cells: Vec<[String; 6]> = shown
                .iter()
                .map(|a| {
                    [
                        a.ticket.to_string(),
                        a.attempt_no.to_string(),
                        a.status.clone(),
                        attempt_phase(a).to_string(),
                        format!("T{}-a{}", a.ticket, a.attempt_no),
                        format_stamp_human(&a.started_at),
                    ]
                })
                .collect();
            for c in &cells {
                ticket_w = ticket_w.max(c[0].len());
                attempt_w = attempt_w.max(c[1].len());
                status_w = status_w.max(c[2].len());
                phase_w = phase_w.max(c[3].len());
                slot_w = slot_w.max(c[4].len());
                started_w = started_w.max(c[5].len());
            }
            let header = format!(
                "{:<ticket_w$} {:<attempt_w$} {:<status_w$} {:<phase_w$} {:<slot_w$} {:<started_w$}",
                "TICKET", "ATTEMPT", "STATUS", "PHASE", "SLOT", "STARTED",
            );
            println!("{}", header.trim_end());
            for (a, c) in shown.iter().zip(cells.iter()) {
                let mut extras = String::new();
                if is_resumable(a) {
                    extras.push_str(" resumable");
                }
                // Bounded-wait expiry (ticket #94): name the bound value
                // on the row so the expiry reads in status, both modes.
                if a.timed_out {
                    extras.push_str(&format!(" expired (timeout {}s)", a.timeout_secs));
                }
                if a.resumed > 0 {
                    extras.push_str(&format!(" resumed={}", a.resumed));
                }
                // Memo facts ride the attempt row (ticket #67): empty
                // when the attempt has no memos, so memo-less rows read
                // exactly like the header-padded columns plus extras.
                let memos = attempt_memos(&ledger, a.ticket, a.attempt_no);
                if !memos.is_empty() {
                    let pairs: Vec<String> = memos
                        .iter()
                        .map(|m| format!("{}={}", m.key, m.decision))
                        .collect();
                    extras.push_str(&format!(" memos={} ({})", memos.len(), pairs.join(", ")));
                }
                // Background tasks belong to the attempt but not its
                // current work: the attempt reads idle while they run
                // (ticket #86).
                if attempt_idle_background(&ledger, a.ticket, a.attempt_no) {
                    extras.push_str(&format!(
                        " idle (background running: {})",
                        attempt_background_running(&ledger, a.ticket, a.attempt_no)
                    ));
                }
                let line = format!(
                    "{:<ticket_w$} {:<attempt_w$} {:<status_w$} {:<phase_w$} {:<slot_w$} {:<started_w$}{}",
                    c[0], c[1], c[2], c[3], c[4], c[5], extras
                );
                println!("{}", line.trim_end());
            }
            if !all && finished.len() > HISTORY_RECENT_LIMIT {
                println!(
                    "showing live plus the most recent {} of {} finished attempts; full history: factory dispatch status --all.",
                    HISTORY_RECENT_LIMIT,
                    finished.len()
                );
            }
        }
        // Owned tasks read beside their attempts so an abort's scope is
        // visible where Engineer Eli already looks (ticket #86). Empty
        // ledgers print nothing new: old output stays byte-identical.
        if !ledger.owned_tasks.is_empty() {
            println!();
            println!("== owned tasks ==");
            for t in &ledger.owned_tasks {
                let owner = match t.parent {
                    Some(p) => format!(" owned-by={p}"),
                    None => String::new(),
                };
                println!(
                    "T{}-a{} {} {} {}{} effects={} undone={}",
                    t.ticket,
                    t.attempt,
                    t.name,
                    t.scope,
                    t.status,
                    owner,
                    t.effects.len(),
                    t.undone.len()
                );
            }
            if !ledger.abort_log.is_empty() {
                println!("abort order: {}", ledger.abort_log.join(", "));
            }
        }
        print_paused_copy(ledger.attempts.iter().any(is_resumable));
        print_status_legend(&ledger);
        println!();
        println!("== worktrees ==");
        print!("{worktrees}");
        if !worktrees.ends_with('\n') {
            println!();
        }
        let live_total = ledger
            .attempts
            .iter()
            .filter(|a| is_live_attempt(a))
            .count();
        let finished_total = ledger.attempts.len().saturating_sub(live_total);
        let live_counts = count_by_status(
            ledger
                .attempts
                .iter()
                .filter(|a| is_live_attempt(a))
                .map(|a| a.status.as_str()),
        );
        let finished_counts = count_by_status(
            ledger
                .attempts
                .iter()
                .filter(|a| !is_live_attempt(a))
                .map(|a| a.status.as_str()),
        );
        let live_words = if live_counts.is_empty() {
            "none".to_string()
        } else {
            counts_words(&live_counts)
        };
        let finished_words = if finished_counts.is_empty() {
            "none".to_string()
        } else {
            counts_words(&finished_counts)
        };
        let worktree_count = worktrees.lines().filter(|l| !l.trim().is_empty()).count();
        println!(
            "total: {} attempt(s) ({} live: {}; {} finished: {}) in {} worktree(s); loop: {}.",
            ledger.attempts.len(),
            live_total,
            live_words,
            finished_total,
            finished_words,
            worktree_count,
            if stopped { "STOPPED" } else { "running" }
        );
        // Per-ticket spend (ticket #92): one line per ticket in both
        // modes, so parallel spend never hides. Empty ledgers print
        // nothing new: old output stays byte-identical.
        let spend = spend_rows(&ledger);
        if !spend.is_empty() {
            println!();
            println!("== spend ==");
            // Measured and live rows are the signal: always listed.
            // Finished rows still pending measurement collapse to one
            // summary line (full list behind --all), so a long-finished
            // history never buries the minutes that exist.
            let mut pending = 0usize;
            for row in &spend {
                if row.total_minutes.is_some() || row.live > 0 || all {
                    println!("{}", spend_human_line(row));
                } else {
                    pending += 1;
                }
            }
            if pending > 0 {
                println!(
                    "{} ticket{} pending measurement; {OUTCOME_COST_TEXT}",
                    pending,
                    if pending == 1 { "" } else { "s" },
                );
            }
        }
    }
    0
}

pub fn cmd_dispatch_stop(json: bool) -> i32 {
    let state = dispatch_state_dir();
    if let Err(e) = std::fs::create_dir_all(&state) {
        eprintln!("dispatch: cannot create {}: {e}", state.display());
        return 1;
    }
    match std::fs::write(state.join("STOP"), "stopped\n") {
        Ok(()) => {
            println!("stopped");
            if json {
                println!("{{\"stopped\":true}}");
            }
            0
        }
        Err(e) => {
            eprintln!("dispatch: cannot write STOP: {e}");
            1
        }
    }
}

pub fn cmd_dispatch_resume(json: bool) -> i32 {
    let state = dispatch_state_dir();
    let stop = state.join("STOP");
    if stop.is_file() {
        if let Err(e) = std::fs::remove_file(&stop) {
            eprintln!("dispatch: cannot remove STOP: {e}");
            return 1;
        }
    }
    println!("resumed");
    if json {
        println!("{{\"stopped\":false}}");
    }
    0
}

/// Abort an attempt's current work bottom-up over fixture state. Prints the
/// unwind order as it goes; every undone effect persists before the next
/// begins so a kill resumes the same order. Owned experiment lines
/// (ticket #73) abort with the parent ticket: each owned line still
/// holding its work is marked aborted, its transcript marked, and its
/// worktree released — the same release discipline interruption follows.
/// Ownerless lines are fully independent and never touched.
pub fn cmd_dispatch_abort(ticket_raw: &str, background: bool, json: bool) -> i32 {
    let ticket = match parse_issue_number(ticket_raw) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("abort: {e}");
            return 1;
        }
    };
    let state = dispatch_state_dir();
    let mut ledger = match load_ledger_strict_for("abort", &state) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let plan = abort_plan(&ledger, ticket, background);
    // Owned lines answer to the parent ticket (ticket #73): every owned
    // fork still holding its line aborts with the parent — including when
    // the parent already failed and no task work remains to unwind.
    // Ownerless lines are fully independent and never touched.
    let owned_fork_idxs: Vec<usize> = ledger
        .forks
        .iter()
        .enumerate()
        .filter(|(_, f)| f.ticket == ticket && f.ownership == "owned" && f.status != "aborted")
        .map(|(i, _)| i)
        .collect();
    if plan.is_empty() && owned_fork_idxs.is_empty() {
        println!("Ticket {ticket}: nothing to abort.");
        if json {
            println!(
                "{}",
                serde_json::json!({"ticket": ticket, "aborted": [], "aborted_forks": [], "order": [], "background": background})
            );
        }
        return 0;
    }
    if plan.is_empty() {
        let names: Vec<String> = owned_fork_idxs
            .iter()
            .map(|&i| ledger.forks[i].name.clone())
            .collect();
        println!(
            "Ticket {ticket}: aborting owned fork line(s) ({} line(s)): {}.",
            names.len(),
            names.join(", ")
        );
    }
    let order_names: Vec<String> = plan
        .iter()
        .map(|&i| ledger.owned_tasks[i].name.clone())
        .collect();
    if background {
        println!(
            "Ticket {ticket}: aborting with background scope ({} task(s), bottom-up): {}.",
            plan.len(),
            order_names.join(", ")
        );
    } else {
        println!(
            "Ticket {ticket}: aborting current work ({} task(s), bottom-up): {}. Background tasks keep running.",
            plan.len(),
            order_names.join(", ")
        );
    }
    let mut undone_now: Vec<String> = Vec::new();
    for &idx in &plan {
        let effects: Vec<String> = ledger.owned_tasks[idx]
            .effects
            .iter()
            .rev()
            .cloned()
            .collect();
        let task_name = ledger.owned_tasks[idx].name.clone();
        for effect in effects {
            if ledger.owned_tasks[idx].undone.iter().any(|u| u == &effect) {
                continue;
            }
            ledger.owned_tasks[idx].undone.push(effect.clone());
            ledger.abort_log.push(effect.clone());
            undone_now.push(effect.clone());
            println!("  undid {effect} ({task_name})");
            if let Err(e) = save_ledger(&state, &ledger) {
                eprintln!("abort: {e}");
                return 1;
            }
            if std::env::var("FACTORY_KILL_ABORT_AT").as_deref() == Ok(effect.as_str()) {
                eprintln!("abort: simulated kill after {effect} — resume replays the same order");
                std::process::exit(1);
            }
        }
        ledger.owned_tasks[idx].status = "aborted".to_string();
        if let Err(e) = save_ledger(&state, &ledger) {
            eprintln!("abort: {e}");
            return 1;
        }
        println!("  aborted {task_name}");
    }
    let aborted_names: Vec<String> = plan
        .iter()
        .map(|&i| ledger.owned_tasks[i].name.clone())
        .collect();
    if !plan.is_empty() {
        println!(
            "Ticket {ticket}: aborted {} task(s) bottom-up.",
            aborted_names.len()
        );
    }
    let mut aborted_forks: Vec<String> = Vec::new();
    for &idx in &owned_fork_idxs {
        let name = ledger.forks[idx].name.clone();
        let slot = ledger.forks[idx].slot.clone();
        let log_path = ledger.forks[idx].log_path.clone();
        let worktree = PathBuf::from(ledger.forks[idx].worktree.clone());
        append_log(
            Path::new(&log_path),
            &format!("aborted with parent ticket {ticket} (slot {slot}) — owned line\n"),
        );
        ledger.forks[idx].status = "aborted".to_string();
        // Cleanup follows the owned line: the worktree is released here,
        // exactly as interruption releases it. Ownerless lines keep theirs.
        remove_worktree(&worktree);
        if let Err(e) = save_ledger(&state, &ledger) {
            eprintln!("abort: {e}");
            return 1;
        }
        println!("  aborted fork '{name}' (owned line, slot {slot})");
        aborted_forks.push(name);
    }
    if !aborted_forks.is_empty() {
        println!(
            "Ticket {ticket}: aborted {} owned fork line(s) with parent.",
            aborted_forks.len()
        );
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "ticket": ticket,
                "aborted": aborted_names,
                "aborted_forks": aborted_forks,
                "order": ledger.abort_log,
                "undone_now": undone_now,
                "background": background,
            })
        );
    }
    0
}

/// Plain-English legend for the statuses that read as errors but are not
/// (a reviewer asking for changes is the system working). Printed only for
/// statuses actually present in the ledger.
fn print_status_legend(ledger: &DispatchLedger) {
    let has = |st: &str| ledger.attempts.iter().any(|a| a.status == st);
    if has("review_failed") {
        println!(
            "review_failed = the reviewer asked for changes (or the merge was blocked), not a crash; read why: factory log <ticket>"
        );
    }
    if has("impl_failed") {
        println!(
            "impl_failed = the implement step did not finish (a spec-gate refusal shows up here too); read why: factory log <ticket>"
        );
    }
}
