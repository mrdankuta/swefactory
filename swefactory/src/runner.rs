//! Phase runner: bounded waits, process-tree kills, and subprocess execution.

use super::*;

/// What a bounded phase wait observed (ticket #94): the worker finished
/// on its own (success or failure), or the bound expired first and the
/// worker process tree was killed. A timeout is never a failure verdict —
/// the caller checkpoints it as interrupted (resumable), never *_failed.
#[derive(Debug, PartialEq)]
pub(crate) enum PhaseResult {
    Success(String),
    Failure(String),
    TimedOut(String),
}

/// Pure deadline check so tests pin the bound math with virtual times
/// (never wall-clock races): `true` once `now` reaches the deadline.
pub(crate) fn phase_deadline_exceeded(
    start: std::time::Instant,
    now: std::time::Instant,
    timeout: std::time::Duration,
) -> bool {
    now.duration_since(start) >= timeout
}

/// Kill the whole worker process tree, not just the direct child (ticket
/// #94): the child runs in its own process group (pgid == child pid), so
/// a negative-pgid kill reaches grandchildren (e.g. a `sleep` the runner
/// backgrounded) that outliving the shell would otherwise abandon.
#[cfg(unix)]
pub(crate) fn kill_process_tree(child: &mut std::process::Child) {
    let pgid = child.id() as i32;
    // Group kill first (grandchildren), then the child itself as fallback.
    let _ = Command::new("kill")
        .args(["-KILL", &format!("-{pgid}")])
        .status();
    let _ = child.kill();
}

/// Non-unix fallback: only the direct child can be signalled.
#[cfg(not(unix))]
pub(crate) fn kill_process_tree(child: &mut std::process::Child) {
    let _ = child.kill();
}

/// Run one phase (implement / verify / review) with slot + private TMPDIR
/// isolation, streaming running output live to the attempt log.
/// `timeout` bounds the wait for implement/review (None = unbounded,
/// used by verify): on expiry the worker process tree is killed, the
/// bound value is named in the log, and `TimedOut` carries the partial
/// output. Never wedges: every path returns, killed or finished.
///
/// Live streaming (ticket #95): the attempt log grows line-buffered as
/// the worker produces output, so `tail -f` and the future watch pane
/// show movement during long phases instead of one burst at completion.
/// A `running` header is appended before spawn (so a killed mid-stream
/// log is a byte-prefix of the completed shape: header + flushed lines),
/// each stdout/stderr line is appended verbatim as it arrives under one
/// shared append-mode lock (slot-owned file: no two phases share a log,
/// no two writers share a file, lines never interleave mid-line), and
/// only the exit/timeout footer is appended at the end — the worker
/// output section is never duplicated. The `PhaseResult` return strings
/// keep the historical grouped shape (stdout + "\\n" + stderr) so the
/// verdict reader and timeout callers see identical inputs.
/// Non-blank output lines arrive in per-stream order and match the old
/// capture-then-append content; blank-line framing may differ by flush
/// boundaries (line-buffered splits), which no transcript parser or the
/// `VERDICT:` reader depends on.
///
/// Reuse of the #85 partial-output path: transcript-bearing SSE scopes
/// (`dispatcher-live`, `ticket`) already re-read these same log files at
/// `stream_partial_ms()` (500ms default), so live appends surface to
/// viewers within that bound with no SSE code change.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_phase(
    backend: &dyn HermeticBuild,
    program: &str,
    args: &[&str],
    cwd: &std::path::Path,
    slot: &str,
    tmpdir: &std::path::Path,
    log: &std::path::Path,
    phase: &str,
    attempt_id: u64,
    ticket: u64,
    timeout: Option<std::time::Duration>,
) -> PhaseResult {
    use std::io::{BufRead, Write};
    // Live header first: the log visibly grows from phase start, and a
    // mid-stream kill leaves header + flushed lines as a prefix of the
    // completed shape (append-only from here: flushed bytes never move).
    append_log_append(log, &format!("--- {phase} {slot} running ---\n"));
    let mut child = match backend.spawn(program, args, cwd, slot, tmpdir) {
        Ok(c) => c,
        Err(e) => {
            append_log_append(
                log,
                &format!("--- {phase} failed to spawn {program}: {e} ---\n"),
            );
            log_event(log, attempt_id, ticket, phase, 1);
            return PhaseResult::Failure(String::new());
        }
    };
    // Shared append-mode handle so the two pipe-drain threads serialize
    // whole-line writes: per-file (slot-owned) and never mid-line mixed.
    let live: Option<std::sync::Arc<std::sync::Mutex<std::fs::File>>> = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .ok()
        .map(|f| std::sync::Arc::new(std::sync::Mutex::new(f)));
    // Drain both pipes on threads so a chatty worker can never block on a
    // full pipe while the main thread polls the deadline. Each thread
    // appends complete lines live (line-buffered) and collects its
    // stream's raw bytes for the grouped return value.
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let live_out = live.clone();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe.take() {
            let mut reader = std::io::BufReader::new(p);
            loop {
                let mut chunk = Vec::new();
                match reader.read_until(b'\n', &mut chunk) {
                    Ok(0) => break,
                    Ok(_) => {
                        buf.extend_from_slice(&chunk);
                        if let Some(live) = live_out.as_ref() {
                            let text = String::from_utf8_lossy(&chunk).into_owned();
                            let mut f = live.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = f.write_all(text.as_bytes());
                            let _ = f.flush();
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        buf
    });
    let live_err = live.clone();
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = err_pipe.take() {
            let mut reader = std::io::BufReader::new(p);
            loop {
                let mut chunk = Vec::new();
                match reader.read_until(b'\n', &mut chunk) {
                    Ok(0) => break,
                    Ok(_) => {
                        buf.extend_from_slice(&chunk);
                        if let Some(live) = live_err.as_ref() {
                            let text = String::from_utf8_lossy(&chunk).into_owned();
                            let mut f = live.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = f.write_all(text.as_bytes());
                            let _ = f.flush();
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        buf
    });
    // A final partial line without trailing newline still counts as
    // flushed output: the drain threads forward it at EOF as-is, and the
    // footers below start on their own line via append_log_append's
    // leading newline normalization is intentionally absent — footers
    // are full lines, so a missing trailing newline only glues the
    // footer marker to the partial line, which no parser depends on.
    // (In practice workers newline-terminate; tests pin line content.)
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(1);
                let out = out_handle.join().unwrap_or_default();
                let err = err_handle.join().unwrap_or_default();
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out),
                    String::from_utf8_lossy(&err)
                );
                // Output already streamed live: footer only, never
                // duplicated, so the completed log is running-header +
                // live lines + exit footer + event.
                append_log_append(log, &format!("--- {phase} {slot} (exit {code}) ---\n"));
                log_event(log, attempt_id, ticket, phase, code);
                if status.success() {
                    return PhaseResult::Success(combined);
                }
                return PhaseResult::Failure(combined);
            }
            Ok(None) => {}
            Err(e) => {
                append_log_append(log, &format!("--- {phase} wait failed: {e} ---\n"));
                log_event(log, attempt_id, ticket, phase, 1);
                kill_process_tree(&mut child);
                let _ = child.wait();
                let out = out_handle.join().unwrap_or_default();
                let err = err_handle.join().unwrap_or_default();
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out),
                    String::from_utf8_lossy(&err)
                );
                return PhaseResult::Failure(combined);
            }
        }
        if let Some(limit) = timeout {
            if phase_deadline_exceeded(start, std::time::Instant::now(), limit) {
                let secs = limit.as_secs();
                kill_process_tree(&mut child);
                let _ = child.wait();
                let out = out_handle.join().unwrap_or_default();
                let err = err_handle.join().unwrap_or_default();
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out),
                    String::from_utf8_lossy(&err)
                );
                // Partial output already flushed live stays in order;
                // only the timeout marker is appended (no duplication).
                append_log_append(
                    log,
                    &format!(
                        "--- {phase} {slot} timed out after {secs}s (phase timeout {secs}s exceeded) — worker process tree killed, resumable ---\n"
                    ),
                );
                log_event(log, attempt_id, ticket, phase, 124);
                return PhaseResult::TimedOut(combined);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

pub(crate) fn git_head(cwd: &std::path::Path) -> String {
    run_git(&["rev-parse", "HEAD"], Some(cwd))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

pub(crate) fn remove_worktree(path: &std::path::Path) {
    let s = path.to_string_lossy().to_string();
    let removed = run_git(&["worktree", "remove", "--force", &s], None)
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !removed {
        let _ = std::fs::remove_dir_all(path);
    }
    let _ = run_git(&["worktree", "prune"], None);
}

/// Cut (or re-attach) the ticket worktree, repairing stale registrations
/// (ticket #75): when the branch is registered at a directory that no
/// longer exists — a dead retry's admin entry, the #60 incident shape —
/// `git worktree add` fails with "already used by worktree at ..." and
/// every later pass would skip the ticket forever. Prune the dead entry
/// and retry so the attempt proceeds on a fresh worktree. An occupying
/// directory that still exists is only reaped when it is our own dead slot
/// under `state/worktrees/`; a foreign checkout is refused with the exact
/// recovery command instead of being touched. Never touches dev/main.
pub(crate) fn ensure_ticket_worktree(
    state: &std::path::Path,
    branch: &str,
    wt: &std::path::Path,
    base: &str,
) -> Result<(), String> {
    let wt_s = wt.to_string_lossy().to_string();
    // One add attempt: reuse form when the branch exists, fresh cut otherwise.
    let attempt_add = || {
        let branch_exists = run_git(&["rev-parse", "--verify", "--quiet", branch], None)
            .map(|o| o.status.success())
            .unwrap_or(false);
        let out = if branch_exists {
            run_git(&["worktree", "add", &wt_s, branch], None)
        } else {
            run_git(&["worktree", "add", &wt_s, "-b", branch, base], None)
        };
        match out {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
            Err(e) => Err(format!("failed to run: {e}")),
        }
    };
    // After one repair of the pinning registration, retry the add once.
    let retry_after_repair = |note: &str| match attempt_add() {
        Ok(()) => {
            println!("dispatch: {note} — fresh worktree cut for {branch}");
            Ok(())
        }
        Err(e) => Err(format!("worktree add failed after {note}: {e}")),
    };
    if let Err(first_err) = attempt_add() {
        // Repair window: drop dead admin entries, then look for the
        // registration that still pins the branch.
        let _ = run_git(&["worktree", "prune"], None);
        let listed = run_git(&["worktree", "list", "--porcelain"], None)
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let holder = parse_git_worktree_porcelain(&listed)
            .into_iter()
            .find(|w| w.branch == branch)
            .map(|w| w.path);
        match holder {
            Some(path) if !std::path::Path::new(&path).exists() => {
                // Directory absent: dead registration, safe to drop.
                let _ = run_git(&["worktree", "remove", "--force", &path], None);
                let _ = run_git(&["worktree", "prune"], None);
                retry_after_repair(&format!("stale worktree registration at {path} pruned"))
            }
            Some(path) => {
                let ours = std::path::Path::new(&path).starts_with(state.join("worktrees"));
                if ours {
                    // Our own dead slot (killed pass leftover): reap it.
                    remove_worktree(std::path::Path::new(&path));
                    retry_after_repair(&format!("dead slot worktree at {path} reaped"))
                } else {
                    Err(format!(
                            "worktree add failed ({first_err}); branch {branch} is checked out at {path} — refusing to touch a foreign checkout. Recover with: git worktree remove --force {path} (after confirming no live worker) or git worktree prune"
                        ))
                }
            }
            None => {
                // No registration pins the branch anymore (the prune
                // above already cleared it): retry once before giving up.
                retry_after_repair("pruning dead worktree entries").map_err(|e| {
                        format!(
                            "{e} (first failure: {first_err}). Recover with: git worktree prune && git worktree list"
                        )
                    })
            }
        }
    } else {
        Ok(())
    }
}
