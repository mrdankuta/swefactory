//! Release trains: cut, merge, drop, finish, abandon, and branch resolution.

use super::*;

// ---------------------------------------------------------------------------
// RELEASE TRAIN (ticket #14)
//
// SAFETY CONTRACT (asserted in tests/cli_release.rs, not just documented):
// Release automation NEVER touches dev/main and NEVER deletes branches.
// There is deliberately NO code path here that pushes, merges into,
// checks out-and-commits-to, or branch-forces dev or main, and NO code
// path that executes `branch -D/-d` or `worktree remove` on anything but
// the train worktree itself. `git fetch`, `rev-parse`, `merge-base
// --is-ancestor`, `log`, and `status` are read-only. Train merges use
// `--no-ff --no-edit` ONLY with `merge --abort` on conflict — nothing is
// ever forced. `finish`/`abandon` only PRINT branch cleanup for the human;
// the human owns the train→dev merge and the land. No `git push` appears
// in this section at all.
// ---------------------------------------------------------------------------

#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct TrainState {
    pub(crate) branch: String,
    pub(crate) base_commit: String,
    #[serde(default = "default_train_status")]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) created_at: String,
}

pub(crate) fn default_train_status() -> String {
    "open".to_string()
}

pub(crate) fn train_path(state: &std::path::Path) -> PathBuf {
    state.join("train.json")
}

pub(crate) fn load_open_train(state: &std::path::Path) -> Option<TrainState> {
    let text = std::fs::read_to_string(train_path(state)).ok()?;
    let train: TrainState = serde_json::from_str(&text).ok()?;
    if train.status == "open" && !train.branch.is_empty() {
        Some(train)
    } else {
        None
    }
}

pub(crate) fn save_train(state: &std::path::Path, train: &TrainState) -> Result<(), String> {
    std::fs::create_dir_all(state)
        .map_err(|e| format!("cannot create {}: {e}", state.display()))?;
    let tmp = state.join("train.json.tmp");
    let text =
        serde_json::to_string_pretty(train).map_err(|e| format!("cannot serialize train: {e}"))?;
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write train: {e}"))?;
    std::fs::rename(&tmp, train_path(state)).map_err(|e| format!("cannot replace train: {e}"))?;
    Ok(())
}

pub(crate) fn clear_train(state: &std::path::Path) {
    let _ = std::fs::remove_file(train_path(state));
    let _ = std::fs::remove_file(state.join("train.json.tmp"));
}

/// YYYYMMDD stamp for `integration/<stamp>-<slug>` (parity with bash
/// `date +%Y%m%d`; hermetic fallback keeps tests deterministic).
pub(crate) fn date_stamp() -> String {
    if let Ok(out) = Command::new("date").arg("+%Y%m%d").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) {
                return s;
            }
        }
    }
    "19700101".to_string()
}

pub(crate) fn rev_parse_ok(rev: &str) -> Option<String> {
    run_git(&["rev-parse", "--verify", "--quiet", rev], None)
        .ok()
        .filter(|o| o.status.success())?;
    run_git(&["rev-parse", rev], None)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Read-only base for a new train: origin/dev, else dev, else HEAD.
/// Never checks out anything.
pub(crate) fn resolve_train_base() -> String {
    for candidate in ["origin/dev", "dev"] {
        if let Some(sha) = rev_parse_ok(candidate) {
            return sha;
        }
    }
    rev_parse_ok("HEAD").unwrap_or_else(|| "HEAD".to_string())
}

pub(crate) fn branch_exists(branch: &str) -> bool {
    run_git(&["rev-parse", "--verify", "--quiet", branch], None)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub(crate) fn is_ancestor(ancestor: &str, descendant: &str) -> bool {
    run_git(&["merge-base", "--is-ancestor", ancestor, descendant], None)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Train worktree lives under the state dir so hermetic tests with an
/// isolated FACTORY_STATE_DIR never collide (never a sibling ../-train).
pub(crate) fn train_worktree_path(state: &std::path::Path) -> PathBuf {
    state.join("train-worktree")
}

pub(crate) fn ensure_train_worktree(
    state: &std::path::Path,
    train: &str,
) -> Result<PathBuf, String> {
    let twt = train_worktree_path(state);
    let listed = run_git(&["worktree", "list", "--porcelain"], None)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if listed.contains(&format!("worktree {}", twt.to_string_lossy())) {
        return Ok(twt);
    }
    if twt.exists() {
        return Err(format!(
            "release: {} exists but is not a registered worktree — remove it first",
            twt.display()
        ));
    }
    if let Some(parent) = twt.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("release: cannot create {}: {e}", parent.display()))?;
    }
    match run_git(&["worktree", "add", &twt.to_string_lossy(), train], None) {
        Ok(o) if o.status.success() => Ok(twt),
        Ok(o) => Err(format!(
            "release: git worktree add failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!("release: {e}")),
    }
}

pub(crate) fn remove_train_worktree(state: &std::path::Path) {
    let twt = train_worktree_path(state);
    let s = twt.to_string_lossy().to_string();
    let removed = run_git(&["worktree", "remove", "--force", &s], None)
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !removed {
        let _ = std::fs::remove_dir_all(&twt);
    }
    let _ = run_git(&["worktree", "prune"], None);
}

/// Latest recorded branch for a ticket: prefer an attempt already on this
/// train, else the newest attempt with any branch.
/// Branch to merge for a ticket (ticket #148). The reviewed branch wins:
/// the newest `review_done` attempt (preferring one already on this
/// train), never merely the newest ledger row — a rework or recovery
/// attempt on a fresh branch must not displace what the reviewer approved.
/// Returns `(branch, reviewed)`; `reviewed == false` means no attempt
/// reached `review_done` and the newest ledger branch is a fallback the
/// caller must warn about.
pub(crate) fn ticket_branch_resolution(
    ledger: &DispatchLedger,
    ticket: u64,
    train: &str,
) -> Option<(String, bool)> {
    let newest = |pred: &dyn Fn(&DispatchAttempt) -> bool| -> Option<&DispatchAttempt> {
        ledger
            .attempts
            .iter()
            .filter(|a| a.ticket == ticket && !a.branch.is_empty() && pred(a))
            .max_by_key(|a| a.id)
    };
    if let Some(a) = newest(&|a| a.status == "review_done" && a.train_branch == train)
        .or_else(|| newest(&|a| a.status == "review_done"))
    {
        return Some((a.branch.clone(), true));
    }
    newest(&|a| a.train_branch == train)
        .or_else(|| newest(&|_| true))
        .map(|a| (a.branch.clone(), false))
}

pub(crate) fn ticket_branch_for_merge(
    ledger: &DispatchLedger,
    ticket: u64,
    train: &str,
) -> Option<String> {
    ticket_branch_resolution(ledger, ticket, train).map(|(b, _)| b)
}

/// Dispatcher scratch files that must never ride a ticket branch into
/// the train (ticket #148).
pub(crate) const DISPATCHER_ARTIFACTS: [&str; 3] =
    ["HANDOFF.md", ".factory-brief.md", ".factory-prompt.md"];

/// Merge a ticket branch into the train worktree with --no-ff --no-edit
/// ONLY. On conflict the merge is aborted and Err is returned — nothing
/// is ever forced and the train stays untouched.
pub(crate) fn do_train_merge(
    ticket: u64,
    tbranch: &str,
    train: &str,
    state: &std::path::Path,
) -> Result<String, String> {
    let twt = ensure_train_worktree(state, train)?;
    let found = run_git(&["rev-parse", "--verify", "--quiet", tbranch], Some(&twt))
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !found {
        return Err(format!("release: ticket branch {tbranch} not found"));
    }
    let dirty = run_git(&["status", "--porcelain"], Some(&twt))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(true);
    if dirty {
        return Err(format!(
            "release: train worktree {} is dirty — refusing",
            twt.display()
        ));
    }
    let msg = format!("Merge ticket #{ticket} ({tbranch}) into {train}");
    match run_git(
        &["merge", "--no-ff", "--no-edit", "-m", &msg, tbranch],
        Some(&twt),
    ) {
        Ok(o) if o.status.success() => {}
        Ok(_) => {
            let _ = run_git(&["merge", "--abort"], Some(&twt));
            return Err(format!(
                "release: merge of #{ticket} conflicted — aborted, train untouched"
            ));
        }
        Err(e) => {
            let _ = run_git(&["merge", "--abort"], Some(&twt));
            return Err(format!("release: {e}"));
        }
    }
    strip_dispatcher_artifacts(&twt, &msg)?;
    let short = run_git(&["rev-parse", "--short", "HEAD"], Some(&twt))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    Ok(short)
}

/// Remove dispatcher artifacts the merge just introduced (present in HEAD,
/// absent from the train's previous tip) and amend the merge commit to
/// say so. Files already on the train before this merge are left alone.
pub(crate) fn strip_dispatcher_artifacts(twt: &std::path::Path, msg: &str) -> Result<(), String> {
    let mut stripped = Vec::new();
    for path in DISPATCHER_ARTIFACTS {
        let in_head = run_git(&["cat-file", "-e", &format!("HEAD:{path}")], Some(twt))
            .map(|o| o.status.success())
            .unwrap_or(false);
        let in_prev = run_git(&["cat-file", "-e", &format!("HEAD^1:{path}")], Some(twt))
            .map(|o| o.status.success())
            .unwrap_or(false);
        if in_head && !in_prev {
            let rm = run_git(&["rm", "-q", "--", path], Some(twt))
                .map_err(|e| format!("release: {e}"))?;
            if !rm.status.success() {
                return Err(format!(
                    "release: could not strip {path} from the train merge"
                ));
            }
            stripped.push(path);
        }
    }
    if stripped.is_empty() {
        return Ok(());
    }
    let full = format!(
        "{msg}\n\nStripped dispatcher artifacts: {}",
        stripped.join(", ")
    );
    let am = run_git(&["commit", "-q", "--amend", "-m", &full], Some(twt))
        .map_err(|e| format!("release: {e}"))?;
    if !am.status.success() {
        return Err("release: could not record stripped dispatcher artifacts".to_string());
    }
    Ok(())
}

/// Newest merge of this ticket without a descendant Revert (a merge whose
/// subject already has a descendant `Revert "<subject>"` was dropped
/// before — keep looking older). Read-only.
pub(crate) fn find_unreverted_merge(
    twt: &std::path::Path,
    ticket: u64,
    train: &str,
) -> Option<(String, String)> {
    let out = run_git(
        &[
            "log",
            "--format=%H",
            "--merges",
            &format!("--grep=Merge ticket #{ticket} "),
            train,
        ],
        Some(twt),
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    .unwrap_or_default();
    for cand in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let subject = run_git(&["log", "-1", "--format=%s", cand], Some(twt))
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        if subject.is_empty() {
            continue;
        }
        let reverts = run_git(
            &[
                "log",
                "--format=%H",
                "--fixed-strings",
                &format!("--grep=Revert \"{subject}\""),
            ],
            Some(twt),
        )
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
        let mut dropped = false;
        for rsha in reverts.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if run_git(&["merge-base", "--is-ancestor", cand, rsha], Some(twt))
                .map(|o| o.status.success())
                .unwrap_or(false)
            {
                dropped = true;
                break;
            }
        }
        if dropped {
            continue;
        }
        return Some((cand.to_string(), subject));
    }
    None
}

pub(crate) fn member_branches(ledger: &DispatchLedger, train: &str) -> Vec<String> {
    let mut out = Vec::new();
    for a in &ledger.attempts {
        if a.train_branch == train && !a.branch.is_empty() && !out.contains(&a.branch) {
            out.push(a.branch.clone());
        }
    }
    if out.is_empty() {
        // Back-compat: ledgers written before train_branch existed.
        for a in &ledger.attempts {
            if !a.branch.is_empty() && !out.contains(&a.branch) {
                out.push(a.branch.clone());
            }
        }
    }
    out.sort();
    out
}

pub(crate) fn train_head(train: &str) -> String {
    run_git(&["rev-parse", train], None)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Cut a new integration train from the dev base and record it open.
/// Shared by `release start` and dispatch auto-cut (T35): same refusal
/// when a train is already open (never two open trains), same refusal
/// when the branch name exists, same dev base. Returns the train branch.
/// Read-write: creates the branch + train.json. Never touches dev/main.
pub(crate) fn cut_train(state: &std::path::Path, slug_opt: Option<&str>) -> Result<String, String> {
    if let Err(e) = std::fs::create_dir_all(state) {
        return Err(format!("release: cannot create {}: {e}", state.display()));
    }
    if let Some(existing) = load_open_train(state) {
        return Err(format!(
            "release: train already open ({}) — merge or abandon it first; never two open trains",
            existing.branch
        ));
    }
    let mut slug = slugify(slug_opt.unwrap_or("train"));
    if slug.is_empty() {
        slug = "train".to_string();
    }
    let stamp = date_stamp();
    let train = format!("integration/{stamp}-{slug}");
    if branch_exists(&train) {
        return Err(format!(
            "release: branch {train} already exists — refusing to reuse"
        ));
    }
    let base = resolve_train_base();
    match run_git(&["branch", &train, &base], None) {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            return Err(format!(
                "release: git branch failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ));
        }
        Err(e) => {
            return Err(format!("release: {e}"));
        }
    }
    let record = TrainState {
        branch: train.clone(),
        base_commit: base.clone(),
        status: "open".to_string(),
        created_at: now_stamp(),
    };
    if let Err(e) = save_train(state, &record) {
        return Err(format!("release: {e}"));
    }
    Ok(train)
}

pub fn cmd_release_start(json: bool, slug_opt: Option<&str>) -> i32 {
    let state = dispatch_state_dir();
    let base_hint = resolve_train_base();
    match cut_train(&state, slug_opt) {
        Ok(train) => {
            // Base was resolved inside cut_train; re-read for the report.
            let base = load_open_train(&state)
                .map(|t| t.base_commit)
                .unwrap_or(base_hint);
            if json {
                println!(
                    "{}",
                    serde_json::json!({"train": train, "base": base, "open": true})
                );
            } else {
                println!("release: train {train} cut from {base}");
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

pub fn cmd_release_status(json: bool) -> i32 {
    let state = dispatch_state_dir();
    let Some(train) = load_open_train(&state) else {
        if json {
            println!("{{\"open\":false}}");
        } else {
            println!("release: no open train");
        }
        return 0;
    };
    let ledger = load_ledger(&state);
    let members = member_branches(&ledger, &train.branch);
    let head = train_head(&train.branch);
    // #147: warn (never change behavior) about listed-but-unshipped members.
    let unmerged = unmerged_train_members(&ledger, &train.branch);
    if json {
        let unmerged_json: Vec<serde_json::Value> = unmerged
            .iter()
            .map(|(t, b, why)| serde_json::json!({"ticket": t, "branch": b, "reason": why}))
            .collect();
        println!(
            "{}",
            serde_json::json!({"open": true, "train": train.branch, "base": train.base_commit, "status": train.status, "head": head, "members": members, "unmerged": unmerged_json})
        );
    } else {
        println!(
            "release: open train {} (base {})",
            train.branch,
            train.base_commit.chars().take(8).collect::<String>()
        );
        println!("--- member ticket branches ---");
        if members.is_empty() {
            println!("(none)");
        } else {
            for m in &members {
                println!("{m}");
            }
        }
        if !unmerged.is_empty() {
            println!("--- UNMERGED members (land will refuse) ---");
            for (t, b, why) in &unmerged {
                println!("#{t} ({b}): {why}");
            }
        }
        println!("--- train head (CI-relevant) ---");
        if head.is_empty() {
            println!("train branch {} not present locally", train.branch);
        } else {
            println!("{head}");
        }
    }
    0
}

pub fn cmd_release_merge(json: bool, ticket_raw: &str) -> i32 {
    let ticket = match parse_issue_number(ticket_raw) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("release: {e}");
            return 1;
        }
    };
    let state = dispatch_state_dir();
    let Some(train) = load_open_train(&state) else {
        eprintln!("release: no open train");
        return 1;
    };
    let ledger = load_ledger(&state);
    let Some((tbranch, reviewed)) = ticket_branch_resolution(&ledger, ticket, &train.branch) else {
        eprintln!("release: no recorded branch for ticket #{ticket}");
        return 1;
    };
    if !reviewed {
        eprintln!(
            "release: WARNING no reviewed attempt recorded for #{ticket} — merging newest ledger branch {tbranch}; confirm it is the branch the reviewer approved"
        );
    }
    match do_train_merge(ticket, &tbranch, &train.branch, &state) {
        Ok(short) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"train": train.branch, "ticket": ticket, "branch": tbranch, "head": short, "merged": true})
                );
            } else {
                println!("release: #{ticket} merged into {} ({short})", train.branch);
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

pub fn cmd_release_drop(json: bool, ticket_raw: &str) -> i32 {
    let ticket = match parse_issue_number(ticket_raw) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("release: {e}");
            return 1;
        }
    };
    let state = dispatch_state_dir();
    let Some(train) = load_open_train(&state) else {
        eprintln!("release: no open train");
        return 1;
    };
    let twt = match ensure_train_worktree(&state, &train.branch) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let found = find_unreverted_merge(&twt, ticket, &train.branch);
    let Some((merge_sha, _subject)) = found else {
        eprintln!(
            "release: ticket #{ticket} is NOT merged into {} (or already dropped) — nothing to drop",
            train.branch
        );
        return 1;
    };
    match run_git(&["revert", "-m", "1", "--no-edit", &merge_sha], Some(&twt)) {
        Ok(o) if o.status.success() => {}
        Ok(_) => {
            let _ = run_git(&["revert", "--abort"], Some(&twt));
            eprintln!("release: revert of #{ticket} conflicted — aborted");
            return 1;
        }
        Err(e) => {
            let _ = run_git(&["revert", "--abort"], Some(&twt));
            eprintln!("release: revert failed: {e}");
            return 1;
        }
    }
    let short = run_git(&["rev-parse", "--short", "HEAD"], Some(&twt))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if json {
        println!(
            "{}",
            serde_json::json!({"train": train.branch, "ticket": ticket, "dropped": true, "revert": short})
        );
    } else {
        println!(
            "release: ticket #{ticket} dropped from {} (revert {short})",
            train.branch
        );
    }
    0
}

/// Human-merge candidates, in order. Both are read-only checks; the human
/// may have merged locally (`dev`) or the checkout may only have the
/// remote (`origin/dev`).
pub(crate) fn train_merged_into_dev(train: &str) -> bool {
    for dev in ["dev", "origin/dev"] {
        if branch_exists(dev) && is_ancestor(train, dev) {
            return true;
        }
    }
    false
}

pub(crate) fn cleanup_lines(train: &str, members: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    for m in members {
        lines.push(format!("git branch -d {m}"));
    }
    lines.push(format!("git branch -d {train}"));
    lines.push("git worktree prune".to_string());
    lines
}

/// Verify the human merged the open train into dev and close it:
/// remove the train worktree, clear the train row, return the branch,
/// its member branches, and the human-run cleanup lines (never executed
/// here — branches are never deleted by automation). Shared by `release
/// finish` and dispatch auto-finish (T35): identical merge predicate
/// (ancestor check + empty-train guard), identical effects.
pub(crate) fn finish_train_closed(
    state: &std::path::Path,
) -> Result<(String, Vec<String>, Vec<String>), String> {
    let train = load_open_train(state).ok_or_else(|| "release: no open train".to_string())?;
    if !train_merged_into_dev(&train.branch) {
        return Err(format!(
            "release: train {} not merged into dev — human must merge first",
            train.branch
        ));
    }
    // An empty train (head == base) is trivially an ancestor but was never
    // landed: refuse only when dev still points at the same commit (no
    // human merge happened). After a human `--no-ff` merge of an empty
    // train, dev has a new merge commit so dev != train and finish succeeds.
    let head_now = train_head(&train.branch);
    if head_now.is_empty() {
        return Err(format!(
            "release: train {} not merged into dev — human must merge first",
            train.branch
        ));
    }
    let dev_head = rev_parse_ok("dev")
        .or_else(|| rev_parse_ok("origin/dev"))
        .unwrap_or_default();
    if head_now == train.base_commit && head_now == dev_head {
        return Err(format!(
            "release: train {} not merged into dev — human must merge first",
            train.branch
        ));
    }
    let ledger = load_ledger(state);
    let members = member_branches(&ledger, &train.branch);
    remove_train_worktree(state);
    clear_train(state);
    let cleanup = cleanup_lines(&train.branch, &members);
    Ok((train.branch, members, cleanup))
}

pub fn cmd_release_finish(json: bool) -> i32 {
    let state = dispatch_state_dir();
    match finish_train_closed(&state) {
        Ok((branch, _members, cleanup)) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"train": branch, "merged": true, "cleanup": cleanup})
                );
            } else {
                println!("release: train {branch} merged into dev");
                println!("cleanup (human runs these, automation never deletes):");
                for line in &cleanup {
                    println!("  {line}");
                }
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

pub fn cmd_release_abandon(json: bool) -> i32 {
    let state = dispatch_state_dir();
    let Some(train) = load_open_train(&state) else {
        eprintln!("release: no open train");
        return 1;
    };
    // No merge check by design: an unmerged train closes cleanly.
    remove_train_worktree(&state);
    clear_train(&state);
    if json {
        println!(
            "{}",
            serde_json::json!({"train": train.branch, "abandoned": true})
        );
    } else {
        println!("release: train {} abandoned (unmerged)", train.branch);
    }
    0
}
