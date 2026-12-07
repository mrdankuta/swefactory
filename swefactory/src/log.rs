//! `factory log`: ticket history on demand.

use super::*;

pub fn cmd_log(
    ticket_raw: &str,
    tail: usize,
    fork_sel: Option<&str>,
    transcript: bool,
    json: bool,
) -> i32 {
    let ticket = match parse_issue_number(ticket_raw) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("log: {e}");
            return 1;
        }
    };
    let state = dispatch_state_dir();
    let ledger = match load_ledger_strict_for("log", &state) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // Transcript read path: the latest attempt's conversation, not the log.
    // --fork selects a different history view, so the combination is refused
    // plainly rather than guessed at.
    if transcript {
        if fork_sel.is_some() {
            eprintln!("log: --transcript with --fork is not supported yet");
            return 1;
        }
        let mut latest: Vec<&DispatchAttempt> = ledger
            .attempts
            .iter()
            .filter(|a| a.ticket == ticket)
            .collect();
        latest.sort_by(|a, b| b.attempt_no.cmp(&a.attempt_no).then(b.id.cmp(&a.id)));
        match latest.first() {
            None => {
                if json {
                    println!("{}", serde_json::json!({"ticket": ticket, "attempts": []}));
                } else {
                    println!("Ticket {ticket}: no attempts yet.");
                }
                return 0;
            }
            Some(a) => {
                let tail_items = if tail == LOG_DEFAULT_TAIL {
                    TRANSCRIPT_DEFAULT_TAIL
                } else {
                    tail
                };
                return cmd_log_transcript(ticket, a, tail_items, json);
            }
        }
    }
    // Fork read path: addressable by name or number in daily commands.
    if let Some(sel) = fork_sel {
        let Some(f) = resolve_fork(&ledger, ticket, sel) else {
            let taken = fork_taken_names(&ledger, ticket);
            if taken.is_empty() {
                eprintln!("log: ticket #{ticket} has no forks");
            } else {
                eprintln!(
                    "log: no fork '{}' for ticket #{ticket} (taken: {})",
                    sel.trim(),
                    taken.join(", ")
                );
            }
            return 1;
        };
        let full = std::fs::read_to_string(Path::new(&f.log_path)).unwrap_or_default();
        let (shown, truncated) = log_tail(&full, tail);
        let (fork_facts, fork_facts_rev) = fork_facts_or_empty(&state);
        if json {
            let mut row = fork_json(f, &fork_facts, fork_facts_rev);
            row["transcript"] = serde_json::Value::String(shown);
            row["truncated"] = serde_json::Value::Bool(truncated);
            println!("{row}");
            return 0;
        }
        println!("{}", fork_summary(f, &fork_facts, fork_facts_rev));
        if shown.is_empty() {
            println!("(no transcript yet)");
        } else if tail == 0 {
            println!("Transcript (full):");
            print!("{shown}");
            if !shown.ends_with('\n') {
                println!();
            }
        } else {
            println!("Transcript (last {tail} lines):");
            print!("{shown}");
            if !shown.ends_with('\n') {
                println!();
            }
        }
        return 0;
    }
    let mut entries: Vec<&DispatchAttempt> = ledger
        .attempts
        .iter()
        .filter(|a| a.ticket == ticket)
        .collect();
    entries.sort_by(|a, b| b.attempt_no.cmp(&a.attempt_no).then(b.id.cmp(&a.id)));
    let mut ticket_forks: Vec<&ForkRecord> =
        ledger.forks.iter().filter(|f| f.ticket == ticket).collect();
    ticket_forks.sort_by_key(|a| a.fork_no);
    if entries.is_empty() && ticket_forks.is_empty() {
        if json {
            println!("{}", serde_json::json!({"ticket": ticket, "attempts": []}));
        } else {
            println!("Ticket {ticket}: no attempts yet.");
        }
        return 0;
    }

    // Read every transcript first so JSON mode carries the same facts.
    let mut rows: Vec<serde_json::Value> = Vec::with_capacity(entries.len());
    for a in &entries {
        let full = log_read_transcript(&state, a);
        let (shown, truncated) = log_tail(&full, tail);
        // Memo facts per attempt (ticket #67): the stored answers a hook
        // reuses on resume instead of re-asking. Empty for memo-less
        // attempts so old rows read exactly as before.
        let memos: Vec<serde_json::Value> = attempt_memos(&ledger, a.ticket, a.attempt_no)
            .iter()
            .map(|m| memo_json(m))
            .collect();
        // Machine verdict (ticket #105): the same tag-first decision the
        // human transcript shows. Null when no verdict recorded yet.
        let verdict = verdict_of_transcript(&full);
        // Live terminal (ticket #127): for attempts that may still be
        // running, read the recorded terminal's tail beside the ledger
        // transcript. Null when there is no terminal or it is unreadable.
        let live = if attempt_may_be_live(&a.status) && !a.terminal.is_empty() {
            live_terminal_tail(&a.terminal, tail)
        } else {
            None
        };
        rows.push(serde_json::json!({
            "ticket": a.ticket,
            "attempt": a.attempt_no,
            "slot": format!("T{}-a{}", a.ticket, a.attempt_no),
            "status": a.status,
            "summary": log_summary(a),
            "phase": attempt_phase(a),
            "verdict": verdict,
            "resumable": is_resumable(a),
            "resumed": a.resumed,
            "idle_background": attempt_idle_background(&ledger, a.ticket, a.attempt_no),
            "background_running": attempt_background_running(&ledger, a.ticket, a.attempt_no),
            "memos": memos,
            "base": a.base_commit,
            "head": a.head_commit,
            "started": a.started_at,
            "finished": a.finished_at,
            "exit_code": a.exit_code,
            "terminal": a.terminal,
            "backend": a.backend,
            "live_transcript": live,
            "transcript": shown,
            "truncated": truncated,
        }));
    }

    // Fork facts ride alongside attempt rows so machines and prose read
    // one story. Empty stays absent: unforked tickets keep the old shape.
    // Per-line figures come from the shared facts document (read-only).
    let (fork_facts, fork_facts_rev) = fork_facts_or_empty(&state);
    let fork_rows: Vec<serde_json::Value> = ticket_forks
        .iter()
        .map(|f| fork_json(f, &fork_facts, fork_facts_rev))
        .collect();
    if json {
        let mut out = serde_json::json!({"ticket": ticket, "attempts": rows});
        if !fork_rows.is_empty() {
            out["forks"] = serde_json::Value::Array(fork_rows);
        }
        println!("{out}");
        return 0;
    }

    println!(
        "Ticket {ticket} — {} attempt(s) (newest first).",
        rows.len()
    );
    for (i, row) in rows.iter().enumerate() {
        let attempt = row.get("attempt").and_then(|v| v.as_u64()).unwrap_or(0);
        let summary = row.get("summary").and_then(|v| v.as_str()).unwrap_or("");
        let base = row.get("base").and_then(|v| v.as_str()).unwrap_or("");
        let head = row.get("head").and_then(|v| v.as_str()).unwrap_or("");
        let started = row.get("started").and_then(|v| v.as_str()).unwrap_or("");
        let finished = row.get("finished").and_then(|v| v.as_str()).unwrap_or("");
        let transcript = row.get("transcript").and_then(|v| v.as_str()).unwrap_or("");
        let span = human_span(started, finished);
        let head_words = if head.is_empty() {
            "head (none yet)".to_string()
        } else {
            format!("head {head}")
        };
        println!("Attempt {attempt}: {summary}");
        println!("Base {base} -> {head_words}, {span}.");
        // Idle-with-background reads beside the attempt story so the log
        // names where the attempt halted the same way status does (#86).
        if row
            .get("idle_background")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let running = row
                .get("background_running")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            println!(
                "Attempt {attempt} is idle — background tasks still running ({running} running)."
            );
        }
        if let Some(memos) = row.get("memos").and_then(|v| v.as_array()) {
            if !memos.is_empty() {
                let pairs: Vec<String> = memos
                    .iter()
                    .map(|m| {
                        format!(
                            "{}={}",
                            m.get("key").and_then(|v| v.as_str()).unwrap_or("?"),
                            m.get("decision").and_then(|v| v.as_str()).unwrap_or("?")
                        )
                    })
                    .collect();
                println!(
                    "Decisions ({}, reused on resume instead of asking again): {}.",
                    memos.len(),
                    pairs.join(", ")
                );
            }
        }
        if transcript.is_empty() {
            println!("(no transcript yet)");
        } else if tail == 0 {
            println!("Transcript (full):");
            print!("{transcript}");
            if !transcript.ends_with('\n') {
                println!();
            }
        } else {
            println!("Transcript (last {tail} lines):");
            print!("{transcript}");
            if !transcript.ends_with('\n') {
                println!();
            }
        }
        // Live terminal (ticket #127): the running attempt's terminal
        // tail beside its ledger transcript, with the attach command.
        // Finished attempts skip this: their transcript already holds
        // everything the terminal printed.
        let terminal = row.get("terminal").and_then(|v| v.as_str()).unwrap_or("");
        let running = row
            .get("status")
            .and_then(|v| v.as_str())
            .is_some_and(attempt_may_be_live);
        if running && !terminal.is_empty() {
            match row.get("live_transcript").and_then(|v| v.as_str()) {
                Some(live) => {
                    println!("Live terminal {terminal} (hc attach {terminal} to take over):");
                    println!("{live}");
                }
                None => {
                    println!(
                        "Live terminal {terminal} is not readable right now (finished, or is hc installed?)."
                    );
                }
            }
        }
        if i + 1 < rows.len() {
            println!("---");
        }
    }
    for f in &ticket_forks {
        println!("{}", fork_summary(f, &fork_facts, fork_facts_rev));
    }
    print_paused_copy(entries.iter().any(|a| is_resumable(a)));
    0
}
