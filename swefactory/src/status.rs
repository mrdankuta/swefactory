//! `factory status` and the strict ledger reader.

use super::*;

/// Strict ledger read shared by the read-only observers (`status`, `log`):
/// unlike the dispatch loop's lenient default-empty load, an observer must
/// say loudly when there is nothing readable to observe. Missing file and
/// corrupt JSON both fail with the ledger path and the cause named. Never
/// writes.
pub(crate) fn load_ledger_strict_for(
    cmd: &str,
    state: &std::path::Path,
) -> Result<DispatchLedger, String> {
    let path = ledger_path(state);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("{cmd}: cannot read ledger {}: {e}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|e| format!("{cmd}: cannot parse ledger {}: {e}", path.display()))
}

pub(crate) fn load_ledger_strict(state: &std::path::Path) -> Result<DispatchLedger, String> {
    load_ledger_strict_for("status", state)
}

pub fn cmd_status(json: bool) -> i32 {
    let state = dispatch_state_dir();
    let ledger = match load_ledger_strict(&state) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let version = env!("CARGO_PKG_VERSION");
    let dest = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut files_present = Vec::new();
    let mut files_missing = Vec::new();
    for rel in STATUS_PROJECT_FILES {
        if dest.join(rel).is_file() {
            files_present.push(rel.to_string());
        } else {
            files_missing.push(rel.to_string());
        }
    }
    let project_present = files_missing.is_empty();
    let train = load_open_train(&state);
    let stopped = state.join("STOP").is_file();

    // Per-attempt facts: exactly what the dispatcher tracks, with the slot
    // derived the same way the dispatcher derives it (T<ticket>-a<attempt>).
    // `verdict` (ticket #105) carries the same tag-first decision the human
    // transcript shows, so machines and Bea read one fact. Null when no
    // verdict was recorded yet.
    let attempts: Vec<serde_json::Value> = ledger
        .attempts
        .iter()
        .map(|a| {
            let verdict = verdict_of_transcript(&log_read_transcript(&state, a));
            serde_json::json!({
                "ticket": a.ticket,
                "attempt": a.attempt_no,
                "slot": format!("T{}-a{}", a.ticket, a.attempt_no),
                "status": a.status,
                "phase": attempt_phase(a),
                "verdict": verdict,
                "resumable": is_resumable(a),
                "resumed": a.resumed,
                "idle_background": attempt_idle_background(&ledger, a.ticket, a.attempt_no),
                "background_running": attempt_background_running(&ledger, a.ticket, a.attempt_no),
                "base": a.base_commit,
                "head": a.head_commit,
                "started": a.started_at,
                "finished": a.finished_at,
            })
        })
        .collect();
    let train_value = match &train {
        None => serde_json::json!({"open": false}),
        Some(t) => {
            let head = train_head(&t.branch);
            let members = member_branches(&ledger, &t.branch);
            serde_json::json!({
                "open": true,
                "train": t.branch,
                "base": t.base_commit,
                "status": t.status,
                "head": head,
                "members": members,
            })
        }
    };

    // Fork facts ride alongside attempt rows with identical lineage in
    // both modes. Empty stays present-but-empty: machines see one shape.
    // Per-line figures come from the shared facts document (read-only).
    let (fork_facts, fork_facts_rev) = fork_facts_or_empty(&state);
    let fork_rows: Vec<serde_json::Value> = ledger
        .forks
        .iter()
        .map(|f| fork_json(f, &fork_facts, fork_facts_rev))
        .collect();
    if json {
        let mut files_map = serde_json::Map::new();
        for rel in STATUS_PROJECT_FILES {
            files_map.insert(
                rel.to_string(),
                serde_json::Value::Bool(!files_missing.iter().any(|m| m == rel)),
            );
        }
        println!(
            "{}",
            serde_json::json!({
                "version": version,
                "project": {
                    "present": project_present,
                    "files": files_map,
                    "missing": files_missing,
                },
                "train": train_value,
                "attempts": attempts,
                "forks": fork_rows,
                "stopped": stopped,
            })
        );
        return 0;
    }

    println!("factory {version}");
    if project_present {
        println!(
            "project: factory project files present ({}).",
            files_present.join(", ")
        );
    } else {
        println!(
            "project: not a fully seeded factory project (missing: {}).",
            files_missing.join(", ")
        );
    }
    match &train {
        None => println!("train: no open train."),
        Some(t) => {
            let head = train_value
                .get("head")
                .and_then(|h| h.as_str())
                .unwrap_or("");
            let members = train_value
                .get("members")
                .and_then(|m| m.as_array())
                .map(|m| m.len())
                .unwrap_or(0);
            let head_words = if head.is_empty() {
                "head not present locally".to_string()
            } else {
                format!("head {}", head.chars().take(8).collect::<String>())
            };
            println!(
                "train: release train {} is open and waiting for your merge ({head_words}, {members} member branches).",
                t.branch
            );
        }
    }
    // Human contract (ticket #90): version, project files, open train,
    // live attempts, loop state — plus a compact finished-history summary.
    // Full per-ticket history stays behind `factory log <ticket>`.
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
    if live.is_empty() {
        if ledger.attempts.is_empty() {
            println!("attempts: no attempts yet.");
        } else {
            println!("attempts: no live attempts.");
        }
    } else {
        for a in &live {
            let slot = format!("T{}-a{}", a.ticket, a.attempt_no);
            let suffix = resumed_suffix(a);
            match a.status.as_str() {
                "impl_running" => println!(
                    "Ticket {} attempt {} is being implemented (slot {}, started {}).{}",
                    a.ticket, a.attempt_no, slot, format_stamp_human(&a.started_at), suffix
                ),
                "review_running" => println!(
                    "Ticket {} attempt {} is being reviewed (slot {}, started {}).{}",
                    a.ticket, a.attempt_no, slot, format_stamp_human(&a.started_at), suffix
                ),
                s if is_interrupted_status(s) => println!(
                    "Ticket {} attempt {} interrupted during {} (slot {}, started {}, resumable).{}",
                    a.ticket,
                    a.attempt_no,
                    attempt_phase(a),
                    slot,
                    format_stamp_human(&a.started_at),
                    suffix
                ),
                other => {
                    println!(
                        "Ticket {} attempt {} finished: {other} (slot {}, {}).{}",
                        a.ticket,
                        a.attempt_no,
                        slot,
                        human_span(&a.started_at, &a.finished_at),
                        suffix
                    );
                }
            }
            // Idle-with-background reads beside the attempt line so Bea
            // never mistakes a background-only attempt for breakage
            // (ticket #86 rework of #69). Silent when the attempt owns
            // no owned tasks.
            if attempt_idle_background(&ledger, a.ticket, a.attempt_no) {
                println!(
                    "Ticket {} attempt {} is idle — background tasks still running ({} running).",
                    a.ticket,
                    a.attempt_no,
                    attempt_background_running(&ledger, a.ticket, a.attempt_no)
                );
            }
        }
    }
    if !ledger.forks.is_empty() {
        for f in &ledger.forks {
            println!("{}", fork_summary(f, &fork_facts, fork_facts_rev));
        }
    }
    print_paused_copy(ledger.attempts.iter().any(is_resumable));
    if finished.is_empty() {
        println!(
            "history: (none) \u{2014} no finished attempts yet. Full per-ticket history: factory log <ticket>."
        );
    } else {
        let counts = count_by_status(finished.iter().map(|a| a.status.as_str()));
        println!(
            "history: {} finished ({}).",
            finished.len(),
            counts_words(&counts)
        );
        println!("recent (newest first):");
        for a in finished.iter().rev().take(HISTORY_RECENT_LIMIT) {
            println!(
                "  T{}-a{} {} ({}).",
                a.ticket,
                a.attempt_no,
                a.status,
                human_span(&a.started_at, &a.finished_at)
            );
        }
        println!("Full per-ticket history: factory log <ticket>.");
    }
    if stopped {
        println!("loop: STOPPED");
    } else {
        println!("loop: running");
    }
    0
}

// ---------------------------------------------------------------------------
// LOG (ticket #25, spec #23 slice: ticket history on demand)
//
// Per-attempt entries newest-first with the outcome summary (the story)
// before the transcript tail (the evidence). Transcripts are the same
// logs-dir files the dispatcher writes: the ledger's implement log path
// plus the sibling per-attempt review log, which the ledger does not
// record. Strictly read-only: fs::read only, no writes, no git/gh calls.
// ---------------------------------------------------------------------------

/// Bea-readable one-line outcome for an attempt: the cause before evidence.
/// Shared by human and JSON modes so no fact lives only in prose.
pub(crate) fn log_summary(a: &DispatchAttempt) -> String {
    let slot = format!("T{}-a{}", a.ticket, a.attempt_no);
    let base = match a.status.as_str() {
        "impl_running" => format!(
            "Ticket {} attempt {} is being implemented (slot {}, started {}).",
            a.ticket,
            a.attempt_no,
            slot,
            format_stamp_human(&a.started_at)
        ),
        "review_running" => format!(
            "Ticket {} attempt {} is being reviewed (slot {}, started {}).",
            a.ticket,
            a.attempt_no,
            slot,
            format_stamp_human(&a.started_at)
        ),
        "impl_done" => format!(
            "Ticket {} attempt {} finished implement, awaiting review (slot {}).",
            a.ticket, a.attempt_no, slot
        ),
        "impl_failed" => format!(
            "Ticket {} attempt {} failed during implement (exit {}).",
            a.ticket, a.attempt_no, a.exit_code
        ),
        "review_done" => format!(
            "Ticket {} attempt {} passed review (slot {}).",
            a.ticket, a.attempt_no, slot
        ),
        "review_failed" => format!(
            "Ticket {} attempt {} failed review: changes requested or merge blocked.",
            a.ticket, a.attempt_no
        ),
        s if is_interrupted_status(s) => format!(
            "Ticket {} attempt {} interrupted during {} (slot {}, resumable).",
            a.ticket,
            a.attempt_no,
            attempt_phase(a),
            slot
        ),
        other => format!(
            "Ticket {} attempt {} finished: {other} (slot {}).",
            a.ticket, a.attempt_no, slot
        ),
    };
    format!("{base}{}", resumed_suffix(a))
}
