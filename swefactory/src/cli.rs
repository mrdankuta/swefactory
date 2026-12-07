//! Command-line surface: the `Cli` parser, every subcommand enum, `run()`, and the start-here screen.

use super::*;

/// swefactory: the software factory as a product (single static binary).
#[derive(Parser, Debug)]
#[command(
    name = "factory",
    version,
    about = "swefactory — production-grade software, consumer-simple UX"
)]
/// CLI parser (also the shape future HTTP handlers mirror: one function
/// per command below). The binary in `main.rs` is a thin wrapper over
/// [`run`]; handlers call the `cmd_*` functions directly.
pub struct Cli {
    /// Emit machine-parseable JSON for every command that produces output.
    #[arg(long, global = true)]
    pub(crate) json: bool,

    #[command(subcommand)]
    pub(crate) command: Option<Commands>,
}

/// Project files `factory status` treats as project presence.
pub(crate) const STATUS_PROJECT_FILES: &[&str] =
    &["AGENTS.md", "GLOSSARY.md", "scripts/factory-check"];

/// Default transcript tail (lines) for `factory log` when --tail is absent.
/// 50 lines bounds a context window (~a few KB) while keeping enough story;
/// --tail 0 opts into the full transcript.
pub(crate) const LOG_DEFAULT_TAIL: usize = 50;

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Print the factory version.
    Version,
    /// One-screen factory health: version, project files, open train,
    /// live attempts, loop state, plus a compact finished-history summary
    /// (counts by state, most recent first). Full per-ticket history stays
    /// behind `factory log <ticket>`. Read-only: observing changes nothing.
    /// Exit 0 whenever the state was read successfully (even when empty);
    /// nonzero only on unreadable state (missing/corrupt ledger) with the
    /// cause named. The global --json flag selects machine output.
    Status,
    /// Ticket history: per-attempt entries newest-first with outcome
    /// summaries before bounded transcripts. Read-only: observing changes
    /// nothing. Exit 0 whenever the state was read successfully (even when
    /// the ticket has no attempts); nonzero only on unreadable state (bad
    /// ticket number, missing/corrupt ledger) with the cause named.
    /// --tail N shows the last N transcript lines (default 50); --tail 0
    /// means the full transcript. The global --json flag selects machine
    /// output carrying the same facts structurally.
    Log {
        /// Ticket issue number (e.g. 98 or #98).
        ticket: String,
        /// Transcript lines shown per attempt (0 means full).
        #[arg(long, default_value_t = LOG_DEFAULT_TAIL)]
        tail: usize,
        /// Show one fork by name or number instead of the attempt history.
        #[arg(long, value_name = "NAME|NUMBER")]
        fork: Option<String>,
        /// Render the latest attempt's agent conversation (assistant turns,
        /// thinking, tool calls, results) instead of the raw tool-output log.
        /// Bounded to the newest 20 items (`--tail N` overrides, `0` means
        /// full). Read-only: rendering reads session file bytes only and
        /// never attaches to the live session — opening the live session
        /// in another agent process stays forbidden.
        #[arg(long)]
        transcript: bool,
    },
    /// Fork a ticket attempt at a chosen log entry into a named experiment
    /// line (spec #65: fork creation + isolation in ticket #80, lineage +
    /// nesting + caps in ticket #81, lifecycle composition in ticket #82).
    /// The fork inherits the conversation prefix up to and including the
    /// entry and reads the shared facts document; the originating line is
    /// byte-identical before and after. Each fork is isolated in its own
    /// worktree, branch, and slot, addressable by name or number. Forks
    /// nest: `--fork NAME|NUMBER` roots the child at a parent fork's
    /// entry and records the full chain oldest-first. At most
    /// MAX_FORKS_PER_TICKET forks per ticket; past the cap the fork is
    /// refused with the cap stated. Per-line figures render from the
    /// shared facts document at forks.<ticket>.<name> (or forks.<name>)
    /// fields `cost` and `changed`. A forked line replays like a main
    /// line: `--interrupt NAME|NUMBER` marks it interrupted (resumable)
    /// and releases its worktree, `--resume NAME|NUMBER` continues the
    /// same line with its transcript preserved. Ownership (ticket #73):
    /// `--owned` roots an owned line (subagent-style: aborting the parent
    /// propagates, cleanup follows the owned line); without it the fork
    /// is ownerless (fully independent, the default). Ownership is
    /// recorded in lineage and rendered in every lineage surface, human
    /// and machine-readable, with identical facts.
    Fork {
        /// Ticket issue number (e.g. 80 or #80).
        ticket: String,
        /// Parent attempt number (default: the newest attempt).
        /// Cannot be combined with --fork. Creation only.
        #[arg(long)]
        attempt: Option<u64>,
        /// Parent fork name or 1-based number for a nested fork.
        /// Cannot be combined with --attempt. Creation only.
        #[arg(long, value_name = "NAME|NUMBER")]
        fork: Option<String>,
        /// Transcript entry (1-indexed line) the fork inherits through.
        /// Creation only (required to root a new line).
        #[arg(long)]
        at: Option<u64>,
        /// Fork name (unique per ticket; collisions list the taken names).
        /// Creation only (required to root a new line).
        #[arg(long)]
        name: Option<String>,
        /// Resume an interrupted fork line by name or 1-based number.
        /// Cannot be combined with creation flags or --interrupt.
        #[arg(long, value_name = "NAME|NUMBER")]
        resume: Option<String>,
        /// Mark a live fork line interrupted (resumable), releasing its
        /// worktree for resume to re-attach. Cannot be combined with
        /// creation flags or --resume.
        #[arg(long, value_name = "NAME|NUMBER")]
        interrupt: Option<String>,
        /// Own this line by its parent (subagent-style: aborting the
        /// parent propagates, cleanup follows the owned line). Absent
        /// the fork is ownerless (fully independent). Creation only.
        #[arg(long)]
        owned: bool,
    },
    /// Cross-attempt facts (spec #64): the revision-guarded document
    /// beside the dispatch ledger. Reads only in this slice (ticket
    /// #77): the whole document or one facts path, human-readable by
    /// default, machine-readable with the global --json flag carrying
    /// the same value-plus-revision facts. Read-only: observing changes
    /// nothing; an absent document reads as empty at revision zero with
    /// no migration. Guarded writes arrive in later tickets.
    Facts {
        #[command(subcommand)]
        action: FactsAction,
    },
    /// Seed the factory into the current project (idempotent, never clobbers).
    Init {
        /// Check-adapter stack to install (default: auto-detect from the project).
        #[arg(long)]
        stack: Option<String>,
        /// Install skills to $HOME/.agents/skills instead of the project.
        #[arg(long)]
        global_skills: bool,
        /// Guided setup: ask at most stack and skills location via
        /// numbered stdin choices (default: the detected stack). Engages
        /// automatically on ambiguous detection when stdin is an
        /// interactive terminal. Never prompts with --json or when stdin
        /// is piped/non-terminal, so scripts and CI can never hang.
        #[arg(long)]
        interactive: bool,
    },
    /// Refresh prompts/skills/checks in place (idempotent, never clobbers).
    Update {
        /// Release tag to refresh from (recorded; network fetch is out of
        /// scope for the static binary, which carries embedded templates).
        #[arg(long)]
        pin: Option<String>,
    },
    /// Record spec approval as a content hash (SPEC-APPROVED comment + label).
    Freeze {
        /// Issue number (e.g. 6 or #6).
        issue: String,
        /// Label marking the issue approved.
        #[arg(long, default_value = "spec-approved")]
        label: String,
    },
    /// Snapshot the spec locally and verify it against the freeze.
    Sync {
        /// Issue number (e.g. 6 or #6).
        issue: String,
    },
    /// Exit 0 iff the spec body still matches its SPEC-APPROVED hash.
    #[command(name = "verify-freeze")]
    VerifyFreeze {
        /// Spec issue number (e.g. 6 or #6).
        #[arg(value_name = "SPEC-ISSUE")]
        issue: String,
    },
    /// Run the check-adapter contract (format, then lint, then test) as a
    /// subprocess. The adapter stays a plain script; this runner only
    /// discovers it, forwards the slot, streams its output, and propagates
    /// its exit code — so green keeps meaning green.
    Check {
        /// Path to the check-adapter executable. Defaults to
        /// $FACTORY_CHECK_ADAPTER, else the nearest scripts/factory-check
        /// walking up from the current directory.
        #[arg(long)]
        adapter: Option<PathBuf>,

        /// Slot name for this run. Sets FACTORY_SLOT for the adapter so
        /// concurrent workers never share mutable resources. Defaults to
        /// the inherited FACTORY_SLOT, if any.
        #[arg(long)]
        slot: Option<String>,

        /// Extra arguments forwarded verbatim to the adapter (after `--`).
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Pre-flight check: probe every prerequisite, report each in plain
    /// English with its fix, exit nonzero when anything blocks.
    /// Read-only by default: diagnosing never changes anything. With
    /// --fix, repair safe local state (missing dirs, stale worktree
    /// metadata, missing project files re-seeded through init's own
    /// seeding path) — never issues, remotes, toolchains, or auth flows.
    /// The global --json flag selects machine output.
    Doctor {
        /// Repair everything safe to repair locally, then report.
        #[arg(long)]
        fix: bool,
    },
    /// Post a handoff record to the ticket issue via the gh CLI.
    Handoff {
        /// Ticket issue number (e.g. 11 or #11).
        issue: String,
        /// Handoff verdict.
        #[arg(long, value_name = "SIGNAL")]
        signal: String,
        /// File whose contents form the handoff report body.
        #[arg(long, value_name = "FILE")]
        body: Option<PathBuf>,
    },
    /// Read-only drift report: open issues vs the dev branch.
    Reconcile,
    /// Left-rail project switcher (ticket #140): list local repos under
    /// --root (default: cwd parent scan) containing factory project files
    /// (same presence rule as `status`). Selecting one scopes board +
    /// agents + detail in the client. Read-only.
    Projects {
        /// Root directory to scan for factory repos (default: cwd).
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
    },
    /// Usage telemetry (ticket #140): on by default in releases, opt-out
    /// via Settings Privacy (opt-out file) or FACTORY_TELEMETRY=0.
    /// `--opt-out` writes the opt-out file; `--opt-in` removes it.
    Telemetry {
        /// Opt out of usage telemetry.
        #[arg(long)]
        opt_out: bool,
        /// Opt back in to usage telemetry.
        #[arg(long)]
        opt_in: bool,
    },
    /// Open the work for a ticket: worktree + branch + brief, ready to implement in.
    Start {
        /// Ticket issue number (e.g. 11 or #11).
        ticket: String,
        /// Override the default worktree location (testing / advanced).
        #[arg(long, value_name = "DIR")]
        worktree: Option<PathBuf>,
    },
    /// Deterministic dispatch loop: single passes moving a ready ticket
    /// through implement, verify, and review. Never lands, never touches
    /// dev/main.
    Dispatch {
        #[command(subcommand)]
        action: DispatchAction,
    },
    /// Release train: accepted tickets accumulate onto an integration
    /// branch that only clean merges can join. Never touches dev/main,
    /// never deletes branches (finish/abandon only print cleanup).
    Release {
        #[command(subcommand)]
        action: ReleaseAction,
    },
    /// Land the open train: the human's one-command accept-and-land.
    /// Preflights everything (open train, clean tree, green head,
    /// reachable remote), then merges train→dev --no-ff, pushes dev,
    /// closes member tickets with the release note, removes the train
    /// worktree, and prints branch cleanup (never executed). With
    /// --dry-run, prints the full mutation plan and changes nothing.
    /// With --train, lands the named branch instead of the open train;
    /// an already-merged branch is verified (merged-elsewhere check) and
    /// not re-merged. Land never runs under automation: a dispatcher
    /// context refuses with a plain-English error before anything else.
    Land {
        /// Preview every mutation without changing anything.
        #[arg(long)]
        dry_run: bool,
        /// Land this train branch instead of the open train.
        #[arg(long, value_name = "BRANCH")]
        train: Option<String>,
    },
    /// Serve the Bea-first board over localhost (spec #27 board slice).
    /// Server-rendered HTML with polling fragments; localhost-only unless
    /// --allow-remote is passed explicitly. Read-only: GETs observe
    /// through the ledger, `gh`, and git seams and never mutate.
    Ui {
        /// Address to bind (host:port). Localhost by default.
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
        /// Allow binding a non-localhost address (explicit exposure).
        #[arg(long)]
        allow_remote: bool,
        /// Do not open the browser (it opens by default in an interactive terminal).
        #[arg(long)]
        no_open: bool,
    },
    /// Alias for `ui` (headless use): serves the same board app.
    Serve {
        /// Address to bind (host:port). Localhost by default.
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
        /// Allow binding a non-localhost address (explicit exposure).
        #[arg(long)]
        allow_remote: bool,
    },
    /// Watch the factory live in one terminal pane (ticket #91): attempt
    /// lanes (live + recent with outcome markers), one-screen health
    /// (version, train, STOP state), and a recent-transitions tail —
    /// refreshing in place over the same read-only seams `status` and
    /// `dispatch status` read. Polling is the transport; when streams are
    /// unavailable the pane says so calmly instead of erroring.
    /// Timestamps render under one rule (ticket #96): epoch seconds and
    /// pre-cutover UTC civil strings both read as `YYYY-MM-DD HH:MM:SS`
    /// UTC; `--json` keeps the raw ledger strings.
    /// Read-only: watching changes nothing, closing changes nothing.
    /// Piped output (`| cat`) degrades to one static snapshot and exits.
    Watch {
        /// Seconds between refreshes of the live pane.
        #[arg(long, default_value_t = WATCH_DEFAULT_INTERVAL_SECS)]
        interval: u64,
        /// Streams URL to prefer for live facts (e.g.
        /// `http://127.0.0.1:8080/streams/dispatch`). Any refusal or
        /// parse failure falls back to polling with a calm indicator.
        /// `FACTORY_WATCH_STREAM_URL` provides the same default.
        #[arg(long, value_name = "URL")]
        streams_url: Option<String>,
    },
    /// Bea's front door (spec #41 backbone, ticket #42): install check,
    /// GitHub auth as a guided tour, repo pick-or-create (private by
    /// default, identity-only seed for fresh repos), idea capture, and the
    /// draft-approve loop (idea in, approved plan out). A state machine
    /// that resumes: rerunning continues where the last run stopped and
    /// never duplicates created resources. The `/onboard` screen is
    /// primary; --plain carries the same facts for SSH and automation.
    /// Choices arrive via flags or FACTORY_ONBOARD_* env so SSH and
    /// automation never hit an interactive wall.
    Onboard {
        /// Print the plain transcript for every step (explicit).
        #[arg(long)]
        plain: bool,
        /// Pick an existing repo (e.g. `bea/existing`).
        #[arg(long)]
        repo: Option<String>,
        /// Create a fresh repo with this name (private by default).
        #[arg(long)]
        new: Option<String>,
        /// Fresh-repo visibility: `private` (default) or `public`.
        #[arg(long)]
        visibility: Option<String>,
        /// The idea in plain sentences, stored verbatim in the seed.
        #[arg(long)]
        idea: Option<String>,
        /// Approve the current draft version (freezes it with its hash).
        #[arg(long)]
        approve: bool,
        /// Ask for a change in plain words (mints the next version).
        #[arg(long)]
        change: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ReleaseAction {
    /// Cut an integration train from the dev branch (refused while one is open).
    Start {
        /// Train slug (e.g. `beta`). Defaults to `train`.
        #[arg(value_name = "SLUG")]
        slug: Option<String>,
    },
    /// Show the open train + member branches + head.
    Status,
    /// Merge an accepted ticket branch into the train (clean only).
    Merge {
        /// Ticket issue number (e.g. 11 or #11).
        ticket: String,
    },
    /// Revert a ticket's merge from the train (fails loudly when not merged).
    Drop {
        /// Ticket issue number (e.g. 11 or #11).
        ticket: String,
    },
    /// Verify the human merged the train into dev, mark merged, remove the
    /// train worktree, and print branch cleanup (never deletes).
    Finish,
    /// Close an unmerged train with no merge check, remove the worktree.
    Abandon,
}

#[derive(Subcommand, Debug)]
pub enum DispatchAction {
    /// Single scheduling pass over ready tickets.
    ///
    /// Resume replays the interrupted phase only where the underlying step
    /// is replay-safe; anything else waits for the next decision instead of
    /// repeating a side effect.
    Once {
        /// Survey only: no worktrees, subprocesses, or writes.
        #[arg(long)]
        dry_run: bool,
        /// Bound for the implement wait in seconds (flag wins over
        /// TIMEOUT_IMPL; bash parity default 1800). On expiry the worker
        /// process tree is killed and the attempt resumes next pass.
        #[arg(long, value_name = "SECS")]
        timeout_impl: Option<u64>,
        /// Bound for the review wait in seconds (flag wins over
        /// TIMEOUT_REVIEW; bash parity default 1200). Same expiry path.
        #[arg(long, value_name = "SECS")]
        timeout_review: Option<u64>,
        /// Client-generated exactly-once key for this pass: a repeat with
        /// the same key replays the stored outcome with a replay marker
        /// instead of double-admitting. Keys are retained for 24 hours;
        /// reuse of one key across different operations is rejected.
        #[arg(long)]
        idempotency_key: Option<String>,
        /// Live worker slots for this pass (1-8, default 1). The same
        /// setting lives on the dispatcher UI; a change applies from the
        /// next pass with no restart. FACTORY_MAX_CONCURRENT (then legacy
        /// MAX_CONCURRENT) provides the same value without the flag.
        #[arg(long)]
        concurrency: Option<usize>,
        /// Experiment (ticket #125): run the implement phase inside a
        /// persistent herdr-core terminal (`hc run --bg --name
        /// ticket<N>-impl`) instead of a one-shot subprocess. The
        /// terminal outlives the dispatcher and stays attachable;
        /// expiry leaves it running and the attempt resumes next pass.
        #[arg(long)]
        persistent_terminal: bool,
        /// Remote builder (ticket #128, needs --persistent-terminal):
        /// schedule the persistent terminal on this `hc` machine
        /// (`hc machine add` first). The ledger records the full
        /// `machine/terminal` address; liveness stays remote.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Loop single passes on the interval until the STOP file appears
    /// (Rust port of the bash `factory-dispatch daemon` loop).
    Daemon {
        /// Seconds to sleep between passes.
        #[arg(long, default_value_t = 300)]
        interval: u64,
        /// Live worker slots per pass (1-8, default 1): the same setting
        /// the dispatcher UI carries. The flag sets the initial level
        /// (persisted so the UI agrees); later passes re-resolve from the
        /// environment and the saved setting, so a UI change applies
        /// without restarting the daemon.
        #[arg(long)]
        concurrency: Option<usize>,
        /// Bound for the implement wait in seconds (flag wins over
        /// TIMEOUT_IMPL; bash parity default 1800).
        #[arg(long, value_name = "SECS")]
        timeout_impl: Option<u64>,
        /// Bound for the review wait in seconds (flag wins over
        /// TIMEOUT_REVIEW; bash parity default 1200).
        #[arg(long, value_name = "SECS")]
        timeout_review: Option<u64>,
    },
    /// Show attempts + worktrees + loop state. Human output renders an
    /// aligned-column table bounded to live attempts plus the most recent
    /// finished attempts; `--all` opts into the full history. Timestamps
    /// render under one rule (ticket #96): epoch seconds and pre-cutover
    /// UTC civil strings both read as `YYYY-MM-DD HH:MM:SS` UTC; `--json`
    /// keeps the raw ledger strings. Read-only:
    /// observing changes nothing. Exit 0 whenever the ledger read
    /// succeeded (even when empty); nonzero only on unreadable state.
    /// The global --json flag selects machine output carrying every
    /// attempt with every field, bounded or not.
    Status {
        /// Show the full attempt history instead of live plus recent.
        /// Machine output always carries every attempt either way.
        #[arg(long)]
        all: bool,
    },
    /// Live task graph: every live task of every live attempt as a node
    /// with its owner edge (owning task, or the attempt itself), status,
    /// and what it is waiting on. Read-only: observing changes nothing.
    /// Exit 0 whenever the ledger read succeeded (even when empty);
    /// nonzero only on unreadable state or a bad --ticket, with the cause
    /// named. The global --json flag selects machine output carrying the
    /// same facts structurally.
    Graph {
        /// Only this ticket's live tasks (e.g. 70 or #70).
        #[arg(long)]
        ticket: Option<String>,
    },
    /// Wait on a parent task's children with a stated policy (ticket #68,
    /// spec #59): `all-settled` resumes only after every child is terminal;
    /// `fail-fast` aborts still-running siblings on the first child failure
    /// before the parent decides. Waiting runs no code; the resume point is
    /// checkpointed atomically like any phase. A simulated kill mid-wait
    /// (`FACTORY_KILL_WAIT=1`) resumes into the same wait; children never
    /// run twice unless declared replay-safe. Outcomes and abort order are
    /// appended to the attempt transcript so `factory log` shows them.
    Wait {
        /// Ticket owning the parent task (e.g. 68 or #68).
        #[arg(long)]
        ticket: Option<String>,
        /// Parent task id (e.g. `plan`).
        #[arg(long)]
        parent: String,
        /// Waiting policy: `all-settled` or `fail-fast`.
        #[arg(long)]
        policy: String,
    },
    /// Halt the loop: later `once` runs exit 0 without work.
    Stop,
    /// Restart the loop after a stop.
    Resume,
    /// Abort an attempt's current work bottom-up (ticket #86 rework of
    /// #69, spec #59 follow-up). An ordinary abort stops foreground tasks
    /// only and leaves background tasks running; `--background` also stops
    /// background tasks and everything they own. Owned work aborts before
    /// its owner and each task undoes its own effects; a kill mid-abort
    /// resumes the same order from persisted progress.
    Abort {
        /// Ticket issue number (e.g. 11 or #11).
        ticket: String,
        /// Also stop background tasks and everything they own.
        #[arg(long)]
        background: bool,
    },
    /// Record a hook/approval decision for one attempt (first-write-wins)
    /// or show the stored one. The first decision for a (ticket, attempt,
    /// key) triple sticks: repeats observe the stored answer instead of
    /// re-asking, so a restart finds the same outcome with or without a
    /// crash in between. Scope is the attempt: a fresh attempt starts
    /// with an empty cache. Exit 0 on record and on reuse; nonzero only
    /// when the scope is missing or the key/decision is empty, with the
    /// cause named. The global --json flag selects machine output
    /// carrying the same facts structurally.
    Memo {
        /// Ticket issue number (e.g. 67 or #67).
        #[arg(long)]
        ticket: String,
        /// Attempt number the decision belongs to.
        #[arg(long)]
        attempt: u64,
        /// Decision key (e.g. approve-deploy, allow-flagged-tool).
        #[arg(long)]
        key: String,
        /// Decision value to store on first write (e.g. allow, deny).
        #[arg(long)]
        decision: String,
    },
    /// Hermetic proof of the release mechanics (temp bare origin, no gh,
    /// no network, no tokens, no spend). Every failure names the mechanics
    /// that broke and exits non-zero.
    SelfTest,
    /// One-shot cutover import (ticket #88): read the bash dispatcher's
    /// SQLite history (`attempts` + `releases` rows) and write the
    /// equivalent Rust JSON ledger, then archive the `.db` byte-identical.
    /// Pure Rust: parses the SQLite format directly, never links sqlite,
    /// so the binary stays dependency-free on every target incl.
    /// musl-static. One-shot: refuses when the state dir already holds a
    /// ledger, a train, or an archive, so re-running never duplicates.
    /// Never mutates the source `.db` (read-only; re-hashed after).
    Import {
        /// Path to the bash dispatcher's `dispatch.db`. Defaults to
        /// `<state>/dispatch.db` (the FACTORY_STATE_DIR, else
        /// `./factory/.state`, sibling of the ledger it writes).
        #[arg(long, value_name = "PATH")]
        db: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum FactsAction {
    /// Read the facts document: the whole document by default, or one
    /// slash-separated facts path (e.g. `costs/total`) on request.
    /// Read-only: observing changes nothing. Exit 0 whenever the
    /// document was read successfully — an absent document reads as
    /// empty at revision zero, and a missing path reads as a plain
    /// sentence (never zero-filled, never error-shaped). Nonzero only
    /// on unreadable state (unreadable/corrupt facts document) with the
    /// cause named. The global --json flag selects machine output
    /// carrying the same value-plus-revision facts.
    Show {
        /// Slash-separated facts path (e.g. costs/total). Omit for the
        /// whole document.
        #[arg(value_name = "PATH")]
        path: Option<String>,
        /// Read the value as of this revision (time travel). Omit for
        /// the latest revision (the default read, unchanged). Refused
        /// past the current revision with both revisions named.
        #[arg(long, value_name = "REV")]
        at: Option<u64>,
    },
    /// Bounded history for one facts path (ticket #71, spec #64): the
    /// last --limit recorded values oldest-first, human-readable by
    /// default, machine-readable with the global --json flag carrying
    /// the same revision-plus-value facts. Read-only: observing changes
    /// nothing. --limit is required (1 to 50 entries per read); an
    /// absent, zero, or over-cap limit is refused with the cap stated
    /// and nothing dumped. A never-written path reads as empty history
    /// (exit 0), never error-shaped.
    History {
        /// Slash-separated facts path (e.g. costs/total).
        #[arg(value_name = "PATH")]
        path: String,
        /// Entries returned, most recent first kept, oldest-first
        /// shown (1 to 50). Required: history is never unbounded.
        #[arg(long, value_name = "N")]
        limit: Option<u64>,
    },
    /// Create one facts path with the revision the reader observed.
    /// Refuses when the path already exists (nothing changed). One
    /// atomic path operation per invocation; the accepted write advances
    /// the revision by exactly one. The global --json flag selects
    /// machine output carrying the same value-plus-revision facts.
    Create {
        /// Slash-separated facts path (e.g. costs/total).
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision the reader observed (reread on conflict and retry).
        #[arg(long, value_name = "N")]
        revision: u64,
        /// JSON value to store (e.g. 42, "done", {"a": 1}).
        #[arg(long, value_name = "JSON")]
        value: String,
    },
    /// Set (upsert) one facts path with the revision the reader observed.
    /// Creates the path or any missing intermediate objects, overwrites
    /// when it exists. One atomic path operation per invocation; the
    /// accepted write advances the revision by exactly one. The global
    /// --json flag selects machine output carrying the same
    /// value-plus-revision facts.
    Set {
        /// Slash-separated facts path (e.g. costs/total).
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision the reader observed (reread on conflict and retry).
        #[arg(long, value_name = "N")]
        revision: u64,
        /// JSON value to store (e.g. 42, "done", {"a": 1}).
        #[arg(long, value_name = "JSON")]
        value: String,
    },
    /// Delete one facts path with the revision the reader observed.
    /// Refuses when the path has no value (nothing changed). One atomic
    /// path operation per invocation; the accepted write advances the
    /// revision by exactly one. The global --json flag selects machine
    /// output carrying the same path-plus-revision facts.
    Delete {
        /// Slash-separated facts path (e.g. costs/total).
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision the reader observed (reread on conflict and retry).
        #[arg(long, value_name = "N")]
        revision: u64,
    },
    /// Atomically add to the number at one facts path with the revision
    /// the reader observed. A missing path starts from zero; a present
    /// non-number is refused with nothing changed. One atomic path
    /// operation per invocation; the accepted write advances the
    /// revision by exactly one. Writes that would push the document
    /// past 65536 bytes (64 KiB) are refused with the cap stated.
    /// The global --json flag selects machine output carrying the same
    /// value-plus-revision facts.
    Increment {
        /// Slash-separated facts path (e.g. costs/total).
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision the reader observed (reread on conflict and retry).
        #[arg(long, value_name = "N")]
        revision: u64,
        /// Amount to add (JSON number, e.g. 5 or -2.5). Defaults to 1.
        #[arg(long, value_name = "DELTA", default_value = "1")]
        by: String,
    },
    /// Attach to one facts path: the current value plus revision first,
    /// then one delivery per accepted write touching the path since the
    /// cursor. Fresh attach (no --since) is a snapshot only, never a
    /// replay; re-attach with --since <last-seen-revision> after a drop
    /// replays exactly the missed deliveries with no duplicates. Past
    /// the delivery bound the backlog is refused with a re-attach
    /// instruction instead of buffering forever. Read-only: watching
    /// changes nothing. The global --json flag selects machine output
    /// carrying the same value-plus-revision facts.
    Watch {
        /// Slash-separated facts path (e.g. costs/total).
        #[arg(value_name = "PATH")]
        path: String,
        /// Cursor revision: replay deliveries past this revision only.
        /// Defaults to the current revision (attach only, no replay).
        #[arg(long, value_name = "N")]
        since: Option<u64>,
    },
}

#[derive(Serialize)]
pub(crate) struct VersionOutput<'a> {
    pub(crate) version: &'a str,
}

/// Exact stdout text for `factory version` (trailing newline included).
/// Single code path shared by the CLI printer and future HTTP handlers:
/// change the bytes here and both change together.
pub fn version_text(json: bool) -> String {
    let version = env!("CARGO_PKG_VERSION");
    if json {
        format!(
            "{}\n",
            serde_json::to_string(&VersionOutput { version }).expect("version JSON serialization")
        )
    } else {
        format!("{version}\n")
    }
}

/// Parse argv with one-line subcommand summaries in the top-level help
/// (the full text stays under `factory <cmd> --help`).
pub(crate) fn parse_cli() -> Cli {
    use clap::{CommandFactory, FromArgMatches};
    let cmd = Cli::command().mut_subcommands(|sc| {
        let full = sc.get_about().map(|a| a.to_string()).unwrap_or_default();
        let mut first = full
            .split(". ")
            .next()
            .unwrap_or("")
            .trim_end_matches('.')
            .trim()
            .to_string();
        if first.len() > 100 {
            // Still long: cut at the first parenthesis or colon past the lead words.
            if let Some(i) = first
                .char_indices()
                .skip(24)
                .find(|(_, c)| matches!(c, '(' | ':'))
                .map(|(i, _)| i)
            {
                first = first[..i].trim().trim_end_matches(',').to_string();
            }
        }
        if first.len() < full.trim_end_matches('.').len() {
            sc.about(first).long_about(full)
        } else {
            sc
        }
    });
    let mut matches = cmd.get_matches();
    Cli::from_arg_matches_mut(&mut matches).unwrap_or_else(|e| e.exit())
}

/// True when `dir` carries any factory project file (same presence rule
/// as `status`).
pub fn project_initialized(dir: &Path) -> bool {
    STATUS_PROJECT_FILES.iter().any(|f| dir.join(f).exists())
}

/// `factory` with no subcommand: a calm, read-only "start here" screen
/// naming the one next step for this directory. Never fails, never writes.
pub fn cmd_home(json: bool) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let initialized = project_initialized(&cwd);
    let has_ledger = ledger_path(&dispatch_state_dir()).is_file();
    let (next, why) = if !initialized {
        (
            "factory init",
            "this directory has no factory project files yet",
        )
    } else if !has_ledger {
        (
            "factory doctor --fix",
            "the project is seeded but its state directory is missing",
        )
    } else {
        (
            "factory ui",
            "open the board in your browser; `factory status` gives the same picture in the terminal",
        )
    };
    let core = [
        ("init", "seed the factory into this project"),
        ("doctor", "check every prerequisite and say how to fix it"),
        ("ui", "the board in your browser (localhost only)"),
        ("status", "one-screen health of the factory"),
        (
            "dispatch once",
            "run one ticket through implement, verify, review",
        ),
        (
            "release / land",
            "build a train of accepted tickets, then land it (human only)",
        ),
    ];
    if json {
        println!(
            "{}",
            serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "initialized": initialized,
                "next": next,
                "why": why,
                "core_commands": core.iter().map(|(c, d)| serde_json::json!({"command": c, "about": d})).collect::<Vec<_>>(),
            })
        );
        return 0;
    }
    println!(
        "factory {} \u{2014} issues in, reviewed code out",
        env!("CARGO_PKG_VERSION")
    );
    println!();
    println!("Next step: {next}");
    println!("  ({why})");
    println!();
    println!("Core commands:");
    for (c, d) in core {
        println!("  factory {c:<15} {d}");
    }
    println!();
    println!(
        "Everything else: factory --help    Details for one command: factory <command> --help"
    );
    0
}

/// CLI entry: parse args and dispatch to the command functions below.
/// The binary (`main.rs`) is a thin `exit(run())` wrapper so future Axum
/// handlers can call the same functions in-process.
pub fn run() -> i32 {
    let cli = parse_cli();
    let Some(command) = cli.command else {
        return cmd_home(cli.json);
    };

    match command {
        Commands::Version => {
            print!("{}", version_text(cli.json));
            0
        }
        Commands::Status => cmd_status(cli.json),
        Commands::Log {
            ticket,
            tail,
            fork,
            transcript,
        } => cmd_log(&ticket, tail, fork.as_deref(), transcript, cli.json),
        Commands::Facts { action } => match action {
            FactsAction::Show { path, at } => cmd_facts_show(cli.json, path.as_deref(), at),
            FactsAction::History { path, limit } => cmd_facts_history(cli.json, &path, limit),
            FactsAction::Create {
                path,
                revision,
                value,
            } => cmd_facts_create(cli.json, &path, revision, &value),
            FactsAction::Set {
                path,
                revision,
                value,
            } => cmd_facts_set(cli.json, &path, revision, &value),
            FactsAction::Delete { path, revision } => cmd_facts_delete(cli.json, &path, revision),
            FactsAction::Increment { path, revision, by } => {
                cmd_facts_increment(cli.json, &path, revision, &by)
            }
            FactsAction::Watch { path, since } => cmd_facts_watch(cli.json, &path, since),
        },
        Commands::Fork {
            ticket,
            attempt,
            fork,
            at,
            name,
            resume,
            interrupt,
            owned,
        } => cmd_fork(
            &ticket,
            attempt,
            fork.as_deref(),
            at,
            name.as_deref(),
            resume.as_deref(),
            interrupt.as_deref(),
            owned,
            cli.json,
        ),
        Commands::Init {
            stack,
            global_skills,
            interactive,
        } => {
            let out = run_init(
                cli.json,
                stack.as_deref(),
                global_skills,
                None,
                "init",
                interactive,
            );
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string(&out).expect("init JSON serialization")
                );
            }
            0
        }
        Commands::Update { pin } => {
            // update refreshes from the same embedded templates; the stack
            // is detected from the installed adapter (never assumed), and
            // seeding never overwrites, so it is a no-op when in place.
            let dest = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let stack = detect_stack(&dest);
            let out = run_init(
                cli.json,
                Some(&stack),
                false,
                pin.as_deref(),
                "update",
                false,
            );
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string(&out).expect("update JSON serialization")
                );
            }
            0
        }
        Commands::Freeze { issue, label } => cmd_freeze(cli.json, &issue, &label),
        Commands::Sync { issue } => cmd_sync(cli.json, &issue),
        Commands::VerifyFreeze { issue } => cmd_verify_freeze(cli.json, &issue),
        Commands::Check {
            adapter,
            slot,
            args,
        } => run_check(cli.json, adapter, slot, args),
        Commands::Doctor { fix } => cmd_doctor(cli.json, fix),
        Commands::Handoff {
            issue,
            signal,
            body,
        } => cmd_handoff(&issue, &signal, body.as_ref(), cli.json),
        Commands::Reconcile => cmd_reconcile(cli.json),
        Commands::Projects { root } => cmd_projects(cli.json, root.as_deref()),
        Commands::Telemetry { opt_out, opt_in } => cmd_telemetry(cli.json, opt_out, opt_in),
        Commands::Start { ticket, worktree } => cmd_start(&ticket, worktree.as_ref(), cli.json),
        Commands::Dispatch { action } => match action {
            DispatchAction::Once {
                dry_run,
                idempotency_key,
                concurrency,
                timeout_impl,
                timeout_review,
                persistent_terminal,
                on,
            } => cmd_dispatch_once(
                cli.json,
                dry_run,
                idempotency_key.as_deref(),
                concurrency,
                timeout_impl,
                timeout_review,
                persistent_terminal,
                on,
            ),
            DispatchAction::Daemon {
                interval,
                concurrency,
                timeout_impl,
                timeout_review,
            } => cmd_dispatch_daemon(
                cli.json,
                interval,
                concurrency,
                timeout_impl,
                timeout_review,
            ),
            DispatchAction::Status { all } => cmd_dispatch_status(cli.json, all),
            DispatchAction::Graph { ticket } => cmd_dispatch_graph(cli.json, ticket.as_deref()),
            DispatchAction::Wait {
                ticket,
                parent,
                policy,
            } => cmd_dispatch_wait(cli.json, ticket.as_deref(), &parent, &policy),
            DispatchAction::Stop => cmd_dispatch_stop(cli.json),
            DispatchAction::Resume => cmd_dispatch_resume(cli.json),
            DispatchAction::Abort { ticket, background } => {
                cmd_dispatch_abort(&ticket, background, cli.json)
            }
            DispatchAction::Memo {
                ticket,
                attempt,
                key,
                decision,
            } => cmd_dispatch_memo(cli.json, &ticket, attempt, &key, &decision),
            DispatchAction::SelfTest => cmd_dispatch_selftest(cli.json),
            DispatchAction::Import { db } => cmd_dispatch_import(cli.json, db.as_deref()),
        },
        Commands::Release { action } => match action {
            ReleaseAction::Start { slug } => cmd_release_start(cli.json, slug.as_deref()),
            ReleaseAction::Status => cmd_release_status(cli.json),
            ReleaseAction::Merge { ticket } => cmd_release_merge(cli.json, &ticket),
            ReleaseAction::Drop { ticket } => cmd_release_drop(cli.json, &ticket),
            ReleaseAction::Finish => cmd_release_finish(cli.json),
            ReleaseAction::Abandon => cmd_release_abandon(cli.json),
        },
        Commands::Land { dry_run, train } => cmd_land(cli.json, dry_run, train),
        Commands::Ui {
            addr,
            allow_remote,
            no_open,
        } => cmd_ui(&addr, allow_remote, cli.json, !no_open),
        Commands::Watch {
            interval,
            streams_url,
        } => cmd_watch(cli.json, interval, streams_url.as_deref()),
        Commands::Serve { addr, allow_remote } => cmd_ui(&addr, allow_remote, cli.json, false),
        Commands::Onboard {
            plain,
            repo,
            new,
            visibility,
            idea,
            approve,
            change,
        } => cmd_onboard(
            cli.json,
            OnboardOpts {
                plain,
                repo,
                new,
                visibility,
                idea,
                approve,
                change,
            },
        ),
    }
}
