//! The dispatch ledger and its records: attempts, forks, memos, tasks, locks, timeouts, concurrency.

use super::*;

// ---------------------------------------------------------------------------
// DISPATCH LOOP (ticket #13)
//
// SAFETY CONTRACT (asserted in tests/cli_dispatch.rs, not just documented):
// The dispatcher NEVER lands and NEVER touches dev/main. There is
// deliberately NO code path in this section that pushes, merges into,
// checks out-and-commits-to, or branch-forces dev or main. Worktrees are
// cut from HEAD (read-only rev-parse) and removed afterwards; review runs
// in a second detached worktree. The human owns the train→dev review and
// the land. `git fetch` / `git push` do not appear here at all.
// ---------------------------------------------------------------------------

#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct DispatchAttempt {
    pub(crate) id: u64,
    pub(crate) ticket: u64,
    pub(crate) attempt_no: u64,
    pub(crate) base_commit: String,
    #[serde(default)]
    pub(crate) head_commit: String,
    pub(crate) branch: String,
    pub(crate) worktree: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) exit_code: i32,
    pub(crate) log_path: String,
    pub(crate) started_at: String,
    pub(crate) finished_at: String,
    #[serde(default)]
    pub(crate) train_branch: String,
    /// Checkpointed phase (ticket #60, spec #59): plan | implement |
    /// verify | review. `#[serde(default)]` keeps pre-checkpoint ledgers
    /// parsing; missing/empty reads as phase-unknown under the old rules.
    #[serde(default)]
    pub(crate) phase: String,
    /// Resume count (ticket #61, spec #59): how many dispatch passes have
    /// resumed this attempt from its checkpoint. `#[serde(default)]` keeps
    /// pre-resume ledgers parsing (0 = never resumed); surfaced in every
    /// human and machine status/log row so an audit tells a resume apart.
    #[serde(default)]
    pub(crate) resumed: u64,
    /// Bounded-wait expiry (ticket #94): `true` when the bound expired and
    /// the worker tree was killed (row reads `{phase}_interrupted`,
    /// resumable). `#[serde(default)]` keeps older ledgers parsing.
    #[serde(default)]
    pub(crate) timed_out: bool,
    /// The bound value in seconds that expired (ticket #94): named in the
    /// log and status output. 0 = no expiry. `#[serde(default)]` keeps
    /// older ledgers parsing.
    #[serde(default)]
    pub(crate) timeout_secs: u64,
    /// Persistent-terminal address (ticket #127, spec #125 follow-up):
    /// the `hc` terminal running this attempt (`t11-impl-a1`), empty for
    /// subprocess attempts and pre-terminal ledgers (`#[serde(default)]`).
    /// Recorded when the terminal spawns so `log` and the board can
    /// surface liveness even if the dispatcher never returns.
    #[serde(default)]
    pub(crate) terminal: String,
    /// Build backend that ran this attempt (spec #112, ticket #116):
    /// `"host"` for the default backend. `#[serde(default)]` keeps
    /// pre-backend ledgers parsing (absent reads as host, the only
    /// backend that ever ran them).
    #[serde(default = "default_backend_name")]
    pub(crate) backend: String,
}

/// Default build backend name (spec #112): the host. Every attempt
/// records this unless a future backend opt-in overrides it.
pub fn default_backend_name() -> String {
    "host".to_string()
}

/// Build backend seam (spec #112, ticket #116): one trait that runs an
/// attempt command against its worktree and streams output line by line
/// into the existing live-log path. The host is the default
/// implementation (today's behavior, zero change); Docker/Podman arrive
/// as later implementations behind the same seam.
pub trait HermeticBuild {
    /// Backend identity recorded per attempt (`host`, `docker`, ...).
    fn backend_name(&self) -> &'static str;
    /// Spawn the attempt command. Implementations set cwd, slot env,
    /// and tmpdir exactly like the historical host path; streaming,
    /// timeouts, and exit-code handling stay in `run_phase`.
    fn spawn(
        &self,
        program: &str,
        args: &[&str],
        cwd: &std::path::Path,
        slot: &str,
        tmpdir: &std::path::Path,
    ) -> std::io::Result<std::process::Child>;
}

/// Default host backend: today's behavior, byte-identical.
pub struct HostBackend;

impl HermeticBuild for HostBackend {
    fn backend_name(&self) -> &'static str {
        "host"
    }
    fn spawn(
        &self,
        program: &str,
        args: &[&str],
        cwd: &std::path::Path,
        slot: &str,
        tmpdir: &std::path::Path,
    ) -> std::io::Result<std::process::Child> {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .env("FACTORY_SLOT", slot)
            .env("TMPDIR", tmpdir)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.spawn()
    }
}

#[derive(Serialize, serde::Deserialize, Default)]
pub(crate) struct DispatchLedger {
    #[serde(default)]
    pub(crate) attempts: Vec<DispatchAttempt>,
    /// Answer delivery keys (`<ticket>:<id>:<hash>`) already handed to a
    /// brief (ticket #44). `#[serde(default)]` keeps pre-answer ledgers
    /// parsing; single-use depends on this surviving restarts.
    #[serde(default)]
    pub(crate) delivered_answers: Vec<String>,
    /// Exactly-once admission keys (ticket #62, spec #59): client-generated
    /// keys bound to the operation fingerprint of the pass that first
    /// carried them. `#[serde(default)]` keeps pre-key ledgers parsing;
    /// records older than the retention horizon read as absent.
    #[serde(default)]
    pub(crate) idempotency_keys: Vec<IdempotencyRecord>,
    /// Decision memos for hooks/approvals (ticket #67, spec #59
    /// follow-up): first-write-wins answers scoped to the attempt, so a
    /// restart finds the stored answer instead of re-prompting.
    /// `#[serde(default)]` keeps pre-memo ledgers parsing (absent reads
    /// as an empty cache, never an error).
    #[serde(default)]
    pub(crate) decision_memos: Vec<DecisionMemo>,
    /// Live task nodes for the observable task graph (ticket #70, spec
    /// #59): one record per task the attempt is currently running or
    /// waiting on. `#[serde(default)]` keeps pre-task ledgers parsing
    /// (absent reads as no live tasks, never an error). Terminal tasks
    /// leave the graph on the ledger commit that marks them terminal;
    /// the graph view filters to live rows and never writes.
    #[serde(default)]
    pub(crate) tasks: Vec<LiveTask>,
    /// Foreground/background tasks owned by attempts (ticket #86 rework
    /// of #69, spec #59 follow-up): work that outlives the turn.
    /// Renamed from the accepted #69 slice's `tasks` to `owned_tasks`
    /// so both features coexist with landed #70's live task graph
    /// (`tasks: Vec<LiveTask>`). `#[serde(default)]` keeps pre-task
    /// ledgers parsing (no migration: empty means the old rules apply
    /// for one pass, then owned tasks record normally).
    #[serde(default)]
    pub(crate) owned_tasks: Vec<DispatchTask>,
    /// Persisted bottom-up unwind order (ticket #86 rework of #69):
    /// effect names in the order their owning tasks undid them. Appended
    /// before each save so a kill mid-abort resumes from the persisted
    /// prefix — nothing undone twice, none skipped. `#[serde(default)]`
    /// keeps old ledgers parsing.
    #[serde(default)]
    pub(crate) abort_log: Vec<String>,
    /// Experiment forks (ticket #80, spec #65): named lines branched at a
    /// parent attempt entry. `#[serde(default)]` keeps pre-fork ledgers
    /// parsing (no migration: unforked tickets behave exactly as before).
    #[serde(default)]
    pub(crate) forks: Vec<ForkRecord>,
}

/// Ledger shared by a pass's worker threads (ticket #92): every mutation
/// happens under this one mutex, so the in-memory state is always
/// complete, and every persist carries the full state. Guards are always
/// short-lived leaf blocks — never held across a subprocess wait — so
/// workers overlap in real work while ledger writes stay serialized.
/// A poisoned mutex (a worker panicked mid-guard) recovers its inner
/// ledger: the next pass's stale-lease reaper converts any running row
/// the panic left behind into a resumable checkpoint.
pub(crate) type SharedLedger = std::sync::Mutex<DispatchLedger>;

pub(crate) fn lock_ledger(shared: &SharedLedger) -> std::sync::MutexGuard<'_, DispatchLedger> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// Mint a ledger row atomically (ticket #92): the row id, the push, and
/// the row index resolve under ONE held guard, so concurrent wave workers
/// can neither mint duplicate ids nor compute each other's index.
/// Both admission paths (spec-gate refusal, fresh attempt) mint here;
/// callers pass `id: 0` and use the returned authoritative id.
pub(crate) fn push_attempt_row(
    shared: &SharedLedger,
    mut attempt: DispatchAttempt,
) -> (u64, usize) {
    let mut ledger = lock_ledger(shared);
    let id = ledger.attempts.iter().map(|a| a.id).max().unwrap_or(0) + 1;
    attempt.id = id;
    ledger.attempts.push(attempt);
    (id, ledger.attempts.len() - 1)
}

/// One link in a fork's lineage chain, oldest-first (ticket #81,
/// spec #65): `kind` is `"attempt"` (a fork rooted at an attempt line)
/// or `"fork"` (a nested fork rooted at a parent fork line); `no` is
/// the attempt number or parent fork number; `name` is empty for
/// attempts and the parent fork name for nested links.
#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct ForkLineageLink {
    pub(crate) ticket: u64,
    pub(crate) kind: String,
    pub(crate) no: u64,
    pub(crate) entry: u64,
    #[serde(default)]
    pub(crate) name: String,
}

/// Default lifecycle state for a fork row written before this ticket
/// (ticket #82): a live line, never interrupted — older rows render
/// exactly as before with no migration.
pub(crate) fn default_fork_status() -> String {
    "forked".to_string()
}

/// Default ownership for a fork row written before this ticket
/// (ticket #73): fully independent — older rows behave exactly as
/// before with no migration.
pub(crate) fn default_fork_ownership() -> String {
    "ownerless".to_string()
}

/// One experiment line (ticket #80, spec #65): the fork inherits the
/// parent attempt's transcript prefix up to and including `parent_entry`
/// and continues independently in its own worktree, branch, slot, and log.
/// The parent transcript is never written by a fork.
///
/// Lineage (ticket #81): `lineage` is the full chain oldest-first;
/// `parent_fork` names the immediate parent fork (empty when the parent
/// is an attempt). `#[serde(default)]` keeps pre-lineage ledgers parsing
/// (no migration: older forks render their chain from the parent
/// attempt + entry they already carry).
///
/// Lifecycle (ticket #82): `status` is the per-line replay state —
/// `"forked"` (live), `"implement_interrupted"` (interrupted,
/// resumable) — and `resumed` counts resumes of this same line.
/// `#[serde(default)]` keeps pre-lifecycle rows parsing as live lines
/// with no resume history (no migration: unforked tickets and old rows
/// behave exactly as before).
///
/// Ownership (ticket #73): `ownership` is `"owned"` (subagent-style:
/// aborting the parent propagates, cleanup follows the owned line) or
/// `"ownerless"` (fully independent, the default). `#[serde(default)]`
/// keeps pre-ownership rows parsing as ownerless (no migration: old
/// forks behave exactly as before).
#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct ForkRecord {
    pub(crate) id: u64,
    pub(crate) ticket: u64,
    pub(crate) fork_no: u64,
    pub(crate) name: String,
    pub(crate) parent_attempt: u64,
    pub(crate) parent_entry: u64,
    #[serde(default)]
    pub(crate) parent_fork: String,
    #[serde(default)]
    pub(crate) lineage: Vec<ForkLineageLink>,
    #[serde(default = "default_fork_ownership")]
    pub(crate) ownership: String,
    pub(crate) slot: String,
    pub(crate) branch: String,
    pub(crate) worktree: String,
    pub(crate) log_path: String,
    #[serde(default)]
    pub(crate) base_commit: String,
    pub(crate) started_at: String,
    #[serde(default = "default_fork_status")]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) resumed: u64,
}

/// One stored hook/approval decision (ticket #67, spec #59 follow-up):
/// the attempt scope it belongs to, the decision key, and the winning
/// value the first writer stored. Repeats observe this row instead of
/// re-asking; a fresh attempt starts with no rows. `#[serde(default)]`
/// keeps pre-memo ledgers parsing (absent reads as an empty cache).
#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct DecisionMemo {
    pub(crate) ticket: u64,
    pub(crate) attempt: u64,
    pub(crate) key: String,
    pub(crate) decision: String,
    pub(crate) stored_at: String,
}

/// One stored exactly-once outcome (ticket #62, spec #59): the key, the
/// operation fingerprint it is bound to, and the admitted attempt facts a
/// repeat replays with a replay marker instead of double-admitting.
#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct IdempotencyRecord {
    pub(crate) key: String,
    pub(crate) operation: String,
    pub(crate) ticket: u64,
    pub(crate) attempt_no: u64,
    pub(crate) status: String,
    pub(crate) stored_at: String,
}

// --- live task graph (ticket #70, spec #59 follow-up) ---------------------
//
// One observable graph of everything live: every live task of an attempt
// is a node carrying its owner edge (the owning task, or the attempt
// itself when parent is absent), its kind (parent | child | background |
// foreground; empty reads as "task"), its status, and what it is waiting
// on. Terminal tasks (done | failed | aborted | cancelled | completed, or
// any status ending _done | _failed | _aborted | _cancelled | _completed)
// leave the graph on the ledger commit that marks them terminal — the
// view filters to live rows. Later tickets (#68 waiting policies, #69
// background scope) own the write paths; this slice only records and
// reads the nodes so the dispatcher screen and debugging share one view.
/// One live task node in the observable task graph.
#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct LiveTask {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) ticket: u64,
    /// Attempt number this task belongs to (matches DispatchAttempt.attempt_no).
    #[serde(default)]
    pub(crate) attempt: u64,
    /// Owning task id; None means owned directly by the attempt itself.
    #[serde(default)]
    pub(crate) parent: Option<String>,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) status: String,
    /// Task ids (or resources) this task is waiting on; empty means none.
    #[serde(default)]
    pub(crate) waits_on: Vec<String>,
    /// Waiting policy for a parent task (ticket #68, spec #59): ""
    /// (no policy) | "all-settled" | "fail-fast". `#[serde(default)]`
    /// keeps pre-wait ledgers parsing (absent reads as no policy).
    #[serde(default)]
    pub(crate) wait_policy: String,
    /// Replay-safe children may run again after a kill mid-wait (ticket
    /// #68, spec #59); anything else never runs twice. `#[serde(default)]`
    /// keeps pre-wait ledgers parsing (absent reads as not replay-safe).
    #[serde(default)]
    pub(crate) replay_safe: bool,
}

/// `true` once a task has reached a terminal state and must leave the
/// live graph. Centralized so human and JSON modes agree.
pub(crate) fn is_task_terminal(status: &str) -> bool {
    matches!(
        status,
        "done" | "failed" | "aborted" | "cancelled" | "completed"
    ) || status.ends_with("_done")
        || status.ends_with("_failed")
        || status.ends_with("_aborted")
        || status.ends_with("_cancelled")
        || status.ends_with("_completed")
}

/// Owner edge for one node: `task:<parent>` when owned by another task,
/// else `attempt:T<ticket>-a<attempt>` for the attempt itself.
pub(crate) fn task_owner(t: &LiveTask) -> String {
    match &t.parent {
        Some(p) => format!("task:{p}"),
        None => format!("attempt:T{}-a{}", t.ticket, t.attempt),
    }
}

/// Display kind; empty records read as the generic "task".
pub(crate) fn task_kind_text(t: &LiveTask) -> &str {
    if t.kind.is_empty() {
        "task"
    } else {
        t.kind.as_str()
    }
}

// --- foreground/background owned tasks + bottom-up abort (ticket #86
// rework of #69, spec #59 follow-up) ------------------------------------
//
// Work that outlives the turn, and abort that cleans up in order.
// A background task belongs to the attempt but not to its current work:
// the attempt reads idle while only background tasks run, and an ordinary
// abort of the current work leaves background tasks alone. Aborting with
// background scope stops background tasks and everything they own.
//
// Aborts unwind bottom-up: owned work aborts before its owner and each
// task's own cleanup runs only once its owned work is done, so every task
// undoes its own effects. Effects undo newest-first within a task; tasks
// unwind deepest-first (ties break by task id, ascending) so the order is
// deterministic across a kill and its resume. Each undone effect is
// appended to the ledger `abort_log` and the task's `undone` list BEFORE
// the atomic save, so a kill mid-abort resumes from the persisted prefix:
// no effect undone twice, none skipped. The FACTORY_KILL_ABORT_AT seam
// (an effect name) exits(1) right after persisting that effect, exactly
// like a kill -9 at that instant. No migration: ledgers without
// `owned_tasks` read as empty and every command below is a no-op over them.
/// One unit of work owned by an attempt (ticket #86 rework of #69).
///
/// Lives in `DispatchLedger::owned_tasks` (renamed from the accepted #69
/// slice's `tasks` so it coexists with #70's live task graph).
#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct DispatchTask {
    pub(crate) id: u64,
    pub(crate) ticket: u64,
    pub(crate) attempt: u64,
    pub(crate) name: String,
    /// `foreground` (the attempt's current work) or `background` (work
    /// that outlives the turn). Missing reads as foreground.
    #[serde(default = "task_default_scope")]
    pub(crate) scope: String,
    /// `running`, `done`, or `aborted`. Missing reads as running.
    #[serde(default = "task_default_status")]
    pub(crate) status: String,
    /// Owning task id, `None` for roots.
    #[serde(default)]
    pub(crate) parent: Option<u64>,
    /// Owned effects, created oldest-first; undone newest-first.
    #[serde(default)]
    pub(crate) effects: Vec<String>,
    /// Already-undone effects (persisted prefix of the unwind).
    #[serde(default)]
    pub(crate) undone: Vec<String>,
}

pub(crate) fn task_default_scope() -> String {
    "foreground".to_string()
}

pub(crate) fn task_default_status() -> String {
    "running".to_string()
}

/// Depth of a task in the ownership tree (roots are 0). Missing parents
/// read as roots so a torn fixture can never loop the unwind.
pub(crate) fn task_depth(tasks: &[DispatchTask], id: u64) -> usize {
    let mut depth = 0;
    let mut current = id;
    let mut guard = tasks.len().saturating_add(1);
    while guard > 0 {
        guard -= 1;
        let Some(t) = tasks.iter().find(|t| t.id == current) else {
            break;
        };
        match t.parent {
            Some(p) if p != current && tasks.iter().any(|o| o.id == p) => {
                depth += 1;
                current = p;
            }
            _ => break,
        }
    }
    depth
}

/// Scope filter for an abort: ordinary aborts stop foreground tasks only;
/// background scope additionally stops background tasks (and everything
/// they own, which inherits the owner's scope through the tree).
pub(crate) fn task_in_abort_scope(t: &DispatchTask, background: bool) -> bool {
    if background {
        return true;
    }
    t.scope != "background"
}

/// Bottom-up unwind plan: indexes into `ledger.owned_tasks` for this
/// ticket, deepest-owned work first, ties by task id ascending.
/// Deterministic so a resume replays the same order from persisted
/// progress.
pub(crate) fn abort_plan(ledger: &DispatchLedger, ticket: u64, background: bool) -> Vec<usize> {
    let mut plan: Vec<usize> = ledger
        .owned_tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.ticket == ticket && t.status == "running" && task_in_abort_scope(t, background)
        })
        .map(|(i, _)| i)
        .collect();
    plan.sort_by_key(|&i| {
        (
            std::cmp::Reverse(task_depth(&ledger.owned_tasks, ledger.owned_tasks[i].id)),
            ledger.owned_tasks[i].id,
        )
    });
    plan
}

/// `true` while the attempt has no running foreground work but still owns
/// running background work: the attempt reads idle, the work outlives it.
pub(crate) fn attempt_idle_background(ledger: &DispatchLedger, ticket: u64, attempt: u64) -> bool {
    let owned: Vec<&DispatchTask> = ledger
        .owned_tasks
        .iter()
        .filter(|t| t.ticket == ticket && t.attempt == attempt && t.status == "running")
        .collect();
    !owned.is_empty() && owned.iter().all(|t| t.scope == "background")
}

/// Running background tasks owned by this attempt (shared by human and
/// machine surfaces so both carry identical facts).
pub(crate) fn attempt_background_running(
    ledger: &DispatchLedger,
    ticket: u64,
    attempt: u64,
) -> u64 {
    ledger
        .owned_tasks
        .iter()
        .filter(|t| {
            t.ticket == ticket
                && t.attempt == attempt
                && t.status == "running"
                && t.scope == "background"
        })
        .count() as u64
}

/// Implementer/reviewer seam: shell out only, never an API client.
/// Overridable via FACTORY_PI_BIN for hermetic tests.
pub(crate) fn pi_bin() -> String {
    std::env::var("FACTORY_PI_BIN").unwrap_or_else(|_| "pi".to_string())
}

/// Agent-runtime seam: herdr-core's `hc` CLI (sidecar: core owns terminal
/// liveness, the dispatch ledger owns audit). Shell out only, never an API
/// client. Overridable via FACTORY_HC_BIN for hermetic tests.
pub(crate) fn hc_bin() -> String {
    std::env::var("FACTORY_HC_BIN").unwrap_or_else(|_| "hc".to_string())
}

/// State root: FACTORY_STATE_DIR, else <cwd>/factory/.state.
/// Read-only state-dir handle (spec #27: handlers read through the
/// ledger module, logs dir, `gh` seam, and git runner — never writable).
pub fn dispatch_state_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FACTORY_STATE_DIR") {
        return PathBuf::from(dir);
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("factory")
        .join(".state")
}

/// Worker-pool bounds (ticket #92): the conservative default preserves
/// today's serial pass byte-for-byte; the cap keeps parallel spend and
/// worktree fan-out bounded. One setting, two surfaces: the CLI flag and
/// the dispatcher UI read and write through the same resolver below.
pub const CONCURRENCY_DEFAULT: usize = 1;
pub const CONCURRENCY_MIN: usize = 1;
pub const CONCURRENCY_MAX: usize = 8;

/// Where the dispatcher UI persists the operator's level. The pass reads
/// it fresh every time, so a change applies from the next pass with no
/// restart. Never committed: local operator state, like the ledger.
pub(crate) fn concurrency_file(state: &std::path::Path) -> PathBuf {
    state.join("concurrency")
}

/// Parse one concurrency value against the shared bounds. `None` (absent)
/// reads as the conservative default; anything outside 1-8 names the
/// bounds. Single choke point so the CLI and the UI can never disagree.
pub(crate) fn parse_concurrency(raw: Option<&str>) -> Result<usize, String> {
    match raw {
        None => Ok(CONCURRENCY_DEFAULT),
        Some(v) => match v.trim().parse::<usize>() {
            Ok(n)
                if (CONCURRENCY_MIN..=CONCURRENCY_MAX).contains(&n) =>
            {
                Ok(n)
            }
            _ => Err(format!(
                "dispatch: concurrency {v} out of bounds ({CONCURRENCY_MIN}-{CONCURRENCY_MAX}, default {CONCURRENCY_DEFAULT})"
            )),
        },
    }
}

/// Shared resolver (ticket #92): the CLI flag and the dispatcher UI agree
/// at all times because both read through this one function. Precedence:
/// explicit flag, then FACTORY_MAX_CONCURRENT, then legacy MAX_CONCURRENT,
/// then the UI-persisted file, then the conservative default.
pub fn resolve_max_concurrent(
    flag: Option<usize>,
    state: &std::path::Path,
) -> Result<usize, String> {
    if let Some(n) = flag {
        return parse_concurrency(Some(&n.to_string()));
    }
    for key in ["FACTORY_MAX_CONCURRENT", "MAX_CONCURRENT"] {
        if let Ok(v) = std::env::var(key) {
            return parse_concurrency(Some(&v));
        }
    }
    match std::fs::read_to_string(concurrency_file(state)) {
        Ok(v) => parse_concurrency(Some(&v)),
        Err(_) => Ok(CONCURRENCY_DEFAULT),
    }
}

/// Where the effective level comes from: environment pins beat the saved
/// UI setting, which beats the default. The UI shows this beside the
/// control so the operator always knows what won.
pub fn concurrency_source(state: &std::path::Path) -> &'static str {
    for key in ["FACTORY_MAX_CONCURRENT", "MAX_CONCURRENT"] {
        if std::env::var_os(key).is_some() {
            return "environment (the saved setting is ignored until it is unset)";
        }
    }
    if concurrency_file(state).is_file() {
        return "saved setting (change it here or with --concurrency)";
    }
    "default (serial pass, unchanged behavior)"
}

/// Persist the operator's level from the dispatcher UI. Validates the
/// same bounds the CLI enforces; the next pass reads it with no restart.
pub fn set_concurrency_level(state: &std::path::Path, raw: &str) -> Result<usize, String> {
    let n = parse_concurrency(Some(raw))?;
    std::fs::create_dir_all(state)
        .map_err(|e| format!("dispatch: cannot create {}: {e}", state.display()))?;
    std::fs::write(concurrency_file(state), format!("{n}\n"))
        .map_err(|e| format!("dispatch: cannot save concurrency: {e}"))?;
    Ok(n)
}

pub(crate) fn dispatch_max_concurrent() -> usize {
    resolve_max_concurrent(None, &dispatch_state_dir()).unwrap_or(CONCURRENCY_DEFAULT)
}

pub(crate) fn dispatch_max_attempts() -> u64 {
    std::env::var("MAX_ATTEMPTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2)
        .max(1)
}

/// Bash parity bounds (ticket #94): the bash dispatcher wrapped the
/// implementer in `timeout $TIMEOUT_IMPL` (1800s) and the reviewer in
/// `timeout $TIMEOUT_REVIEW` (1200s). The Rust pass bounds the same waits
/// so a hung agent can never wedge the loop: on expiry the worker process
/// tree is killed and the row becomes a resumable checkpoint via the
/// existing interrupt/reaper path (never a stuck lease). Same bounds story
/// as the concurrency level: env knob, clamped, flag wins when given.
pub(crate) const DEFAULT_IMPLEMENT_TIMEOUT_SECS: u64 = 1800;
pub(crate) const DEFAULT_REVIEW_TIMEOUT_SECS: u64 = 1200;

pub(crate) fn parse_timeout_env(name: &str, def: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(def)
        .max(1)
}

pub(crate) fn env_implement_timeout_secs() -> u64 {
    parse_timeout_env("TIMEOUT_IMPL", DEFAULT_IMPLEMENT_TIMEOUT_SECS)
}

pub(crate) fn env_review_timeout_secs() -> u64 {
    parse_timeout_env("TIMEOUT_REVIEW", DEFAULT_REVIEW_TIMEOUT_SECS)
}

/// Effective implement bound: explicit flag wins, else the env knob.
pub(crate) fn implement_timeout_secs(flag: Option<u64>) -> u64 {
    flag.unwrap_or_else(env_implement_timeout_secs).max(1)
}

/// Effective review bound: explicit flag wins, else the env knob.
pub(crate) fn review_timeout_secs(flag: Option<u64>) -> u64 {
    flag.unwrap_or_else(env_review_timeout_secs).max(1)
}

/// One line naming both effective bounds, shared by dry-run and status so
/// every surface states the same values in the same words.
pub(crate) fn timeout_bounds_line(impl_secs: u64, review_secs: u64) -> String {
    format!("timeouts: implement={impl_secs}s review={review_secs}s")
}

pub(crate) fn now_stamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// `gh` via the FACTORY_GH_BIN seam, with mise stdout noise filtered.
pub(crate) fn dgh(args: &[&str]) -> Result<String, String> {
    let out = run_gh_output(args)?;
    if !out.status.success() {
        return Err(format!(
            "gh {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(stdout
        .lines()
        .filter(|l| !l.starts_with("mise "))
        .collect::<Vec<_>>()
        .join("\n"))
}

pub(crate) fn ledger_path(state: &std::path::Path) -> PathBuf {
    state.join("dispatch.json")
}

pub(crate) fn load_ledger(state: &std::path::Path) -> DispatchLedger {
    std::fs::read_to_string(ledger_path(state))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Atomic ledger write (temp file + rename) so concurrent workers never
/// observe a torn ledger; each attempt also owns its worktree, log, slot,
/// and TMPDIR, so no mutable state is ever shared.
pub(crate) fn save_ledger(state: &std::path::Path, ledger: &DispatchLedger) -> Result<(), String> {
    std::fs::create_dir_all(state)
        .map_err(|e| format!("cannot create {}: {e}", state.display()))?;
    let tmp = state.join("dispatch.json.tmp");
    let text = serde_json::to_string_pretty(ledger)
        .map_err(|e| format!("cannot serialize ledger: {e}"))?;
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write ledger: {e}"))?;
    std::fs::rename(&tmp, ledger_path(state)).map_err(|e| format!("cannot replace ledger: {e}"))?;
    Ok(())
}

// --- replayable attempts, slice 1: phase checkpoints (ticket #60, spec #59)
//
// Each attempt records its phase as it moves (plan, implement, verify,
// review); the checkpoint is committed BEFORE side-effecting work begins,
// never after. A kill mid-tool surfaces as interrupted (resumable) —
// visibly distinct from failed (a negative tool, test, or review verdict,
// which keeps its existing *_failed status byte-for-byte).
//
// Atomicity: the checkpoint rides the same temp-file + rename as every
// ledger write, so a crash during the checkpoint itself leaves either the
// old or the new ledger on disk, never a torn one. The
// FACTORY_CHECKPOINT_CRASH seam below exists only to pin that guarantee
// in tests: it writes tmp and exits before the rename, exactly like a
// kill -9 at that instant.

/// Attempt phases in run order. The checkpoint is committed before each
/// phase's side-effecting work begins.
pub(crate) const ATTEMPT_PHASES: &[&str] = &["plan", "implement", "verify", "review"];

/// Phase on the record, or "unknown" for ledgers written before
/// checkpoints existed (no migration: old rows behave under the old rules).
pub(crate) fn attempt_phase(a: &DispatchAttempt) -> &str {
    if a.phase.is_empty() {
        "unknown"
    } else {
        a.phase.as_str()
    }
}

/// `true` for `{phase}_interrupted`: killed, expired, or stopped mid-tool
/// (resumable). Negative verdicts stay `{stage}_failed` (needs a fix).
pub(crate) fn is_interrupted_status(status: &str) -> bool {
    status.ends_with("_interrupted")
}

/// Resumable machines read: interrupted attempts may run again without
/// consuming the attempt budget. Shared by human and JSON modes.
pub(crate) fn is_resumable(a: &DispatchAttempt) -> bool {
    is_interrupted_status(&a.status)
}

/// Live vs finished (ticket #90): running or interrupted attempts still
/// own the loop; everything else is finished history to summarize, not dump.
pub(crate) fn is_live_attempt(a: &DispatchAttempt) -> bool {
    matches!(a.status.as_str(), "impl_running" | "review_running")
        || is_interrupted_status(&a.status)
}

/// Finished-history rows shown before the `--all` opt-in (ticket #90):
/// live attempts always render, plus this many of the most recent finished.
pub(crate) const HISTORY_RECENT_LIMIT: usize = 8;

/// Counts of attempts by status, alphabetical for stable output.
pub(crate) fn count_by_status<'a, I>(statuses: I) -> Vec<(String, usize)>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for s in statuses {
        *counts.entry(s).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(s, n)| (s.to_string(), n))
        .collect()
}

/// Compact `state xN` words for a history/totals line.
pub(crate) fn counts_words(counts: &[(String, usize)]) -> String {
    counts
        .iter()
        .map(|(s, n)| format!("{s} x{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Newest resumable checkpoint wins (ticket #61, spec #59): the newest
/// record for this ticket, when it reads interrupted. An older
/// interrupted row under a newer running/done/failed row never resumes —
/// the newer history stands and no fork is admitted.
pub(crate) fn newest_resumable_index(ledger: &DispatchLedger, ticket: u64) -> Option<usize> {
    let newest = ledger
        .attempts
        .iter()
        .enumerate()
        .filter(|(_, a)| a.ticket == ticket)
        .max_by_key(|(_, a)| (a.attempt_no, a.id))
        .map(|(i, _)| i)?;
    is_resumable(&ledger.attempts[newest]).then_some(newest)
}

/// Words shared by every human surface when an attempt carries resume
/// history; empty for never-resumed rows so old output is byte-identical.
pub(crate) fn resumed_suffix(a: &DispatchAttempt) -> String {
    if a.resumed == 0 {
        String::new()
    } else {
        format!(" Resumed from checkpoint {} time(s).", a.resumed)
    }
}

/// Calm words for paused-and-will-resume states (ticket #63, spec #59):
/// a restart must never read as breakage to Builder Bea. The
/// replay-safety blind spot stays in output copy, not docs alone:
/// resume replays the interrupted phase only where the underlying step
/// is replay-safe, and anything else waits for the next decision
/// instead of repeating a side effect.
pub(crate) const PAUSED_CALM_LINE: &str =
    "Paused, not broken \u{2014} this attempt will resume on the next pass.";
pub(crate) const REPLAY_BLIND_SPOT_LINE: &str =
    "Resume replays the interrupted phase only where the underlying step is replay-safe; anything else waits for the next decision instead of repeating a side effect.";

/// Print the calm footer on a human surface that lists attempts, only
/// when a resumable row exists. Machine modes already carry the same
/// phase/interrupted/resumed facts; this adds no new facts, only tone.
pub(crate) fn print_paused_copy(resumable_present: bool) {
    if resumable_present {
        println!("{PAUSED_CALM_LINE}");
        println!("{REPLAY_BLIND_SPOT_LINE}");
    }
}

/// Commit the phase checkpoint before side-effecting work begins. Atomic
/// (tmp + rename): a crash between the two leaves the previous ledger.
pub(crate) fn checkpoint_phase(
    state: &std::path::Path,
    shared: &SharedLedger,
    idx: usize,
    phase: &str,
) -> Result<(), String> {
    debug_assert!(ATTEMPT_PHASES.contains(&phase), "unknown phase {phase}");
    {
        let mut ledger = lock_ledger(shared);
        ledger.attempts[idx].phase = phase.to_string();
    }
    // Serialize + tmp-write + rename under one lock so concurrent worker
    // saves can never interleave into a torn file, and rename order
    // matches snapshot order (the disk always holds the newest snapshot
    // taken, never an older one renamed later).
    let _write = LEDGER_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ledger = lock_ledger(shared);
    std::fs::create_dir_all(state)
        .map_err(|e| format!("cannot create {}: {e}", state.display()))?;
    let tmp = state.join("dispatch.json.tmp");
    let text = serde_json::to_string_pretty(&*ledger)
        .map_err(|e| format!("cannot serialize ledger: {e}"))?;
    std::fs::write(&tmp, &text).map_err(|e| format!("cannot write ledger: {e}"))?;
    // Test-only kill seam: behave exactly like a crash after the tmp
    // write but before the rename (orphaned tmp, previous ledger intact).
    if std::env::var("FACTORY_CHECKPOINT_CRASH").as_deref() == Ok(phase) {
        std::process::exit(1);
    }
    std::fs::rename(&tmp, ledger_path(state)).map_err(|e| format!("cannot replace ledger: {e}"))?;
    Ok(())
}

/// Atomic ledger persist shared by every worker: serialize + tmp-write +
/// rename under one lock so concurrent saves can never interleave into a
/// torn file, and rename order matches snapshot order (the disk always
/// holds the newest snapshot taken). Never holds the ledger lock while
/// acquiring the save lock anywhere else, so no lock ordering cycles.
pub(crate) static LEDGER_SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn save_shared_ledger(
    state: &std::path::Path,
    shared: &SharedLedger,
) -> Result<(), String> {
    let _write = LEDGER_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ledger = lock_ledger(shared);
    save_ledger(state, &ledger)
}

/// Serializes concurrent train mutations (ticket #92): two workers whose
/// reviews accept in the same wave must cut/merge into the train one at a
/// time, exactly as sequential passes do. Lock order is always train-then-
/// ledger (leaf ledger blocks only), so no deadlock cycle exists.
pub(crate) static TRAIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Exactly-once key retention horizon (ticket #62, spec #59): a repeat
/// inside this window replays the stored outcome; older records read as
/// absent so the same key admits anew. Stated in `dispatch once --help`.
pub(crate) const IDEMPOTENCY_KEY_RETENTION_SECS: u64 = 24 * 3600;

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `true` while the record still guards its key: stored within the
/// retention horizon. Older records read as absent (admit anew).
pub(crate) fn idempotency_live(r: &IdempotencyRecord) -> bool {
    r.stored_at
        .parse::<u64>()
        .map(|t| now_secs().saturating_sub(t) <= IDEMPOTENCY_KEY_RETENTION_SECS)
        .unwrap_or(false)
}

/// Operation fingerprint a key binds to on first use: the sorted open
/// ticket numbers this pass surveys. The same survey is the same
/// operation (safe to replay); a different survey is a different
/// operation (reusing the key is rejected).
pub(crate) fn idempotency_operation(tickets: &[u64]) -> String {
    let mut sorted = tickets.to_vec();
    sorted.sort_unstable();
    format!(
        "dispatch-once:{}",
        sorted
            .iter()
            .map(|t| t.to_string())
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// Test-only kill seam: when FACTORY_KILL_PHASE names this phase, behave
/// exactly like a kill mid-tool — the checkpointed phase is already on
/// disk, the attempt reads interrupted (resumable), never failed.
pub(crate) fn simulated_kill_phase(phase: &str) -> bool {
    std::env::var("FACTORY_KILL_PHASE").as_deref() == Ok(phase)
}

/// Atomic mkdir lock so two concurrent `dispatch once` processes serialize
/// instead of double-scheduling the same ticket.
pub(crate) struct DispatchLock {
    pub(crate) path: PathBuf,
}

impl DispatchLock {
    pub(crate) fn acquire(path: PathBuf) -> Option<Self> {
        std::fs::create_dir(&path).ok()?;
        Some(Self { path })
    }
}

impl Drop for DispatchLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

pub(crate) fn dispatch_active(ledger: &DispatchLedger) -> usize {
    ledger
        .attempts
        .iter()
        .filter(|a| a.status == "impl_running" || a.status == "review_running")
        .count()
}

pub(crate) fn dgh_labels(view: &serde_json::Value) -> Vec<String> {
    view.get("labels")
        .and_then(|l| l.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|l| {
                    if let Some(s) = l.as_str() {
                        Some(s.to_string())
                    } else {
                        l.get("name")
                            .and_then(|n| n.as_str())
                            .map(|s| s.to_string())
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `Depends on: #9, #10` references in a ticket body.
pub(crate) fn depends_on(body: &str) -> Vec<u64> {
    let mut deps = Vec::new();
    let low = body.to_lowercase();
    let mut search = low.as_str();
    while let Some(idx) = search.find("depends on:") {
        search = &search[idx + "depends on:".len()..];
        let line = search.lines().next().unwrap_or("");
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '#' {
                let mut num = String::new();
                while let Some(d) = chars.peek() {
                    if d.is_ascii_digit() {
                        num.push(*d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if let Ok(n) = num.parse::<u64>() {
                    deps.push(n);
                }
            }
        }
        search = &search[line.len().min(search.len())..];
    }
    deps
}

/// `Spec issue: #N` / `Spec: #N` / `Part of #N` reference in a ticket body (#none → None).
pub(crate) fn linked_spec(body: &str) -> Option<u64> {
    let low = body.to_lowercase();
    let mut idx = 0;
    while idx < low.len() {
        let rest = &low[idx..];
        // Earliest marker in the body wins (mirrors the bash dispatcher's
        // first-match scan), so a `Part of` link ahead of a `Spec:` mention
        // resolves to the former.
        let found = ["spec issue:", "spec:", "part of"]
            .iter()
            .filter_map(|m| rest.find(m).map(|i| (i, m.len())))
            .min();
        let Some((i, len)) = found else {
            break;
        };
        let segment = rest[i + len..].lines().next().unwrap_or("");
        if let Some(h) = segment.find('#') {
            let num: String = segment[h + 1..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = num.parse::<u64>() {
                return Some(n);
            }
        }
        idx += i + len;
    }
    None
}

/// Inline freeze gate for a ticket's linked spec: body hash must match the
/// latest SPEC-APPROVED comment hash (same canonical hash as `freeze`).
pub(crate) fn dispatch_verify_spec(spec: u64) -> Result<(), String> {
    let text = dgh(&[
        "issue",
        "view",
        &spec.to_string(),
        "--json",
        "number,title,body,state,comments",
    ])?;
    let v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("cannot parse gh issue view {spec}: {e}"))?;
    let body = v.get("body").and_then(|b| b.as_str()).unwrap_or("");
    let hash = body_hash(body);
    let mut approved: Option<String> = None;
    if let Some(comments) = v.get("comments").and_then(|c| c.as_array()) {
        for c in comments {
            if let Some(b) = c.get("body").and_then(|b| b.as_str()) {
                if let Some(h) = extract_approved_hash(b) {
                    approved = Some(h);
                }
            }
        }
    }
    if approved.as_deref() == Some(hash.as_str()) {
        Ok(())
    } else {
        Err(format!(
            "freeze MISMATCH: #{spec} body={hash} approved={} — re-freeze required",
            approved.as_deref().unwrap_or("none")
        ))
    }
}

pub(crate) fn gh_comment(ticket: u64, body: &str) {
    if let Err(e) = dgh(&["issue", "comment", &ticket.to_string(), "--body", body]) {
        eprintln!("dispatch: gh comment #{ticket} failed: {e}");
    }
}

pub(crate) fn gh_relabel(ticket: u64, remove: Option<&str>, add: &str) {
    let t = ticket.to_string();
    let mut owned = vec!["issue".to_string(), "edit".to_string(), t];
    if let Some(r) = remove {
        owned.push("--remove-label".to_string());
        owned.push(r.to_string());
    }
    owned.push("--add-label".to_string());
    owned.push(add.to_string());
    let refs: Vec<&str> = owned.iter().map(|s| s.as_str()).collect();
    if let Err(e) = dgh(&refs) {
        eprintln!("dispatch: gh edit #{ticket} failed: {e}");
    }
}

pub(crate) fn append_log_append(log_path: &std::path::Path, text: &str) {
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        let _ = f.write_all(text.as_bytes());
    }
}

pub(crate) fn append_log(log_path: &std::path::Path, text: &str) {
    let mut existing = std::fs::read_to_string(log_path).unwrap_or_default();
    existing.push_str(text);
    let _ = std::fs::write(log_path, existing);
}

pub(crate) fn log_event(
    log_path: &std::path::Path,
    attempt_id: u64,
    ticket: u64,
    phase: &str,
    code: i32,
) {
    append_log(
        log_path,
        &format!(
            "{}\n",
            serde_json::json!({"attempt": attempt_id, "ticket": ticket, "phase": phase, "event": "done", "code": code, "ts": now_stamp()})
        ),
    );
}
