//! Fork-at-entry experiments: lineage, ownership, lifecycle, `factory fork`.

use super::*;

// ---------------------------------------------------------------------------
// FORK (ticket #80, spec #65 slice: fork creation + isolation)
//
// Experiments that start from full context without risking the original.
// `factory fork <ticket> --at <entry> --name <name>` roots a new
// experiment line at a parent attempt entry: the fork inherits the
// conversation prefix up to and including that entry (1-indexed transcript
// line), then continues independently in its own worktree, branch, slot,
// and log file. The parent transcript file is never written by a fork.
//
// Names are unique per ticket; collisions are rejected with the taken
// names shown so no existing experiment is ever hijacked. Forks are
// addressable by name or 1-based number (`--fork NAME|NUMBER` on `log`).
// ---------------------------------------------------------------------------

/// Fork names per ticket (oldest first): the collision message source.
pub(crate) fn fork_taken_names(ledger: &DispatchLedger, ticket: u64) -> Vec<String> {
    let mut names: Vec<String> = ledger
        .forks
        .iter()
        .filter(|f| f.ticket == ticket)
        .map(|f| f.name.clone())
        .collect();
    names.sort();
    names
}

/// Resolve a fork selector (exact name, else 1-based fork number) for one
/// ticket. Pure over the ledger: the seam tests assert both spellings.
pub(crate) fn resolve_fork<'a>(
    ledger: &'a DispatchLedger,
    ticket: u64,
    selector: &str,
) -> Option<&'a ForkRecord> {
    let sel = selector.trim();
    if let Some(f) = ledger
        .forks
        .iter()
        .find(|f| f.ticket == ticket && f.name == sel)
    {
        return Some(f);
    }
    if let Ok(n) = sel.parse::<u64>() {
        if n >= 1 {
            return ledger
                .forks
                .iter()
                .find(|f| f.ticket == ticket && f.fork_no == n);
        }
    }
    None
}

/// Plain-English fork-name validation: nonempty, `[A-Za-z0-9_-]` only.
pub(crate) fn validate_fork_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("fork: name must not be empty (--name <name>)".to_string());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return Err(format!(
            "fork: invalid name '{trimmed}' (use letters, digits, '_' , '-', '.')"
        ));
    }
    Ok(trimmed.to_string())
}

/// Exact prefix bytes: transcript lines 1..=entry (1-indexed, inclusive).
/// Lines join with `\n` plus a trailing newline so the fork log is a
/// well-formed prefix even when the parent lacks a trailing newline.
pub(crate) fn fork_prefix_slice(full: &str, entry: u64) -> String {
    let lines: Vec<&str> = full.lines().collect();
    let n = (entry as usize).min(lines.len());
    if n == 0 {
        return String::new();
    }
    lines[..n].join("\n") + "\n"
}

/// Documented per-ticket fork cap (ticket #81, spec #65): storage growth
/// is a visible decision, so the bound lives in user-facing copy (the
/// `Fork` help above) and in the refusal message, never silently.
/// A wide experiment tree is visibly more expensive than a single line.
pub const MAX_FORKS_PER_TICKET: u64 = 8;

/// The fork's full lineage chain oldest-first (ticket #81, spec #65).
/// Pre-lineage rows (ticket #80) carry no `lineage`, so the chain is
/// derived from the parent attempt + entry they already record.
pub(crate) fn fork_chain(f: &ForkRecord) -> Vec<ForkLineageLink> {
    if !f.lineage.is_empty() {
        return f.lineage.clone();
    }
    vec![ForkLineageLink {
        ticket: f.ticket,
        kind: "attempt".to_string(),
        no: f.parent_attempt,
        entry: f.parent_entry,
        name: String::new(),
    }]
}

/// Plain-English lineage, oldest-first, shared by human output and the
/// JSON `summary` so both modes carry identical facts.
pub(crate) fn fork_lineage_words(chain: &[ForkLineageLink]) -> String {
    let ticket = chain.first().map(|l| l.ticket).unwrap_or(0);
    let links: Vec<String> = chain
        .iter()
        .map(|l| {
            if l.kind == "fork" && !l.name.is_empty() {
                format!("fork '{}' entry {}", l.name, l.entry)
            } else {
                format!("attempt {} entry {}", l.no, l.entry)
            }
        })
        .collect();
    format!("from ticket #{ticket} {}", links.join(" -> "))
}

/// One compact figure word: strings read as-is, numbers/bools render
/// plainly, anything else falls back to compact JSON (never pretty).
pub(crate) fn fork_figure_word(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(_) | serde_json::Value::Bool(_) => value.to_string(),
        _ => serde_json::to_string(value).unwrap_or_else(|_| "?".to_string()),
    }
}

/// One per-line figure from the shared facts document (ticket #81,
/// spec #65 + spec #64): ticket-scoped `forks.<ticket>.<name>.<field>`
/// first, then unscoped `forks.<name>.<field>`. `None` is a missing
/// figure (plain not-recorded words, exit 0) - never synthesized,
/// never zero-filled.
pub(crate) fn fork_figure(
    facts: &serde_json::Value,
    ticket: u64,
    name: &str,
    field: &str,
) -> Option<String> {
    for path in [
        format!("forks/{ticket}/{name}/{field}"),
        format!("forks/{name}/{field}"),
    ] {
        if let Some(v) = facts_lookup(facts, &path) {
            return Some(fork_figure_word(v));
        }
    }
    None
}

/// Words shared by every human surface when a fork carries resume
/// history (ticket #82, spec #65); empty for never-resumed rows so old
/// output is byte-identical.
pub(crate) fn fork_resumed_suffix(f: &ForkRecord) -> String {
    if f.resumed == 0 {
        String::new()
    } else {
        format!(" Resumed from checkpoint {} time(s).", f.resumed)
    }
}

/// Ownership words (ticket #73): who this line answers to, or that it
/// answers to nothing. Shared by human output and the JSON `summary`
/// so both modes hold the identical fact.
pub(crate) fn fork_ownership_words(f: &ForkRecord) -> String {
    if f.ownership == "owned" {
        if f.parent_fork.is_empty() {
            format!("owned by attempt {}", f.parent_attempt)
        } else {
            format!("owned by fork '{}'", f.parent_fork)
        }
    } else {
        "ownerless".to_string()
    }
}

/// Abort words (ticket #73): only aborted owned lines carry them, so
/// every other row renders exactly as before. Shared by human output
/// and the JSON `summary` so both modes hold the identical fact.
pub(crate) fn fork_aborted_suffix(f: &ForkRecord) -> String {
    if f.status == "aborted" {
        " Aborted with parent task.".to_string()
    } else {
        String::new()
    }
}

/// Calm one-line experiment summary (ticket #81, spec #65): what line
/// this is, where it descends from (oldest-first), and its per-line
/// figures from the shared document. Missing figures read as
/// not-recorded, never zero-filled. The identical string ships in human
/// output and in the JSON `summary` so scripts reason about the same
/// tree a reader sees. Resume history (ticket #82) appends only for
/// resumed rows, so never-resumed lines render exactly as before.
/// Ownership (ticket #73) names the parent the line answers to, or
/// that it answers to nothing; aborted owned lines carry their abort
/// while every other row renders exactly as before.
pub(crate) fn fork_summary(f: &ForkRecord, facts: &serde_json::Value, revision: u64) -> String {
    let chain = fork_chain(f);
    let cost = fork_figure(facts, f.ticket, &f.name, "cost");
    let changed = fork_figure(facts, f.ticket, &f.name, "changed");
    let figures = match (cost, changed) {
        (Some(c), Some(ch)) => format!("cost {c}, changed {ch}"),
        (Some(c), None) => format!("cost {c}, changed not yet recorded"),
        (None, Some(ch)) => format!("cost not yet recorded, changed {ch}"),
        (None, None) => "cost not yet recorded, changed not yet recorded".to_string(),
    };
    format!(
        "Fork '{}' (#{}, {}): {}; {}; {} (shared facts rev {}).{}{}",
        f.name,
        f.fork_no,
        f.slot,
        fork_lineage_words(&chain),
        fork_ownership_words(f),
        figures,
        revision,
        fork_resumed_suffix(f),
        fork_aborted_suffix(f)
    )
}

/// One fork's machine-readable row (ticket #81, spec #65): the same
/// lineage chain oldest-first plus the same summary string and figures
/// the human line carries, so both modes hold identical facts.
pub(crate) fn fork_json(
    f: &ForkRecord,
    facts: &serde_json::Value,
    revision: u64,
) -> serde_json::Value {
    let chain = fork_chain(f);
    let lineage: Vec<serde_json::Value> = chain
        .iter()
        .map(|l| {
            serde_json::json!({
                "ticket": l.ticket,
                "kind": l.kind,
                "no": l.no,
                "entry": l.entry,
                "name": l.name,
            })
        })
        .collect();
    serde_json::json!({
        "ticket": f.ticket,
        "fork": f.name,
        "fork_no": f.fork_no,
        "name": f.name,
        "parent_attempt": f.parent_attempt,
        "parent_entry": f.parent_entry,
        "parent_fork": f.parent_fork,
        "ownership": f.ownership,
        "lineage": lineage,
        "slot": f.slot,
        "branch": f.branch,
        "worktree": f.worktree,
        "status": f.status,
        "resumed": f.resumed,
        "summary": fork_summary(f, facts, revision),
        "cost": fork_figure(facts, f.ticket, &f.name, "cost"),
        "changed": fork_figure(facts, f.ticket, &f.name, "changed"),
        "facts_revision": revision,
    })
}

/// Read-only shared-facts load for fork rendering (ticket #81): status
/// and log must never fail on facts trouble, so an unreadable document
/// degrades to empty at revision zero (figures not-recorded) instead
/// of erroring the read.
pub(crate) fn fork_facts_or_empty(state: &std::path::Path) -> (serde_json::Value, u64) {
    match load_facts_document(state) {
        Ok(doc) => (doc.facts, doc.revision),
        Err(_) => (serde_json::json!({}), 0),
    }
}

// ---------------------------------------------------------------------------
// FORK LIFECYCLE (ticket #82, spec #65 slice: replayability per line)
//
// A forked line replays exactly like a main line: `--interrupt` marks
// the line interrupted (resumable) and releases its worktree so resume
// recreates it; `--resume` continues the SAME line (never a new one)
// with its transcript preserved. Both are ledger + file operations on
// the recorded line — no issue-tracker calls, no subprocesses, no
// spend — so they stay hermetic. Landing is untouched: `release merge`
// only ever reads attempt branches, so no path lands a fork without
// the normal accept-and-land decision.
// ---------------------------------------------------------------------------

/// Mark one fork line interrupted (resumable), releasing its worktree so
/// the next `--resume` re-attaches it. Mirrors the dispatcher's attempt
/// interruption: the checkpoint line is already on disk, the ledger
/// reads interrupted, never failed. Refuses live-again lines (already
/// interrupted) instead of stacking markers.
pub(crate) fn interrupt_fork_line(
    state: &std::path::Path,
    ledger: &mut DispatchLedger,
    ticket: u64,
    idx: usize,
) -> i32 {
    let status = ledger.forks[idx].status.clone();
    let name = ledger.forks[idx].name.clone();
    if is_interrupted_status(&status) {
        eprintln!(
            "fork: '{name}' for ticket #{ticket} is already interrupted — resume it with `fork {ticket} --resume {name}`"
        );
        return 1;
    }
    if status != "forked" {
        eprintln!(
            "fork: '{name}' for ticket #{ticket} is not live (status {status}) — nothing to interrupt"
        );
        return 1;
    }
    let slot = ledger.forks[idx].slot.clone();
    let log_path = ledger.forks[idx].log_path.clone();
    let worktree = PathBuf::from(ledger.forks[idx].worktree.clone());
    append_log(
        Path::new(&log_path),
        &format!("interrupted during implement (slot {slot}) — resumable\n"),
    );
    ledger.forks[idx].status = "implement_interrupted".to_string();
    // The worktree is released here and recreated on resume — the same
    // release/re-attach discipline attempts follow, so abandoned lines
    // never pin storage beyond the per-ticket cap.
    remove_worktree(&worktree);
    if let Err(e) = save_ledger(state, ledger) {
        eprintln!("fork: {e}");
        return 1;
    }
    println!("fork '{name}' for ticket #{ticket} interrupted (slot {slot}) — resumable next pass");
    0
}

/// Resume one interrupted fork line: the same line continues its phase
/// with its transcript preserved, instead of branching a new line. The
/// slot gate holds (no resume is admitted past capacity), the released
/// worktree is re-attached on the recorded branch, and the checkpoint
/// line names the resume for the audit — mirroring `resume_ticket_attempt`
/// without its issue-tracker side effects (forks are local lines).
pub(crate) fn resume_fork_line(
    state: &std::path::Path,
    ledger: &mut DispatchLedger,
    ticket: u64,
    idx: usize,
    json: bool,
) -> i32 {
    let status = ledger.forks[idx].status.clone();
    let name = ledger.forks[idx].name.clone();
    if !is_interrupted_status(&status) {
        eprintln!(
            "fork: '{name}' for ticket #{ticket} is not interrupted (status {status}) — nothing to resume"
        );
        return 1;
    }
    // Slot gate: a resume is admitted exactly like fresh work — never
    // past capacity. Shared with attempts: the gate applies across all
    // lines of a ticket. Standalone command (no pass), so the level is
    // resolved fresh here (env/file/default): there is no pass-resolved
    // flag to thread (contrast resume_ticket_attempt, which takes the
    // pass's level). A `fork --resume --concurrency` flag is out of
    // contract.
    if dispatch_active(ledger) >= dispatch_max_concurrent() {
        eprintln!("fork: '{name}' resume deferred — slot gate at capacity");
        return 1;
    }
    let record_branch = ledger.forks[idx].branch.clone();
    let record_base = ledger.forks[idx].base_commit.clone();
    let record_log = ledger.forks[idx].log_path.clone();
    let slot = ledger.forks[idx].slot.clone();
    let wt = state.join("worktrees").join(&slot);
    // Re-attach the worktree the interruption released. The branch
    // survives every interruption, so resume re-attaches; a missing
    // branch (abandoned out-of-band, never observed, but cheap to
    // survive) is cut fresh from the recorded base.
    remove_worktree(&wt);
    let branch_exists = run_git(&["rev-parse", "--verify", "--quiet", &record_branch], None)
        .map(|o| o.status.success())
        .unwrap_or(false);
    let wt_s = wt.to_string_lossy().to_string();
    let base = if record_base.is_empty() {
        "HEAD".to_string()
    } else {
        record_base.clone()
    };
    let added = if branch_exists {
        run_git(&["worktree", "add", &wt_s, &record_branch], None)
    } else {
        run_git(
            &["worktree", "add", &wt_s, "-b", &record_branch, &base],
            None,
        )
    };
    match added {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            eprintln!(
                "fork: '{name}' resume worktree add failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            );
            return 1;
        }
        Err(e) => {
            eprintln!("fork: '{name}' resume worktree add failed: {e}");
            return 1;
        }
    }
    let n = ledger.forks[idx].resumed + 1;
    ledger.forks[idx].resumed = n;
    ledger.forks[idx].status = "forked".to_string();
    append_log(
        Path::new(&record_log),
        &format!(
            "resumed from implement checkpoint (slot {slot}, resume #{n}) — transcript preserved\n"
        ),
    );
    if let Err(e) = save_ledger(state, ledger) {
        eprintln!("fork: {e}");
        remove_worktree(&wt);
        return 1;
    }
    if json {
        let f = &ledger.forks[idx];
        println!(
            "{}",
            serde_json::json!({
                "ticket": ticket,
                "fork": f.name,
                "fork_no": f.fork_no,
                "name": f.name,
                "status": f.status,
                "resumed": f.resumed,
                "slot": f.slot,
                "branch": f.branch,
                "worktree": f.worktree,
            })
        );
        return 0;
    }
    println!("fork '{name}' for ticket #{ticket} resumed from implement checkpoint (resume #{n}) — continuing the same line, transcript preserved");
    0
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_fork(
    ticket_raw: &str,
    attempt_opt: Option<u64>,
    fork_sel: Option<&str>,
    entry_opt: Option<u64>,
    name_opt: Option<&str>,
    resume_sel: Option<&str>,
    interrupt_sel: Option<&str>,
    owned: bool,
    json: bool,
) -> i32 {
    let ticket = match parse_issue_number(ticket_raw) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("fork: {e}");
            return 1;
        }
    };
    let state = dispatch_state_dir();
    let mut ledger = match load_ledger_strict_for("fork", &state) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // Lifecycle modes (ticket #82) name exactly one line and combine
    // with nothing else: creation flags root a new line, lifecycle
    // flags continue one. Ownership (ticket #73) is a creation flag.
    if resume_sel.is_some() || interrupt_sel.is_some() {
        if attempt_opt.is_some()
            || fork_sel.is_some()
            || entry_opt.is_some()
            || name_opt.is_some()
            || owned
        {
            eprintln!(
                "fork: --resume/--interrupt name one line; creation flags (--attempt/--fork/--at/--name/--owned) root a new one, never both (ticket #{ticket})"
            );
            return 1;
        }
        if resume_sel.is_some() && interrupt_sel.is_some() {
            eprintln!(
                "fork: use either --resume NAME|NUMBER or --interrupt NAME|NUMBER, not both (ticket #{ticket})"
            );
            return 1;
        }
        let sel = resume_sel.or(interrupt_sel).unwrap_or("");
        let Some(idx) = ledger.forks.iter().position(|f| {
            f.ticket == ticket
                && (f.name == sel.trim() || sel.trim().parse::<u64>().ok() == Some(f.fork_no))
        }) else {
            let taken = fork_taken_names(&ledger, ticket);
            if taken.is_empty() {
                eprintln!("fork: ticket #{ticket} has no forks");
            } else {
                eprintln!(
                    "fork: no fork '{}' for ticket #{ticket} (taken: {})",
                    sel.trim(),
                    taken.join(", ")
                );
            }
            return 1;
        };
        if resume_sel.is_some() {
            return resume_fork_line(&state, &mut ledger, ticket, idx, json);
        }
        return interrupt_fork_line(&state, &mut ledger, ticket, idx);
    }
    let Some(entry) = entry_opt else {
        eprintln!("fork: --at ENTRY is required to root a new line (ticket #{ticket})");
        return 1;
    };
    let Some(name_raw) = name_opt else {
        eprintln!("fork: --name NAME is required to root a new line (ticket #{ticket})");
        return 1;
    };
    let name = match validate_fork_name(name_raw) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // Name collisions are rejected with the taken names shown; the failed
    // fork writes nothing, so no existing experiment is ever hijacked.
    let taken = fork_taken_names(&ledger, ticket);
    if taken.iter().any(|t| t == &name) {
        eprintln!(
            "fork: name '{name}' already taken for ticket #{ticket} (taken: {})",
            taken.join(", ")
        );
        return 1;
    }
    // One parent line only: --attempt and --fork together name no line.
    if attempt_opt.is_some() && fork_sel.is_some() {
        eprintln!(
            "fork: use either --attempt N or --fork NAME|NUMBER, not both (ticket #{ticket})"
        );
        return 1;
    }
    // Documented per-ticket cap (ticket #81, spec #65): past the cap the
    // fork is refused before anything is written - no ledger row, no
    // worktree, no branch, no log file. A wide experiment tree stays a
    // visible storage decision.
    let have_forks = ledger.forks.iter().filter(|f| f.ticket == ticket).count() as u64;
    if have_forks >= MAX_FORKS_PER_TICKET {
        eprintln!(
            "fork: ticket #{ticket} already has {have_forks} forks (cap {MAX_FORKS_PER_TICKET} per ticket); abandon or land one line before branching again"
        );
        return 1;
    }
    // Parent line: an attempt (explicit --attempt, else the newest
    // record) or a parent fork (--fork NAME|NUMBER for nested forks).
    // Either way the parent file is only READ here; the fork seeds its
    // own log file and the parent stays byte-identical.
    enum ForkParent {
        Attempt(DispatchAttempt),
        Fork(ForkRecord),
    }
    let parent: ForkParent = match fork_sel {
        Some(sel) => match resolve_fork(&ledger, ticket, sel) {
            Some(f) => ForkParent::Fork(f.clone()),
            None => {
                let taken = fork_taken_names(&ledger, ticket);
                if taken.is_empty() {
                    eprintln!("fork: ticket #{ticket} has no forks to fork from");
                } else {
                    eprintln!(
                        "fork: no fork '{}' for ticket #{ticket} (taken: {})",
                        sel.trim(),
                        taken.join(", ")
                    );
                }
                return 1;
            }
        },
        None => match attempt_opt {
            Some(no) => match ledger
                .attempts
                .iter()
                .filter(|a| a.ticket == ticket && a.attempt_no == no)
                .max_by_key(|a| a.id)
                .cloned()
            {
                Some(a) => ForkParent::Attempt(a),
                None => {
                    eprintln!("fork: no attempt {no} for ticket #{ticket} to fork from");
                    return 1;
                }
            },
            None => match ledger
                .attempts
                .iter()
                .filter(|a| a.ticket == ticket)
                .max_by_key(|a| (a.attempt_no, a.id))
                .cloned()
            {
                Some(a) => ForkParent::Attempt(a),
                None => {
                    eprintln!("fork: ticket #{ticket} has no attempts to fork from");
                    return 1;
                }
            },
        },
    };
    // Parent transcript, base candidates, and the lineage prefix the
    // child extends. A nested fork inherits its parent fork's prefix
    // (lines 1..=entry of the parent fork log) and records the parent
    // fork's full chain plus its own link, oldest-first.
    let (full, base_candidates, lineage_prefix, parent_fork_name, root_attempt, parent_desc) =
        match &parent {
            ForkParent::Attempt(a) => (
                log_read_transcript(&state, a),
                vec![a.head_commit.clone(), a.base_commit.clone()],
                Vec::new(),
                String::new(),
                a.attempt_no,
                format!("attempt {}", a.attempt_no),
            ),
            ForkParent::Fork(f) => (
                std::fs::read_to_string(Path::new(&f.log_path)).unwrap_or_default(),
                vec![f.base_commit.clone()],
                fork_chain(f),
                f.name.clone(),
                f.parent_attempt,
                format!("fork '{}'", f.name),
            ),
        };
    // Entry bound: 1-indexed into the parent line's transcript.
    let line_count = full.lines().count() as u64;
    if entry < 1 || entry > line_count {
        eprintln!(
            "fork: entry {entry} out of range for ticket #{ticket} {parent_desc} (transcript has {line_count} line(s); use --at 1..={line_count})"
        );
        return 1;
    }
    let fork_no = ledger
        .forks
        .iter()
        .filter(|f| f.ticket == ticket)
        .map(|f| f.fork_no)
        .max()
        .unwrap_or(0)
        + 1;
    let id = ledger
        .attempts
        .iter()
        .map(|a| a.id)
        .chain(ledger.forks.iter().map(|f| f.id))
        .max()
        .unwrap_or(0)
        + 1;
    let slot = format!("T{ticket}-fork-{name}");
    let branch = format!("factory/T{ticket}-fork-{name}");
    let wt = state.join("worktrees").join(&slot);
    let log_path = state
        .join("logs")
        .join(format!("T{ticket}-fork-{name}.log"));
    // Base follows the parent line (head, else base), but fixture ledgers
    // may name refs absent from the scratch repo: verify each candidate
    // and fall back to the local HEAD so the fork always roots somewhere.
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut base = String::new();
    for candidate in &base_candidates {
        if candidate.is_empty() {
            continue;
        }
        let valid = run_git(&["rev-parse", "--verify", "--quiet", candidate], Some(&cwd))
            .map(|o| o.status.success())
            .unwrap_or(false);
        if valid {
            base = candidate.clone();
            break;
        }
    }
    if base.is_empty() {
        base = git_head(&cwd);
    }
    let base = if base.is_empty() {
        "HEAD".to_string()
    } else {
        base
    };
    // Isolation: its own worktree on its own branch. A stale branch left
    // by a removed worktree is reused, never force-moved.
    let wt_s = wt.to_string_lossy().to_string();
    let branch_exists = run_git(&["rev-parse", "--verify", "--quiet", &branch], None)
        .map(|o| o.status.success())
        .unwrap_or(false);
    let added = if branch_exists {
        run_git(&["worktree", "add", &wt_s, &branch], None)
    } else {
        run_git(&["worktree", "add", &wt_s, "-b", &branch, &base], None)
    };
    match added {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            eprintln!(
                "fork: worktree add failed for ticket #{ticket} fork '{name}': {}",
                String::from_utf8_lossy(&o.stderr).trim()
            );
            return 1;
        }
        Err(e) => {
            eprintln!("fork: worktree add failed for ticket #{ticket} fork '{name}': {e}");
            return 1;
        }
    }
    // Seed the fork log with the inherited prefix; the parent file stays
    // byte-identical (only read above, never written).
    let prefix = fork_prefix_slice(&full, entry);
    if let Err(e) = std::fs::create_dir_all(state.join("logs"))
        .map_err(|e| format!("cannot create {}: {e}", state.join("logs").display()))
        .and_then(|()| {
            std::fs::write(&log_path, &prefix)
                .map_err(|e| format!("cannot write fork log {}: {e}", log_path.display()))
        })
    {
        eprintln!("fork: {e}");
        remove_worktree(&wt);
        return 1;
    }
    // The child's chain is the parent line's full chain plus its own
    // link, oldest-first: a direct fork links the attempt, a nested fork
    // links the parent fork. `parent_attempt` stays the root attempt so
    // pre-lineage readers keep their meaning.
    let mut lineage = lineage_prefix;
    match &parent {
        ForkParent::Attempt(a) => lineage.push(ForkLineageLink {
            ticket,
            kind: "attempt".to_string(),
            no: a.attempt_no,
            entry,
            name: String::new(),
        }),
        ForkParent::Fork(f) => lineage.push(ForkLineageLink {
            ticket,
            kind: "fork".to_string(),
            no: f.fork_no,
            entry,
            name: f.name.clone(),
        }),
    }
    let lineage_rows: Vec<serde_json::Value> = lineage
        .iter()
        .map(|l| {
            serde_json::json!({
                "ticket": l.ticket,
                "kind": l.kind,
                "no": l.no,
                "entry": l.entry,
                "name": l.name,
            })
        })
        .collect();
    let ownership = if owned {
        "owned".to_string()
    } else {
        "ownerless".to_string()
    };
    let record = ForkRecord {
        id,
        ticket,
        fork_no,
        name: name.clone(),
        parent_attempt: root_attempt,
        parent_entry: entry,
        parent_fork: parent_fork_name.clone(),
        lineage,
        ownership: ownership.clone(),
        slot: slot.clone(),
        branch: branch.clone(),
        worktree: wt_s.clone(),
        log_path: log_path.to_string_lossy().into_owned(),
        base_commit: base.clone(),
        started_at: now_stamp(),
        status: "forked".to_string(),
        resumed: 0,
    };
    ledger.forks.push(record);
    if let Err(e) = save_ledger(&state, &ledger) {
        eprintln!("fork: {e}");
        remove_worktree(&wt);
        let _ = std::fs::remove_file(&log_path);
        return 1;
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "ticket": ticket,
                "fork": name,
                "fork_no": fork_no,
                "name": name,
                "parent_attempt": root_attempt,
                "parent_entry": entry,
                "parent_fork": parent_fork_name,
                "ownership": ownership,
                "lineage": lineage_rows,
                "slot": slot,
                "branch": branch,
                "worktree": wt_s,
            })
        );
        return 0;
    }
    println!(
        "Forked ticket #{ticket} {parent_desc} entry {entry} into fork '{name}' (#{fork_no}, slot {slot}).",
    );
    println!("Branch {branch} at {wt_s}.");
    0
}
