//! `factory land`: the one-command human accept-and-land.

use super::*;

// ---------------------------------------------------------------------------
// LAND (ticket #21, spec #20: one-command human accept-and-land)
//
// SAFETY CONTRACT: preflight (train resolves → tree clean → head green →
// remote reachable) runs before ANY mutation; the first failure stops
// everything. The sequence then merges train→dev --no-ff, pushes dev,
// closes member tickets with the release note, removes the train
// worktree, and PRINTS branch cleanup for the human (never executed:
// no `branch -d/-D` reaches git). --dry-run runs the same preflight
// and prints the full mutation plan with zero state changes.
// ---------------------------------------------------------------------------

/// True when the current checkout has no staged or unstaged changes.
/// Read-only; the first mutation guard after train resolution.
pub(crate) fn land_working_tree_clean() -> bool {
    run_git(&["status", "--porcelain"], None)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

pub(crate) fn land_check_adapter() -> Option<PathBuf> {
    std::env::var_os("FACTORY_CHECK_ADAPTER")
        .map(PathBuf::from)
        .or_else(discover_adapter)
}

/// Stage the train head in an ephemeral detached worktree so the check
/// runner verifies exactly what would land. Removed after the check
/// (pass or fail) so no state survives preflight.
pub(crate) fn land_temp_worktree(train: &str) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!(
        "swefactory-land-check-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    match run_git(
        &["worktree", "add", "--detach", &dir.to_string_lossy(), train],
        None,
    ) {
        Ok(o) if o.status.success() => Ok(dir),
        Ok(o) => Err(format!(
            "land: cannot stage train head for checks: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!("land: {e}")),
    }
}

pub(crate) fn land_drop_temp_worktree(path: &Path) {
    let s = path.to_string_lossy().to_string();
    let _ = run_git(&["worktree", "remove", "--force", &s], None);
    let _ = std::fs::remove_dir_all(path);
    let _ = run_git(&["worktree", "prune"], None);
}

/// Head-green gate: run the check adapter against the train head.
/// The error names the failing adapter, its exit code, and its tail.
pub(crate) fn land_run_checks(train: &str) -> Result<(), String> {
    let Some(adapter) = land_check_adapter() else {
        return Err("land: train head checks failed: no check adapter found (set FACTORY_CHECK_ADAPTER or run under a project with scripts/factory-check)".to_string());
    };
    let twt = land_temp_worktree(train)?;
    let out = Command::new(&adapter).current_dir(&twt).output();
    land_drop_temp_worktree(&twt);
    let out = out.map_err(|e| {
        format!(
            "land: train head checks failed: adapter {} could not run: {e}",
            adapter.display()
        )
    })?;
    if out.status.success() {
        return Ok(());
    }
    let code = out.status.code().unwrap_or(1);
    let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
    combined.push_str(&String::from_utf8_lossy(&out.stderr));
    Err(format!(
        "land: train head checks failed: adapter {} exited {code}:\n{}",
        adapter.display(),
        last_lines(&combined, 10)
    ))
}

/// Read-only reachability probe: the push must have somewhere to go.
pub(crate) fn land_remote_reachable() -> bool {
    run_git(&["ls-remote", "origin", "HEAD"], None)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Distinct member ticket numbers for this train (newest ledger rule
/// first, with the same back-compat fallback `member_branches` uses).
pub(crate) fn member_tickets(ledger: &DispatchLedger, train: &str) -> Vec<u64> {
    let mut out = Vec::new();
    for a in &ledger.attempts {
        if a.train_branch == train && !out.contains(&a.ticket) {
            out.push(a.ticket);
        }
    }
    if out.is_empty() {
        for a in &ledger.attempts {
            if !out.contains(&a.ticket) {
                out.push(a.ticket);
            }
        }
    }
    out.sort();
    out
}

pub(crate) fn land_short(sha: &str) -> String {
    sha.chars().take(8).collect()
}

/// Checkout dev for the release merge. The working tree is clean
/// (preflight), so the switch carries no unrelated work.
pub(crate) fn land_checkout_dev() -> Result<(), String> {
    match run_git(&["checkout", "-q", "dev"], None) {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!(
            "land: cannot checkout dev: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!("land: {e}")),
    }
}

/// Merge train→dev --no-ff with the train name in the message.
/// Returns the dev head short sha. On conflict the merge is aborted
/// and nothing is pushed or closed. An already-merged train
/// (re-run after a half-finished land) succeeds as a no-op.
pub(crate) fn land_merge_train(train: &str, msg: &str) -> Result<String, String> {
    match run_git(&["merge", "--no-ff", "--no-edit", "-m", msg, train], None) {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            let _ = run_git(&["merge", "--abort"], None);
            return Err(format!(
                "land: merge of {train} into dev failed ({}) — aborted, nothing pushed or closed",
                String::from_utf8_lossy(&o.stderr).trim()
            ));
        }
        Err(e) => {
            let _ = run_git(&["merge", "--abort"], None);
            return Err(format!("land: {e}"));
        }
    }
    Ok(land_short(
        &run_git(&["rev-parse", "HEAD"], None)
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default(),
    ))
}

pub(crate) fn land_push_dev() -> Result<(), String> {
    match run_git(&["push", "origin", "dev"], None) {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!(
            "land: push of dev to origin failed ({}) — merge stays local, re-run land to complete",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!("land: {e}")),
    }
}

/// Close one member ticket with the release note. Already-closed
/// tickets skip cleanly so a re-run after a half-finished land
/// completes closes without duplicates. Returns true when a close ran.
pub(crate) fn land_close_ticket(ticket: u64, note: &str) -> Result<bool, String> {
    let view = dgh(&[
        "issue",
        "view",
        &ticket.to_string(),
        "--json",
        "number,state",
    ])?;
    let v: serde_json::Value = serde_json::from_str(&view)
        .map_err(|e| format!("land: cannot parse gh issue view {ticket}: {e}"))?;
    if v.get("state")
        .and_then(|s| s.as_str())
        .unwrap_or_default()
        .eq_ignore_ascii_case("closed")
    {
        return Ok(false);
    }
    dgh(&["issue", "close", &ticket.to_string(), "--comment", note]).map_err(|e| {
        format!("land: close of #{ticket} failed: {e} — merge+push done, re-run land to complete")
    })?;
    Ok(true)
}

/// Release note stamped on every member-ticket close. Names the train
/// and its head (stable across plan and execution: the merge never
/// moves the train), so the dry-run plan shows the exact note.
pub(crate) fn land_release_note(train: &str) -> String {
    format!(
        "Landed {} into dev (train head {}).",
        train,
        land_short(&train_head(train))
    )
}

/// Dispatcher-context detector: land is human-owned and must never run
/// under automation. Dispatch attempt phases export FACTORY_SLOT for
/// isolation (see run_phase), so its presence marks a dispatcher-owned
/// process tree. FACTORY_DISPATCHER / FACTORY_DISPATCH are explicit
/// overrides for future automation callers.
pub(crate) fn land_under_automation() -> bool {
    for key in ["FACTORY_SLOT", "FACTORY_DISPATCHER", "FACTORY_DISPATCH"] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return true;
            }
        }
    }
    false
}

pub(crate) fn land_refusal() -> String {
    "land: refusing to run under automation — landing is human-owned. The dispatcher must never invoke `factory land`; ask a human to run it."
        .to_string()
}

/// Members of `train` whose branch tip is not an ancestor of the train
/// head (ticket #147). Train membership is not proof of shipment: only
/// ancestry is, so merged-then-dropped/advanced members are caught too.
/// A member branch that no longer resolves is unverifiable and reported.
/// Returns `(ticket, branch, reason)` per unshipped member, ticket-sorted.
pub(crate) fn unmerged_train_members(
    ledger: &DispatchLedger,
    train: &str,
) -> Vec<(u64, String, &'static str)> {
    let mut out = Vec::new();
    for t in member_tickets(ledger, train) {
        let Some(a) = train_member_attempt(ledger, t, train) else {
            continue;
        };
        if a.branch.is_empty() {
            continue;
        }
        if !branch_exists(&a.branch) {
            out.push((t, a.branch, "branch not found"));
        } else if !is_ancestor(&a.branch, train) {
            out.push((t, a.branch, "not merged into the train head"));
        }
    }
    out
}

/// Land refusal text naming every unshipped member (ticket #147).
pub(crate) fn land_unmerged_refusal(
    target: &str,
    unmerged: &[(u64, String, &'static str)],
) -> String {
    let mut msg = format!(
        "land: refusing {target} \u{2014} {} member(s) not merged into the train head:",
        unmerged.len()
    );
    for (t, b, why) in unmerged {
        msg.push_str(&format!("\n  #{t} ({b}): {why}"));
    }
    msg.push_str("\nmerge them with `factory release merge <ticket>` or drop them from the train, then re-run land");
    msg
}

pub fn cmd_land(json: bool, dry_run: bool, train_opt: Option<String>) -> i32 {
    let state = dispatch_state_dir();

    // Human-owned invariant: automation must never invoke land, not even
    // --dry-run (invoking it IS the approval). Refuse before anything else.
    if land_under_automation() {
        let msg = land_refusal();
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "train": train_opt.clone().unwrap_or_default(),
                    "dry_run": dry_run,
                    "steps": [{"step": "preflight", "status": "refused", "detail": msg}],
                })
            );
        }
        eprintln!("{msg}");
        return 1;
    }

    // Target train: explicit --train wins, else the open train. A named
    // branch outside the open record must still exist locally.
    let open = load_open_train(&state);
    let target: String = match train_opt.clone() {
        Some(b) => b,
        None => match &open {
            Some(t) => t.branch.clone(),
            None => {
                eprintln!("land: no open train — cut one with `release start` first");
                return 1;
            }
        },
    };
    if open.as_ref().map(|t| t.branch.as_str()) != Some(target.as_str()) && !branch_exists(&target)
    {
        eprintln!("land: train branch {target} not found — cut one with `release start` first");
        return 1;
    }
    if let Err(e) = train_land_preflight(&target) {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "train": target,
                    "dry_run": dry_run,
                    "steps": [{"step": "preflight", "status": "failed", "detail": e}],
                })
            );
        }
        eprintln!("{e}");
        return 1;
    }
    let ledger = load_ledger(&state);
    // #147: membership is not shipment — every member tip must already be
    // an ancestor of the train head before anything is checked or closed.
    let unmerged = unmerged_train_members(&ledger, &target);
    if !unmerged.is_empty() {
        let e = land_unmerged_refusal(&target, &unmerged);
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "train": target,
                    "dry_run": dry_run,
                    "steps": [{"step": "preflight", "status": "failed", "detail": e}],
                })
            );
        }
        eprintln!("{e}");
        return 1;
    }
    let tickets = member_tickets(&ledger, &target);
    let members = member_branches(&ledger, &target);
    let cleanup = cleanup_lines(&target, &members);
    let merge_msg = format!("Merge {target} into dev");
    let note = land_release_note(&target);
    if dry_run {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "train": target,
                    "dry_run": true,
                    "preflight": "ok",
                    "merge": merge_msg,
                    "push": "origin dev",
                    "close": tickets,
                    "note": note,
                    "cleanup": cleanup,
                    "steps": [
                        {"step": "preflight", "status": "ok"},
                        {"step": "merge", "status": "planned", "detail": merge_msg},
                        {"step": "push", "status": "planned", "detail": "origin dev"},
                        {"step": "closes", "status": "planned", "closed": tickets},
                        {"step": "cleanup", "status": "planned", "cleanup": cleanup},
                    ],
                })
            );
        } else {
            println!("land: dry-run plan for {target} (no changes made)");
            println!("  git checkout dev");
            println!("  git merge --no-ff --no-edit -m \"{merge_msg}\" {target}");
            println!("  git push origin dev");
            for t in &tickets {
                println!("  gh issue close {t} --comment \"{note}\"");
            }
            println!(
                "  remove train worktree {}",
                train_worktree_path(&state).display()
            );
            println!("  cleanup (human runs these, automation never deletes):");
            for line in &cleanup {
                println!("    {line}");
            }
        }
        return 0;
    }
    // --- sequence: merge train→dev --no-ff → push dev → close members ---
    if let Err(e) = land_checkout_dev() {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "train": target,
                    "dry_run": false,
                    "steps": [
                        {"step": "preflight", "status": "ok"},
                        {"step": "merge", "status": "failed", "detail": e},
                    ],
                })
            );
        }
        eprintln!("{e}");
        return 1;
    }
    // Merged-elsewhere / retry safety: a train already inside dev needs no
    // new merge commit. Verify (same ancestor check `release finish` uses)
    // and continue to push → closes → cleanup.
    let already_merged = train_merged_into_dev(&target);
    let (dev_short, merge_status) = if already_merged {
        (land_short(&train_head("dev")), "already-merged")
    } else {
        match land_merge_train(&target, &merge_msg) {
            Ok(s) => (s, "ok"),
            Err(e) => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "train": target,
                            "dry_run": false,
                            "steps": [
                                {"step": "preflight", "status": "ok"},
                                {"step": "merge", "status": "failed", "detail": e},
                            ],
                        })
                    );
                }
                eprintln!("{e}");
                return 1;
            }
        }
    };
    if let Err(e) = land_push_dev() {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "train": target,
                    "dry_run": false,
                    "merge": dev_short,
                    "steps": [
                        {"step": "preflight", "status": "ok"},
                        {"step": "merge", "status": merge_status, "detail": dev_short},
                        {"step": "push", "status": "failed", "detail": e},
                    ],
                })
            );
        }
        eprintln!("{e}");
        return 1;
    }
    let mut closed = Vec::new();
    let mut skipped = Vec::new();
    for t in &tickets {
        match land_close_ticket(*t, &note) {
            Ok(true) => closed.push(*t),
            Ok(false) => skipped.push(*t),
            Err(e) => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "train": target,
                            "dry_run": false,
                            "merge": dev_short,
                            "pushed": true,
                            "closed": closed,
                            "skipped": skipped,
                            "steps": [
                                {"step": "preflight", "status": "ok"},
                                {"step": "merge", "status": merge_status, "detail": dev_short},
                                {"step": "push", "status": "ok"},
                                {"step": "closes", "status": "failed", "detail": e, "closed": closed, "skipped": skipped},
                            ],
                        })
                    );
                }
                eprintln!("{e}");
                return 1;
            }
        }
    }
    // Same state path `release finish` uses: drop the train worktree,
    // close the train record, print cleanup (never execute it). A named
    // --train that is not the open train leaves the open record alone.
    remove_train_worktree(&state);
    if open.as_ref().map(|t| t.branch.as_str()) == Some(target.as_str()) {
        clear_train(&state);
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "train": target,
                "dry_run": false,
                "merge": dev_short,
                "pushed": true,
                "closed": closed,
                "skipped": skipped,
                "cleanup": cleanup,
                "steps": [
                    {"step": "preflight", "status": "ok"},
                    {"step": "merge", "status": merge_status, "detail": dev_short},
                    {"step": "push", "status": "ok"},
                    {"step": "closes", "status": "ok", "closed": closed, "skipped": skipped},
                    {"step": "cleanup", "status": "ok", "cleanup": cleanup},
                ],
            })
        );
    } else if already_merged {
        println!("land: {target} already merged into dev ({dev_short}) — verified merged elsewhere, skipping merge");
        println!("land: pushed dev to origin");
        for t in &closed {
            println!("land: closed #{t}");
        }
        for t in &skipped {
            println!("land: #{t} already closed, skipping");
        }
        println!("land: train {target} landed into dev");
        println!("cleanup (human runs these, automation never deletes):");
        for line in &cleanup {
            println!("  {line}");
        }
    } else {
        println!("land: merged {target} into dev ({dev_short})");
        println!("land: pushed dev to origin");
        for t in &closed {
            println!("land: closed #{t}");
        }
        for t in &skipped {
            println!("land: #{t} already closed, skipping");
        }
        println!("land: train {target} landed into dev");
        println!("cleanup (human runs these, automation never deletes):");
        for line in &cleanup {
            println!("  {line}");
        }
    }
    0
}
