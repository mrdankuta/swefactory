//! Attempt lifecycle: phases, resume, worker plan, and the single dispatch pass.

use super::*;

pub(crate) fn finish_attempt(
    state: &std::path::Path,
    shared: &SharedLedger,
    idx: usize,
    status: &str,
    exit_code: i32,
) {
    {
        let mut ledger = lock_ledger(shared);
        ledger.attempts[idx].status = status.to_string();
        ledger.attempts[idx].exit_code = exit_code;
        ledger.attempts[idx].finished_at = now_stamp();
    }
    if let Err(e) = save_shared_ledger(state, shared) {
        eprintln!("dispatch: {e}");
    }
}

/// Reap stale leases at pass start (ticket #61, spec #59): any record
/// still reading running while this pass holds the lock belongs to a dead
/// worker (kill -9, reboot, STOP between passes) — no live pass can exist
/// beside the lock holder. Reaping marks it `{phase}_interrupted`
/// (resumable) with an audible log line and ticket comment, and never
/// deletes anything. Skipped under dry-run, which writes nothing.
pub(crate) fn reap_stale_leases(state: &std::path::Path, ledger: &mut DispatchLedger) -> usize {
    let mut reaped = 0;
    for i in 0..ledger.attempts.len() {
        let status = ledger.attempts[i].status.clone();
        if status != "impl_running" && status != "review_running" {
            continue;
        }
        let phase = attempt_phase(&ledger.attempts[i]).to_string();
        let ticket = ledger.attempts[i].ticket;
        let attempt_no = ledger.attempts[i].attempt_no;
        let slot = format!("T{ticket}-a{attempt_no}");
        let log_path = ledger.attempts[i].log_path.clone();
        append_log(
            Path::new(&log_path),
            &format!(
                "lease expired during {phase} (slot {slot}, stale worker) — marked resumable\n"
            ),
        );
        ledger.attempts[i].status = format!("{phase}_interrupted");
        ledger.attempts[i].finished_at = now_stamp();
        println!(
            "dispatch: #{ticket} attempt {attempt_no} stale (was {status}) — marked {phase}_interrupted (resumable)"
        );
        gh_comment(
            ticket,
            &format!("DISPATCH: attempt {attempt_no} lease expired during {phase} (stale worker) — marked resumable; the next pass resumes from the checkpoint."),
        );
        reaped += 1;
    }
    if reaped > 0 {
        if let Err(e) = save_ledger(state, ledger) {
            eprintln!("dispatch: {e}");
        }
    }
    reaped
}

/// Mark the checkpointed attempt interrupted (resumable) after a kill
/// mid-tool (ticket #60, spec #59): the phase on the record names where it
/// stopped, the status stays visibly distinct from failed, the ticket keeps
/// its ready label so the next pass resumes, and the worktree is released
/// (resume recreates it from the recorded phase). Counts as attempted.
pub(crate) fn interrupt_attempt(
    state: &std::path::Path,
    shared: &SharedLedger,
    idx: usize,
    log_path: &std::path::Path,
    worktree: &std::path::Path,
    ticket: u64,
    phase: &str,
) -> TicketOutcome {
    let attempt_no = lock_ledger(shared).attempts[idx].attempt_no;
    let slot = format!("T{ticket}-a{attempt_no}");
    append_log(
        log_path,
        &format!("interrupted during {phase} (slot {slot}) — resumable\n"),
    );
    {
        let mut ledger = lock_ledger(shared);
        ledger.attempts[idx].status = format!("{phase}_interrupted");
        ledger.attempts[idx].finished_at = now_stamp();
    }
    if let Err(e) = save_shared_ledger(state, shared) {
        eprintln!("dispatch: {e}");
    }
    println!("  interrupted during {phase} — resumable next pass");
    gh_comment(
        ticket,
        &format!(
            "DISPATCH: attempt {attempt_no} interrupted during {phase} (resumable) — the next pass resumes from the checkpoint."
        ),
    );
    remove_worktree(worktree);
    TicketOutcome::Done
}

/// Settle a bounded-wait expiry (ticket #94): the worker tree is already
/// dead (killed by the wait), so the row becomes a resumable checkpoint via
/// the same path as any interruption — never failed, never a stuck running
/// lease. The bound value is named in the log line, the ticket comment,
/// and stdout, and recorded on the row (`timed_out` + `timeout_secs`) so
/// status output names it in both modes. The next pass resumes from the
/// checkpoint through the existing reaper/resume path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn expire_attempt(
    state: &std::path::Path,
    shared: &SharedLedger,
    idx: usize,
    log_path: &std::path::Path,
    worktree: &std::path::Path,
    ticket: u64,
    phase: &str,
    timeout_secs: u64,
) -> TicketOutcome {
    let attempt_no = lock_ledger(shared).attempts[idx].attempt_no;
    let slot = format!("T{ticket}-a{attempt_no}");
    append_log(
        log_path,
        &format!("expired: {phase} timed out after {timeout_secs}s (phase timeout {timeout_secs}s exceeded, worker killed) — resumable\n"),
    );
    {
        let mut ledger = lock_ledger(shared);
        ledger.attempts[idx].status = format!("{phase}_interrupted");
        ledger.attempts[idx].finished_at = now_stamp();
        ledger.attempts[idx].timed_out = true;
        ledger.attempts[idx].timeout_secs = timeout_secs;
    }
    if let Err(e) = save_shared_ledger(state, shared) {
        eprintln!("dispatch: {e}");
    }
    println!("  {phase} timed out after {timeout_secs}s (slot {slot}, worker killed) — resumable next pass");
    gh_comment(
        ticket,
        &format!("DISPATCH: attempt {attempt_no} timed out during {phase} after {timeout_secs}s (phase timeout {timeout_secs}s exceeded, worker killed) — the next pass resumes from the checkpoint."),
    );
    remove_worktree(worktree);
    TicketOutcome::Done
}
/// Phase context for one attempt run (ticket #61, spec #59): everything a
/// pass needs to (re)run phases, whether the attempt is fresh or resumed
/// from its checkpoint.
pub(crate) struct PhaseCtx {
    pub(crate) ticket: u64,
    pub(crate) attempt_no: u64,
    pub(crate) id: u64,
    pub(crate) slot: String,
    pub(crate) branch: String,
    pub(crate) base: String,
    pub(crate) title: String,
    pub(crate) spec_label: String,
    pub(crate) log_path: PathBuf,
    pub(crate) wt: PathBuf,
    pub(crate) tmpdir: PathBuf,
    pub(crate) open_train_branch: String,
    pub(crate) max_attempts: u64,
    /// Effective bounded-wait values (ticket #94): implement/review secs.
    pub(crate) implement_timeout_secs: u64,
    pub(crate) review_timeout_secs: u64,
    /// SPEC-APPROVED freeze hash for `{{SPEC_FREEZE}}` (ticket #106):
    /// `None` when the ticket links no frozen spec — referencing the
    /// placeholder then fails composition naming the key.
    pub(crate) spec_freeze: Option<String>,
    /// Experiment (ticket #125): implement inside `hc run --bg` instead
    /// of a one-shot `pi -p` subprocess.
    pub(crate) persistent_terminal: bool,
    /// Remote builder (ticket #128): machine for the persistent terminal.
    pub(crate) on_machine: Option<String>,
}

/// Run attempt phases from `start_phase` onward (ticket #61, spec #59).
/// Fresh attempts start at implement (plan checkpoints before this call);
/// resumes start at their checkpointed phase, so completed phases are not
/// repeated — the same record, log file, and slot continue. Unknown phases
/// replay from implement, the safe superset.
pub(crate) fn run_attempt_phases(
    state: &std::path::Path,
    shared: &SharedLedger,
    idx: usize,
    ctx: &PhaseCtx,
    start_phase: &str,
    brief: &str,
) -> TicketOutcome {
    let ticket = ctx.ticket;
    let attempt_no = ctx.attempt_no;
    let id = ctx.id;
    let max_attempts = ctx.max_attempts;
    let slot = ctx.slot.as_str();
    let branch = ctx.branch.as_str();
    let base = ctx.base.as_str();
    let title = ctx.title.as_str();
    let spec_label = ctx.spec_label.as_str();
    let open_train_branch = ctx.open_train_branch.as_str();
    let log_path = ctx.log_path.as_path();
    let wt = ctx.wt.as_path();
    let tmpdir = ctx.tmpdir.as_path();
    let implement_timeout = std::time::Duration::from_secs(ctx.implement_timeout_secs);
    let review_timeout = std::time::Duration::from_secs(ctx.review_timeout_secs);
    let from = ATTEMPT_PHASES
        .iter()
        .position(|p| *p == start_phase)
        .unwrap_or(1);
    let _ = std::fs::write(wt.join(".factory-brief.md"), brief);
    let build_prompt = PathBuf::from(".pi/prompts/build.md");
    if build_prompt.is_file() {
        if let Ok(prefix) = std::fs::read_to_string(&build_prompt) {
            // PromptArgs (ticket #106): the template interpolates, the
            // brief body stays verbatim. A bad template settles the attempt
            // loudly instead of running the worker on a silently raw prompt.
            let build_args = PromptArgs::new(Some(ctx.base.clone()), None, ctx.spec_freeze.clone());
            match compose_prompt_template(&prefix, &build_args) {
                Ok(composed) => {
                    let _ =
                        std::fs::write(wt.join(".factory-prompt.md"), format!("{composed}{brief}"));
                }
                Err(e) => {
                    eprintln!("dispatch: prompt template: {e}");
                    gh_comment(ticket, &format!("DISPATCH: prompt template error (attempt {attempt_no}/{max_attempts}): {e}"));
                    finish_attempt(state, shared, idx, "impl_failed", 1);
                    remove_worktree(wt);
                    return TicketOutcome::Done;
                }
            }
        }
    }
    let prompt = std::fs::read_to_string(wt.join(".factory-prompt.md"))
        .unwrap_or_else(|_| brief.to_string());
    if from <= 1 {
        append_log(
            log_path,
            &format!("dispatch attempt {slot} implement base={base} branch={branch}\n"),
        );
        // Implement checkpoint: committed before the implementer runs.
        // On failure settle as interrupted at the last committed phase
        // (ticket #75) — never leave the activated row running.
        if let Err(e) = checkpoint_phase(state, shared, idx, "implement") {
            eprintln!("dispatch: {e}");
            append_log(log_path, &format!("checkpoint implement failed: {e}\n"));
            let phase = attempt_phase(&lock_ledger(shared).attempts[idx]).to_string();
            return interrupt_attempt(state, shared, idx, log_path, wt, ticket, &phase);
        }
        if simulated_kill_phase("implement") {
            return interrupt_attempt(state, shared, idx, log_path, wt, ticket, "implement");
        }
        println!(
            "  implement: pi -p (slot {slot}, timeout {}s)",
            ctx.implement_timeout_secs
        );
        // Persistent-terminal experiment (ticket #125): the same prompt
        // runs inside `hc run --bg` and stays attachable; otherwise the
        // historical one-shot subprocess path is unchanged.
        let implement_outcome = if ctx.persistent_terminal {
            let mut terminal = String::new();
            let outcome = run_phase_hc(
                &pi_bin(),
                &["-p", &prompt],
                wt,
                slot,
                log_path,
                "implement",
                id,
                ticket,
                ctx.attempt_no,
                implement_timeout,
                ctx.on_machine.as_deref(),
                &mut terminal,
            );
            // Record the terminal on the row at spawn (ticket #127):
            // `log` and the board surface liveness even when the
            // dispatcher never returns to this pass.
            if !terminal.is_empty() {
                lock_ledger(shared).attempts[idx].terminal = terminal;
                if let Err(e) = save_shared_ledger(state, shared) {
                    eprintln!("dispatch: cannot record terminal: {e}");
                }
            }
            outcome
        } else {
            run_phase(
                &HostBackend,
                &pi_bin(),
                &["-p", &prompt],
                wt,
                slot,
                tmpdir,
                log_path,
                "implement",
                id,
                ticket,
                Some(implement_timeout),
            )
        };
        match implement_outcome {
            PhaseResult::TimedOut(_) => {
                return expire_attempt(
                    state,
                    shared,
                    idx,
                    log_path,
                    wt,
                    ticket,
                    "implement",
                    ctx.implement_timeout_secs,
                );
            }
            PhaseResult::Failure(_) => {
                println!("  implement failed — will retry next pass");
                gh_comment(ticket, &format!("DISPATCH: implementer failed (attempt {attempt_no}/{max_attempts}). Log kept in dispatcher state."));
                finish_attempt(state, shared, idx, "impl_failed", 1);
                remove_worktree(wt);
                return TicketOutcome::Done;
            }
            PhaseResult::Success(_) => {}
        }
    }
    if from <= 2 {
        println!("  verify: check adapter");
        let adapter = std::env::var_os("FACTORY_CHECK_ADAPTER")
            .map(PathBuf::from)
            .or_else(discover_adapter);
        let Some(adapter) = adapter else {
            append_log(log_path, "verify: no check adapter found\n");
            gh_comment(
                ticket,
                &format!("DISPATCH: no check adapter found (attempt {attempt_no}/{max_attempts})."),
            );
            finish_attempt(state, shared, idx, "impl_failed", 1);
            remove_worktree(wt);
            return TicketOutcome::Done;
        };
        // Verify checkpoint: committed before the check adapter runs.
        // On failure settle as interrupted (ticket #75), never running.
        if let Err(e) = checkpoint_phase(state, shared, idx, "verify") {
            eprintln!("dispatch: {e}");
            append_log(log_path, &format!("checkpoint verify failed: {e}\n"));
            let phase = attempt_phase(&lock_ledger(shared).attempts[idx]).to_string();
            return interrupt_attempt(state, shared, idx, log_path, wt, ticket, &phase);
        }
        if simulated_kill_phase("verify") {
            return interrupt_attempt(state, shared, idx, log_path, wt, ticket, "verify");
        }
        // Verify keeps its own contract (check adapter exit code); only
        // implement/review carry bounded waits (ticket #94).
        let verify_outcome = run_phase(
            &HostBackend,
            &adapter.to_string_lossy(),
            &[],
            wt,
            slot,
            tmpdir,
            log_path,
            "verify",
            id,
            ticket,
            None,
        );
        if !matches!(verify_outcome, PhaseResult::Success(_)) {
            println!("  checks FAILED — routing back");
            let log_text = std::fs::read_to_string(log_path).unwrap_or_default();
            gh_comment(ticket, &format!("DISPATCH: factory-check failed (attempt {attempt_no}/{max_attempts}). Tail:\n```\n{}\n```", last_lines(&log_text, 30)));
            finish_attempt(state, shared, idx, "impl_failed", 1);
            remove_worktree(wt);
            return TicketOutcome::Done;
        }
    }
    // Review resumes straight onto the recorded head; earlier phases overwrite it above.
    let mut head = lock_ledger(shared).attempts[idx].head_commit.clone();
    if from <= 2 {
        // --- evidence: HANDOFF.md goes to the issue, scaffolding never commits ---
        let mut handoff_text = String::new();
        let handoff_path = wt.join("HANDOFF.md");
        if handoff_path.is_file() {
            handoff_text = std::fs::read_to_string(&handoff_path).unwrap_or_default();
            gh_comment(ticket, &handoff_text);
            println!("  handoff posted to #{ticket}");
        }
        let _ = std::fs::remove_file(wt.join(".factory-brief.md"));
        let _ = std::fs::remove_file(wt.join(".factory-prompt.md"));
        let _ = std::fs::remove_file(&handoff_path);

        // --- head must exist ---
        let cur = git_head(wt);
        let _ = run_git(&["add", "-A"], Some(wt));
        let staged_clean = run_git(&["diff", "--cached", "--quiet"], Some(wt))
            .map(|o| o.status.success())
            .unwrap_or(false);
        head = cur.clone();
        if staged_clean && cur == base {
            if handoff_text.is_empty() {
                println!("  no changes produced — releasing");
                gh_comment(
                    ticket,
                    "DISPATCH: implementer produced no changes. Human decision required.",
                );
                finish_attempt(state, shared, idx, "impl_done", 0);
                remove_worktree(wt);
                return TicketOutcome::Done;
            }
            let _ = run_git(
                &[
                    "-c",
                    "user.name=factory-dispatch",
                    "-c",
                    "user.email=factory@local",
                    "commit",
                    "--allow-empty",
                    "-qm",
                    &format!("feat(T{ticket}): {title} [handoff-only]"),
                ],
                Some(wt),
            );
            head = git_head(wt);
        } else if !staged_clean {
            let _ = run_git(
                &[
                    "-c",
                    "user.name=factory-dispatch",
                    "-c",
                    "user.email=factory@local",
                    "commit",
                    "-qm",
                    &format!("feat(T{ticket}): {title}"),
                ],
                Some(wt),
            );
            head = git_head(wt);
        }
        {
            let mut ledger = lock_ledger(shared);
            ledger.attempts[idx].head_commit = head.clone();
            ledger.attempts[idx].exit_code = 0;
            ledger.attempts[idx].status = "impl_done".to_string();
        }
        if let Err(e) = save_shared_ledger(state, shared) {
            eprintln!("dispatch: {e}");
        }
        gh_relabel(ticket, Some("ready"), "review");
    }
    // --- review (second detached worktree, reviewer output parsed, posted) ---
    let short = head.chars().take(8).collect::<String>();
    let rwt = state.join("worktrees").join(format!("review-{short}"));
    let rwt_s = rwt.to_string_lossy().to_string();
    if run_git(&["worktree", "add", "--detach", &rwt_s, &head], None)
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        // worktree ready
    } else {
        println!("  review worktree failed — routing back to ready");
        gh_relabel(ticket, Some("review"), "ready");
        finish_attempt(state, shared, idx, "review_failed", 1);
        remove_worktree(wt);
        return TicketOutcome::Done;
    }
    {
        let mut ledger = lock_ledger(shared);
        ledger.attempts[idx].status = "review_running".to_string();
    }
    if let Err(e) = save_shared_ledger(state, shared) {
        eprintln!("dispatch: {e}");
    }
    let rlog = state
        .join("logs")
        .join(format!("T{ticket}-a{attempt_no}-review.log"));
    let report_path = state
        .join("logs")
        .join(format!("T{ticket}-a{attempt_no}-report.md"));
    let mut review_brief = format!("Repo worktree: {rwt_s}\nBASE_COMMIT: {base}\nHEAD_COMMIT: {head}\nTicket issue: #{ticket}. Spec issue: #{spec_label} (verify freeze before starting).\nWrite the FULL report to {}. End stdout with the human line `VERDICT: accept|changes_requested` and then the authoritative typed tag on its own: `<verdict>{{\"decision\":\"accept\"|\"changes_requested\"}}</verdict>` (JSON; a fenced code block inside the tag is fine). A missing or malformed tag fails the review step.\n\n", report_path.display());
    // PromptArgs (ticket #106): the review template suffix below interpolates
    // base, head, and freeze; the tag instruction in the header above stays verbatim.
    let review_prompt = PathBuf::from(".pi/prompts/review.md");
    if review_prompt.is_file() {
        if let Ok(suffix) = std::fs::read_to_string(&review_prompt) {
            let review_args = PromptArgs::new(
                Some(base.to_string()),
                Some(head.clone()),
                ctx.spec_freeze.clone(),
            );
            match compose_prompt_template(&suffix, &review_args) {
                Ok(composed) => review_brief.push_str(&composed),
                Err(e) => {
                    eprintln!("dispatch: review prompt template: {e}");
                    gh_relabel(ticket, Some("review"), "ready");
                    gh_comment(
                        ticket,
                        &format!("DISPATCH: review prompt template error: {e}"),
                    );
                    finish_attempt(state, shared, idx, "review_failed", 1);
                    remove_worktree(&rwt);
                    remove_worktree(wt);
                    return TicketOutcome::Done;
                }
            }
        }
    }
    let _ = std::fs::write(rwt.join(".factory-review-brief.md"), &review_brief);
    // Review checkpoint: committed before the reviewer runs.
    // On failure settle as interrupted (ticket #75), never running.
    if let Err(e) = checkpoint_phase(state, shared, idx, "review") {
        eprintln!("dispatch: {e}");
        append_log(log_path, &format!("checkpoint review failed: {e}\n"));
        let phase = attempt_phase(&lock_ledger(shared).attempts[idx]).to_string();
        remove_worktree(&rwt);
        return interrupt_attempt(state, shared, idx, log_path, wt, ticket, &phase);
    }
    if simulated_kill_phase("review") {
        remove_worktree(&rwt);
        return interrupt_attempt(state, shared, idx, log_path, wt, ticket, "review");
    }
    println!("  review: pi -p (timeout {}s)", ctx.review_timeout_secs);
    let review_outcome = run_phase(
        &HostBackend,
        &pi_bin(),
        &["-p", &review_brief],
        &rwt,
        slot,
        tmpdir,
        &rlog,
        "review",
        id,
        ticket,
        Some(review_timeout),
    );
    let rout = match review_outcome {
        PhaseResult::TimedOut(_) => {
            remove_worktree(&rwt);
            return expire_attempt(
                state,
                shared,
                idx,
                log_path,
                wt,
                ticket,
                "review",
                ctx.review_timeout_secs,
            );
        }
        PhaseResult::Success(out) | PhaseResult::Failure(out) => out,
    };
    let _ = std::fs::remove_file(rwt.join(".factory-review-brief.md"));
    // Typed verdict (ticket #105): the `<verdict>` tag is authoritative.
    // A missing or malformed tag fails loudly — never a silent accept.
    let report_s = report_path.display().to_string();
    let verdict = match parse_verdict_tag(&rout) {
        Ok(d) => Some(d),
        Err(e) => {
            let msg = verdict_error_message(ticket, attempt_no, &report_s, &e);
            if report_path.is_file() {
                if let Ok(text) = std::fs::read_to_string(&report_path) {
                    gh_comment(ticket, &text);
                }
            }
            gh_comment(ticket, &msg);
            println!("  {msg} — routing back to ready");
            gh_relabel(ticket, Some("review"), "ready");
            remove_worktree(&rwt);
            remove_worktree(wt);
            finish_attempt(state, shared, idx, "review_failed", 0);
            return TicketOutcome::Done;
        }
    };
    if report_path.is_file() {
        if let Ok(text) = std::fs::read_to_string(&report_path) {
            gh_comment(ticket, &text);
        }
    } else {
        gh_comment(
            ticket,
            &format!(
                "DISPATCH: reviewer verdict: {}. Review log kept in dispatcher state.",
                verdict.as_deref().unwrap_or("none")
            ),
        );
    }
    remove_worktree(&rwt);
    remove_worktree(wt);
    if verdict.as_deref() == Some("accept") {
        // One train mutation at a time (ticket #92): concurrent waves
        // serialize here, exactly as sequential passes do.
        let _train = TRAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Accept path: with an open train, auto-merge cleanly or route to
        // blocked on conflict (never forced). With no open train, auto-cut
        // a default-slug train (T35) and merge there instead of waiting;
        // a concurrently opened train is merged into, never duplicated.
        // Never merges into dev/main, never pushes.
        if !open_train_branch.is_empty() {
            match do_train_merge(ticket, branch, open_train_branch, state) {
                Ok(short) => {
                    gh_relabel(ticket, Some("review"), "integrated");
                    gh_comment(ticket, &format!("DISPATCH: review accepted; merged into train `{open_train_branch}` ({short}). Human: covered by the train→dev review."));
                    println!("  ACCEPTED + INTEGRATED into {open_train_branch} — #{ticket}");
                    finish_attempt(state, shared, idx, "review_done", 0);
                }
                Err(e) => {
                    println!("  merge into train failed — routing to blocked (never forced)");
                    gh_relabel(ticket, Some("review"), "blocked");
                    gh_comment(ticket, &format!("DISPATCH: review accepted but merge into train `{open_train_branch}` failed ({e}) — merge aborted, nothing forced. Human: resolve, or `release drop {ticket}`."));
                    finish_attempt(state, shared, idx, "review_failed", 0);
                }
            }
        } else {
            // Auto-cut (T35): no open train, so cut one (default slug)
            // and merge the accepted ticket into it. A concurrent open
            // refuses the cut — merge into that train instead, never a
            // second train. Any other cut failure falls back to the old
            // accepted-only record (base→head, human owns the land).
            let train = match cut_train(state, None) {
                Ok(t) => {
                    println!("  auto-cut train {t} (no open train)");
                    Some(t)
                }
                Err(e) if e.contains("already open") => {
                    match load_open_train(state) {
                        Some(t) => {
                            println!(
                            "  train opened concurrently ({}) — merging there, never a second train",
                            t.branch
                        );
                            Some(t.branch)
                        }
                        None => {
                            eprintln!("dispatch: auto-cut race ({e}) with no open train — recording accepted");
                            None
                        }
                    }
                }
                Err(e) => {
                    eprintln!("dispatch: auto-cut failed ({e}) — recording accepted");
                    None
                }
            };
            match train {
                Some(t) => {
                    {
                        let mut ledger = lock_ledger(shared);
                        ledger.attempts[idx].train_branch = t.clone();
                    }
                    if let Err(e) = save_shared_ledger(state, shared) {
                        eprintln!("dispatch: {e}");
                    }
                    match do_train_merge(ticket, branch, &t, state) {
                        Ok(short) => {
                            gh_relabel(ticket, Some("review"), "integrated");
                            gh_comment(ticket, &format!("DISPATCH: review accepted; auto-cut train `{t}` and merged into it ({short}). Human: covered by the train→dev review."));
                            println!("  ACCEPTED + INTEGRATED into {t} (auto-cut) — #{ticket}");
                            finish_attempt(state, shared, idx, "review_done", 0);
                        }
                        Err(e) => {
                            println!("  merge into auto-cut train failed — routing to blocked (never forced)");
                            gh_relabel(ticket, Some("review"), "blocked");
                            gh_comment(ticket, &format!("DISPATCH: review accepted; auto-cut train `{t}` but merge failed ({e}) — merge aborted, nothing forced. Human: resolve, or `release drop {ticket}`."));
                            finish_attempt(state, shared, idx, "review_failed", 0);
                        }
                    }
                }
                None => {
                    // Accepted: human owns the land. Record base→head, never merge/push.
                    gh_relabel(ticket, Some("review"), "accepted");
                    gh_comment(ticket, &format!("DISPATCH: review accepted. Base `{base}` → head `{head}` on `{branch}`. Human: verify and land."));
                    println!("  ACCEPTED — #{ticket} awaiting human land");
                    finish_attempt(state, shared, idx, "review_done", 0);
                }
            }
        }
    } else {
        println!("  changes_requested (or unreadable verdict) — back to ready");
        gh_relabel(ticket, Some("review"), "ready");
        finish_attempt(state, shared, idx, "review_failed", 0);
    }
    TicketOutcome::Done
}
/// Resume the newest resumable checkpoint (ticket #61, spec #59): the same
/// attempt continues its phase with its transcript preserved, instead of
/// opening a fresh attempt. The slot gate holds (no resume is admitted at
/// capacity), dry-run announces but writes nothing, and mid-attempt answers
/// still wait for the next attempt boundary — only already-delivered
/// answers are replayed into the resumed brief, so a restart never loses
/// them and never redelivers anything new.
#[allow(clippy::too_many_arguments)]
/// Per-pass admission + bound knobs (ticket #92): the resolved concurrency
/// level travels with the attempt budget and phase timeouts as one value,
/// so inner admission gates can never re-resolve a different level —
/// finding #2 is structural, not conventional.
#[derive(Clone)]
pub(crate) struct PassTuning {
    pub(crate) max_attempts: u64,
    pub(crate) max_concurrent: usize,
    pub(crate) timeout_impl: Option<u64>,
    pub(crate) timeout_review: Option<u64>,
    /// Experiment (ticket #125): implement inside a persistent terminal.
    pub(crate) persistent_terminal: bool,
    /// Remote builder (ticket #128): `hc` machine for the terminal.
    pub(crate) on_machine: Option<String>,
}

pub(crate) fn resume_ticket_attempt(
    state: &std::path::Path,
    shared: &SharedLedger,
    ticket: u64,
    idx: usize,
    view: &serde_json::Value,
    dry_run: bool,
    tuning: PassTuning,
) -> TicketOutcome {
    let max_concurrent = tuning.max_concurrent;
    let timeout_impl = tuning.timeout_impl;
    let timeout_review = tuning.timeout_review;
    let persistent_terminal = tuning.persistent_terminal;
    let on_machine = tuning.on_machine.clone();
    let max_attempts = tuning.max_attempts;
    let attempt_no = lock_ledger(shared).attempts[idx].attempt_no;
    let phase = attempt_phase(&lock_ledger(shared).attempts[idx]).to_string();
    let slot = format!("T{ticket}-a{attempt_no}");
    // Slot gate: a resume is admitted exactly like fresh work — never past
    // capacity. The pass loop checks this too; this is the enforcement at
    // the admission point itself.
    // Named binding (never a guard inside the `if` scrutinee): guard
    // temporaries in a condition live for the whole statement, which
    // would self-deadlock the non-reentrant ledger mutex.
    let live_now = dispatch_active(&lock_ledger(shared));
    if live_now >= max_concurrent {
        println!("dispatch: #{ticket} resume deferred — slot gate at capacity");
        return TicketOutcome::Skipped("slot gate at capacity".to_string());
    }
    if dry_run {
        println!("dry-run: would resume #{ticket} attempt {attempt_no} from {phase} checkpoint (no writes)");
        return TicketOutcome::DryRunAdmit { resume: true };
    }
    let record_branch = lock_ledger(shared).attempts[idx].branch.clone();
    let record_base = lock_ledger(shared).attempts[idx].base_commit.clone();
    let record_log = lock_ledger(shared).attempts[idx].log_path.clone();
    let wt = state.join("worktrees").join(&slot);
    let tmpdir = state.join("tmp").join(&slot);
    let _ = std::fs::create_dir_all(&tmpdir);
    // Recreate the worktree the interruption released. The branch survives
    // every interruption, so resume re-attaches (ticket #75: stale
    // registrations are repaired inside); a missing branch (never
    // observed, but cheap to survive) is cut fresh from the recorded base.
    remove_worktree(&wt);
    let base = if record_base.is_empty() {
        "HEAD".to_string()
    } else {
        record_base.clone()
    };
    if let Err(e) = ensure_ticket_worktree(state, &record_branch, &wt, &base) {
        println!("dispatch: #{ticket} resume {e}");
        return TicketOutcome::Skipped(format!("resume worktree: {e}"));
    }
    let n = lock_ledger(shared).attempts[idx].resumed + 1;
    {
        let mut ledger = lock_ledger(shared);
        ledger.attempts[idx].resumed = n;
        ledger.attempts[idx].status = if phase == "review" {
            "review_running".to_string()
        } else {
            "impl_running".to_string()
        };
        ledger.attempts[idx].finished_at = String::new();
    }
    append_log(
        Path::new(&record_log),
        &format!(
            "resumed from {phase} checkpoint (slot {slot}, resume #{n}) — transcript preserved\n"
        ),
    );
    if let Err(e) = save_shared_ledger(state, shared) {
        // Re-activation never persisted (ticket #75): revert to the
        // interrupted checkpoint in memory so no running row escapes,
        // then Done so the loop retries the save loudly.
        eprintln!("dispatch: {e}");
        {
            let mut ledger = lock_ledger(shared);
            ledger.attempts[idx].status = format!("{phase}_interrupted");
            ledger.attempts[idx].finished_at = now_stamp();
        }
        remove_worktree(&wt);
        return TicketOutcome::Done;
    }
    println!("  resumed from {phase} checkpoint (resume #{n}) — continuing attempt {attempt_no}");
    gh_comment(
        ticket,
        &format!("DISPATCH: attempt {attempt_no} resumed from {phase} checkpoint (resume #{n}) — continuing the same attempt, transcript preserved."),
    );
    // Answer boundary (ticket #44, unchanged): the resumed brief replays
    // only answers already delivered to this ticket — anything Bea posted
    // mid-attempt structurally waits for the next attempt. Delivery keys
    // are untouched, so single-use still holds and the next fresh attempt
    // picks the arrival up exactly once.
    let title = view
        .get("title")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let body = view
        .get("body")
        .and_then(|b| b.as_str())
        .unwrap_or("")
        .to_string();
    let spec_label = linked_spec(&body)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "none".to_string());
    let comment_bodies: Vec<String> = view
        .get("comments")
        .and_then(|c| c.as_array())
        .map(|comments| {
            comments
                .iter()
                .filter_map(|c| c.get("body").and_then(|b| b.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let (found, _) = collect_answers(&comment_bodies);
    let delivered = lock_ledger(shared).delivered_answers.clone();
    let replay: Vec<ParsedAnswer> = found
        .into_iter()
        .filter(|a| delivered.contains(&answer_delivery_key(ticket, a)))
        .collect();
    let mut brief = format!("Ticket issue: #{ticket}\nSpec issue: #{spec_label}\nBranch: {record_branch} (base {base})\n\n{body}\n");
    if !replay.is_empty() {
        brief.push('\n');
        brief.push_str(&render_answers_section(&replay));
    }
    let live_train: String = load_open_train(state).map(|t| t.branch).unwrap_or_default();
    let ctx = PhaseCtx {
        ticket,
        attempt_no,
        id: lock_ledger(shared).attempts[idx].id,
        slot,
        branch: record_branch,
        base,
        title,
        spec_label,
        log_path: PathBuf::from(record_log),
        wt,
        tmpdir,
        open_train_branch: live_train,
        max_attempts,
        implement_timeout_secs: implement_timeout_secs(timeout_impl),
        persistent_terminal,
        on_machine: on_machine.clone(),
        review_timeout_secs: review_timeout_secs(timeout_review),
        spec_freeze: approved_freeze(&comment_bodies),
    };
    run_attempt_phases(state, shared, idx, &ctx, &phase, &brief)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn cmd_dispatch_ticket(
    state: &std::path::Path,
    shared: &SharedLedger,
    ticket: u64,
    dry_run: bool,
    tuning: PassTuning,
) -> TicketOutcome {
    let max_attempts = tuning.max_attempts;
    let timeout_impl = tuning.timeout_impl;
    let timeout_review = tuning.timeout_review;
    let persistent_terminal = tuning.persistent_terminal;
    let on_machine = tuning.on_machine.clone();
    let view_text = match dgh(&[
        "issue",
        "view",
        &ticket.to_string(),
        "--json",
        "number,title,body,labels,state,comments",
    ]) {
        Ok(t) => t,
        Err(e) => {
            println!("dispatch: #{ticket} unreadable — skip ({e})");
            return TicketOutcome::Skipped(format!("unreadable: {e}"));
        }
    };
    let view: serde_json::Value = match serde_json::from_str(&view_text) {
        Ok(v) => v,
        Err(e) => {
            println!("dispatch: #{ticket} unreadable — skip ({e})");
            return TicketOutcome::Skipped(format!("unreadable: {e}"));
        }
    };
    let labels = dgh_labels(&view);
    if labels.iter().any(|l| l == "blocked") {
        println!("dispatch: #{ticket} blocked — skip");
        return TicketOutcome::Skipped("blocked label".to_string());
    }
    if !labels.iter().any(|l| l == "ready") {
        println!("dispatch: #{ticket} not ready — skip");
        return TicketOutcome::Skipped("not ready".to_string());
    }
    let already_active = lock_ledger(shared).attempts.iter().any(|a| {
        a.ticket == ticket && (a.status == "impl_running" || a.status == "review_running")
    });
    if already_active {
        println!("dispatch: #{ticket} already active — skip");
        return TicketOutcome::Skipped("already active".to_string());
    }
    // Resume (ticket #61, spec #59): the newest resumable checkpoint wins —
    // the same attempt continues its phase with its transcript preserved,
    // instead of opening a fresh attempt. Admission gates (budget, deps,
    // spec) were passed when the attempt opened; the slot gate is enforced
    // inside before anything is admitted.
    let resumable = newest_resumable_index(&lock_ledger(shared), ticket);
    if let Some(r_idx) = resumable {
        return resume_ticket_attempt(state, shared, ticket, r_idx, &view, dry_run, tuning);
    }
    let past = lock_ledger(shared)
        .attempts
        .iter()
        .filter(|a| {
            a.ticket == ticket && (a.status.ends_with("_done") || a.status.ends_with("_failed"))
        })
        .count() as u64;
    if past >= max_attempts {
        println!("dispatch: #{ticket} exhausted ({past} attempts) — labelling blocked");
        if !dry_run {
            gh_comment(
                ticket,
                &format!(
                    "DISPATCH: attempt budget exhausted ({past}/{max_attempts}). Human decision required."
                ),
            );
            gh_relabel(ticket, Some("ready"), "blocked");
        }
        return TicketOutcome::Skipped(format!("attempt budget exhausted ({past}/{max_attempts})"));
    }
    let title = view
        .get("title")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let body = view
        .get("body")
        .and_then(|b| b.as_str())
        .unwrap_or("")
        .to_string();
    let mut open_deps = Vec::new();
    for dep in depends_on(&body) {
        let dep_text =
            dgh(&["issue", "view", &dep.to_string(), "--json", "state"]).unwrap_or_default();
        let dep_state = serde_json::from_str::<serde_json::Value>(&dep_text)
            .ok()
            .and_then(|v| {
                v.get("state")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default();
        if dep_state.eq_ignore_ascii_case("open") {
            open_deps.push(dep);
        }
    }
    if !open_deps.is_empty() {
        let list = open_deps
            .iter()
            .map(|d| format!("#{d}"))
            .collect::<Vec<_>>()
            .join(" ");
        println!("dispatch: #{ticket} waiting on open deps: {list} — skip");
        return TicketOutcome::Skipped(format!("waiting on open deps: {list}"));
    }
    let spec = linked_spec(&body);
    // Numbering follows the newest record, not the budget count: an
    // interrupted attempt is resumable (outside the done/failed budget)
    // but still occupies its number. Identical to past + 1 when no
    // interrupted row exists.
    let attempt_no = lock_ledger(shared)
        .attempts
        .iter()
        .filter(|a| a.ticket == ticket)
        .map(|a| a.attempt_no)
        .max()
        .unwrap_or(0)
        + 1;
    let slot = format!("T{ticket}-a{attempt_no}");
    if dry_run {
        println!(
            "dry-run: would build factory/T{ticket}-<slug> @ {}/worktrees/{slot}, run implement{}, verify, review",
            state.display(),
            dry_run_implement_line(
                tuning.persistent_terminal,
                tuning.on_machine.as_deref(),
                ticket,
            )
        );
        return TicketOutcome::DryRunAdmit { resume: false };
    }
    let log_path = state
        .join("logs")
        .join(format!("T{ticket}-a{attempt_no}-impl.log"));
    // Cosmetic id for the worktree-add failure log line only (no row is
    // pushed on that path): the authoritative row id always comes from
    // `push_attempt_row` below, which mints id+push+index atomically.
    let log_only_id = lock_ledger(shared)
        .attempts
        .iter()
        .map(|a| a.id)
        .max()
        .unwrap_or(0)
        + 1;

    let open_train_branch: String = load_open_train(state).map(|t| t.branch).unwrap_or_default();
    // Spec freeze gate: a drifted spec refuses the ticket before any
    // worktree exists. The refusal itself is a logged failed attempt.
    if let Some(s) = spec {
        if let Err(e) = dispatch_verify_spec(s) {
            println!("dispatch: #{ticket} spec #{s} freeze mismatch — needs re-freeze (run `factory freeze {s}`; if #{s} is not a spec, fix the ticket's Parent link)");
            append_log(&log_path, &format!("spec gate refused: {e}\n"));
            let (id, _) = push_attempt_row(
                shared,
                DispatchAttempt {
                    id: 0,
                    ticket,
                    attempt_no,
                    base_commit: String::new(),
                    head_commit: String::new(),
                    branch: String::new(),
                    worktree: String::new(),
                    status: "impl_failed".to_string(),
                    exit_code: 1,
                    log_path: log_path.to_string_lossy().into_owned(),
                    started_at: now_stamp(),
                    finished_at: now_stamp(),
                    train_branch: open_train_branch.clone(),
                    phase: "unknown".to_string(),
                    resumed: 0,
                    timed_out: false,
                    timeout_secs: 0,
                    terminal: String::new(),
                    backend: default_backend_name(),
                },
            );
            log_event(&log_path, id, ticket, "spec-gate", 1);
            gh_comment(ticket, &format!("DISPATCH: linked spec #{s} body no longer matches its SPEC-APPROVED hash. Human must re-freeze before this ticket runs."));
            return TicketOutcome::Done;
        }
    }

    // Worktrees base on the open train head when a train is open
    // (read-only rev-parse); otherwise HEAD. Never touches dev/main.
    let base = if open_train_branch.is_empty() {
        let head = git_head(
            std::env::current_dir()
                .as_deref()
                .unwrap_or(std::path::Path::new(".")),
        );
        if head.is_empty() {
            "HEAD".to_string()
        } else {
            head
        }
    } else {
        train_head(&open_train_branch)
    };
    let base = if base.is_empty() {
        "HEAD".to_string()
    } else {
        base
    };
    let slug = slugify(&title);
    let slug = if slug.is_empty() {
        format!("ticket-{ticket}")
    } else {
        slug
    };
    let branch = format!("factory/T{ticket}-{slug}");
    let wt = state.join("worktrees").join(&slot);
    let tmpdir = state.join("tmp").join(&slot);
    let _ = std::fs::create_dir_all(&tmpdir);
    println!("dispatch: #{ticket} '{title}' (attempt {attempt_no})");

    // Reuse an existing ticket branch for retries (ticket #75: stale
    // registrations are repaired inside); never touch dev/main. No lease
    // is held on failure — the attempt row is pushed only after the
    // directory exists, so every early exit here never activated.
    if let Err(e) = ensure_ticket_worktree(state, &branch, &wt, &base) {
        let msg = format!("dispatch: #{ticket} {e}");
        println!("{msg}");
        append_log(&log_path, &format!("{msg}\n"));
        log_event(&log_path, log_only_id, ticket, "worktree-add", 1);
        return TicketOutcome::Skipped(format!("worktree: {e}"));
    }
    let wt_s = wt.to_string_lossy().to_string();
    let (id, idx) = push_attempt_row(
        shared,
        DispatchAttempt {
            id: 0,
            ticket,
            attempt_no,
            base_commit: base.clone(),
            head_commit: String::new(),
            branch: branch.clone(),
            worktree: wt_s.clone(),
            status: "impl_running".to_string(),
            exit_code: 0,
            log_path: log_path.to_string_lossy().into_owned(),
            started_at: now_stamp(),
            finished_at: String::new(),
            train_branch: open_train_branch.clone(),
            phase: "plan".to_string(),
            resumed: 0,
            timed_out: false,
            timeout_secs: 0,
            terminal: String::new(),
            backend: default_backend_name(),
        },
    );
    // Plan checkpoint: committed before any side-effecting work begins.
    // On failure the row was never activated on disk (this checkpoint is
    // its first persist — ticket #75), so drop it in memory and release
    // the ticket instead of leaving a running row behind.
    if let Err(e) = checkpoint_phase(state, shared, idx, "plan") {
        eprintln!("dispatch: {e}");
        lock_ledger(shared).attempts.pop();
        remove_worktree(&wt);
        return TicketOutcome::Skipped(format!("checkpoint: {e}"));
    }
    if simulated_kill_phase("plan") {
        return interrupt_attempt(state, shared, idx, &log_path, &wt, ticket, "plan");
    }

    // --- implement ---
    let spec_label = spec
        .map(|s| s.to_string())
        .unwrap_or_else(|| "none".to_string());
    // Answer delivery (ticket #44, spec #41): the loop reads Bea's routing
    // rule HERE. Structured `Answer[id]` lines in the ticket's issue
    // comments snapshot once, now, into this brief: anything she posts
    // mid-attempt structurally waits for the next attempt (atomic
    // boundary). Delivered keys persist in the ledger BEFORE implement
    // runs, so a crash or retry never redelivers an answer (single-use).
    // The same words travel bash-side inside the brief
    // (`ANSWER_ROUTING_RULE`), because the worker is a shell-out
    // subprocess that reads only the brief.
    let mut brief = format!("Ticket issue: #{ticket}\nSpec issue: #{spec_label}\nBranch: {branch} (base {base})\n\n{body}\n");
    let comment_bodies: Vec<String> = view
        .get("comments")
        .and_then(|c| c.as_array())
        .map(|comments| {
            comments
                .iter()
                .filter_map(|c| c.get("body").and_then(|b| b.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let spec_freeze = approved_freeze(&comment_bodies);
    {
        let (found, _) = collect_answers(&comment_bodies);
        let pending = pending_answers(&found, &lock_ledger(shared).delivered_answers, ticket);
        if !pending.is_empty() {
            brief.push('\n');
            brief.push_str(&render_answers_section(&pending));
            for answer in &pending {
                let key = answer_delivery_key(ticket, answer);
                let mut ledger = lock_ledger(shared);
                if !ledger.delivered_answers.contains(&key) {
                    ledger.delivered_answers.push(key);
                }
            }
            if let Err(e) = save_shared_ledger(state, shared) {
                eprintln!("dispatch: {e}");
            }
        }
    }
    let ctx = PhaseCtx {
        ticket,
        attempt_no,
        id,
        slot: slot.clone(),
        branch: branch.clone(),
        base: base.clone(),
        title: title.clone(),
        spec_label: spec_label.clone(),
        log_path: log_path.clone(),
        wt,
        tmpdir,
        open_train_branch: open_train_branch.clone(),
        max_attempts,
        implement_timeout_secs: implement_timeout_secs(timeout_impl),
        persistent_terminal,
        on_machine: on_machine.clone(),
        review_timeout_secs: review_timeout_secs(timeout_review),
        spec_freeze,
    };
    run_attempt_phases(state, shared, idx, &ctx, "implement", &brief)
}

/// Auto-finish (T35): when the open train's head is an ancestor of dev,
/// the human has merged it — finish without the command (row closed,
/// train worktree removed, branch cleanup printed, branches never
/// deleted). Starts with a read-only `git fetch origin` (best effort:
/// a failed fetch never fails the pass) so a human merge pushed
/// elsewhere is observed. Unmerged trains are left untouched. With
/// `dry_run`, observes and prints but changes nothing.
/// Returns true when a train was finished this pass.
pub(crate) fn maybe_auto_finish(state: &std::path::Path, dry_run: bool) -> bool {
    let Some(train) = load_open_train(state) else {
        return false;
    };
    // Read-only fetch first: observe the human's merge wherever it landed.
    let _ = run_git(&["fetch", "origin"], None);
    if !train_merged_into_dev(&train.branch) {
        return false;
    }
    // Same empty-train guard as `release finish`: an untouched train whose
    // head still equals both its base and dev was never landed.
    let head_now = train_head(&train.branch);
    if head_now.is_empty() {
        return false;
    }
    let dev_head = rev_parse_ok("dev")
        .or_else(|| rev_parse_ok("origin/dev"))
        .unwrap_or_default();
    if head_now == train.base_commit && head_now == dev_head {
        return false;
    }
    if dry_run {
        println!(
            "dry-run: would finish merged train {} (row merged, worktree removed, cleanup printed; branches never deleted)",
            train.branch
        );
        return false;
    }
    match finish_train_closed(state) {
        Ok((branch, _members, cleanup)) => {
            println!("release: train {branch} merged into dev");
            println!("cleanup (human runs these, automation never deletes):");
            for line in &cleanup {
                println!("  {line}");
            }
            true
        }
        Err(e) => {
            eprintln!("dispatch auto-finish: {e}");
            false
        }
    }
}

/// One dry-run survey entry: admit (resume vs fresh) or skip with the
/// human-readable reason. The pass renders the whole survey as one
/// worker plan so nothing is silently dropped.
pub(crate) enum PlanDecision {
    Admit { resume: bool },
    Skip(String),
}

/// The dry-run worker plan: which tickets would run now, which wait for a
/// free slot, and which are skipped and why. Pure data; rendering is
/// `render_worker_plan`, unit-tested without the network.
pub(crate) struct WorkerPlan {
    pub(crate) slots: usize,
    pub(crate) run_now: Vec<(u64, bool)>,
    pub(crate) waiting: Vec<(u64, bool)>,
    pub(crate) skipped: Vec<(u64, String)>,
}

/// Split an ordered dry-run survey into now / waiting / skipped: the
/// first `slots` admits run now, later admits wait, skips keep order.
/// Pure over inputs for hermetic tests.
pub(crate) fn build_worker_plan(slots: usize, decisions: &[(u64, PlanDecision)]) -> WorkerPlan {
    let mut run_now = Vec::new();
    let mut waiting = Vec::new();
    let mut skipped = Vec::new();
    let mut admitted = 0usize;
    for (ticket, decision) in decisions {
        match decision {
            PlanDecision::Admit { resume } => {
                if admitted < slots {
                    run_now.push((*ticket, *resume));
                } else {
                    waiting.push((*ticket, *resume));
                }
                admitted += 1;
            }
            PlanDecision::Skip(reason) => skipped.push((*ticket, reason.clone())),
        }
    }
    WorkerPlan {
        slots,
        run_now,
        waiting,
        skipped,
    }
}

pub(crate) fn ticket_word(ticket: u64, resume: bool) -> String {
    if resume {
        format!("#{ticket} (resume)")
    } else {
        format!("#{ticket}")
    }
}

pub(crate) fn tickets_word(tickets: &[u64]) -> String {
    tickets
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One calm plan line naming every survey outcome (ticket #92): what
/// would run now, what waits for a free slot, and what is skipped why.
/// Empty segments are omitted; the line always starts with `dry-run:`.
pub(crate) fn render_worker_plan(plan: &WorkerPlan) -> String {
    let mut parts = vec![format!(
        "dry-run: worker plan ({} slot{})",
        plan.slots,
        if plan.slots == 1 { "" } else { "s" }
    )];
    if plan.run_now.is_empty() && plan.waiting.is_empty() {
        parts.push("would run nothing".to_string());
    } else {
        let now: Vec<String> = plan
            .run_now
            .iter()
            .map(|(t, r)| ticket_word(*t, *r))
            .collect();
        parts.push(format!("would run {} now", now.join(" ")));
    }
    if !plan.waiting.is_empty() {
        let waiting: Vec<String> = plan
            .waiting
            .iter()
            .map(|(t, r)| ticket_word(*t, *r))
            .collect();
        parts.push(format!("waiting for a free slot: {}", waiting.join(" ")));
    }
    if !plan.skipped.is_empty() {
        let skips = plan
            .skipped
            .iter()
            .map(|(t, r)| format!("#{t} ({r})"))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("skipped: {skips}"));
    }
    parts.join("; ")
}

/// STOP observed between parallel waves: halt admission, let the joined
/// wave's in-flight workers finish their phases (ticket #92). Serial
/// mode keeps the historical pass-start-only gate, byte-for-byte.
pub(crate) fn stop_now(state: &std::path::Path) -> bool {
    state.join("STOP").is_file()
}

pub(crate) const STOP_HALT_LINE: &str =
    "dispatch: STOP file present — halting admission (in-flight workers finish)";
