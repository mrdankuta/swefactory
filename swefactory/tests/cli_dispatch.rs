//! Dispatch-loop CLI boundary tests (ticket #13).
//!
//! Seam: argv in -> exit code + stdout/stderr out + state-dir files and
//! subprocess argv logs out. `gh` is a fake script (no network), `git` is a
//! logging shim over the real binary, and both the implementer (`pi`) and
//! the check adapter are fakes. Mirrors the `cli_issue_ops.rs` patterns.

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "swefactory-dispatch-{}-{}-{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_exe(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "t@t"]);
    run(&["config", "user.name", "t"]);
    fs::write(dir.join("f.txt"), "x").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "seed"]);
}

/// Fake `gh`: serves `issue list` from $GH_LIST_JSON and `issue view <n>`
/// from $GH_VIEWS_DIR/<n>.json; logs every argv to $GH_LOG. Comment/edit
/// calls succeed without side effects.
fn write_fake_gh(dir: &Path) -> PathBuf {
    write_exe(
        dir,
        "gh",
        r#"#!/bin/sh
for a in "$@"; do printf '%s\n' "$a"; done >> "$GH_LOG"
printf -- '---\n' >> "$GH_LOG"
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then printf '%s' "$GH_LIST_JSON"; exit 0; fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then cat "$GH_VIEWS_DIR/$3.json"; exit 0; fi
exit 0
"#,
    )
}

/// Logging shim over real git: records argv to $GIT_LOG, then delegates.
fn write_git_shim(dir: &Path) -> PathBuf {
    write_exe(
        dir,
        "git-shim",
        r#"#!/bin/sh
for a in "$@"; do printf '%s ' "$a"; done >> "$GIT_LOG"
printf '\n' >> "$GIT_LOG"
exec /usr/bin/git "$@"
"#,
    )
}

/// Fake implementer/reviewer: logs cwd + slot + tmpdir, drops a file change
/// so the dispatcher has something to commit, and prints the verdict line
/// (only the review log is parsed for it, so printing it always is safe).
fn write_fake_pi(dir: &Path) -> PathBuf {
    write_exe(
        dir,
        "pi",
        r#"#!/bin/sh
echo "pi cwd=$(pwd) slot:${FACTORY_SLOT:-unset} tmpdir:${TMPDIR:-unset}" >> "$PI_LOG"
echo "change from pi" >> change.txt
echo "notes"
echo "VERDICT: ${PI_VERDICT:-accept}"
echo "<verdict>{\"decision\":\"${PI_VERDICT:-accept}\"}</verdict>"
"#,
    )
}

/// Fake `hc` (tickets #125/#128): `run --bg --json --name N [--on M]
/// --cwd D -- prog args` executes the worker synchronously under D (PATH
/// prefixed so the fake `pi` resolves), records output/exit per terminal
/// under $HC_STATE, and reports JSON the spike parses. `wait` returns at
/// once; `get` reports finished (with the recorded exit code) or live when
/// HC_STATE_MODE=live; `read` replays the recorded output. HC_RUN_FAIL=1
/// refuses the run. `machine ls` lists two machines unless
/// HC_MACHINE_LS_EMPTY=1. Addresses carry the machine (`box/t11-impl-a1`);
/// state files use the address with `/` → `_`.
fn write_fake_hc(dir: &Path) -> PathBuf {
    write_exe(
        dir,
        "hc",
        r#"#!/bin/sh
for a in "$@"; do printf '%s ' "$a"; done >> "$HC_LOG"
printf '\n' >> "$HC_LOG"
if [ "$1" = "run" ]; then
  NAME=""; DIR=""; ON=""; shift
  while [ $# -gt 0 ]; do
    case "$1" in
      --name) NAME="$2"; shift 2;;
      --cwd) DIR="$2"; shift 2;;
      --on) ON="$2"; shift 2;;
      --) shift; break;;
      *) shift;;
    esac
  done
  if [ "$HC_RUN_FAIL" = "1" ]; then echo "refused" >&2; exit 1; fi
  ADDR="$NAME"; if [ -n "$ON" ]; then ADDR="$ON/$NAME"; fi
  STEM=$(printf '%s' "$ADDR" | tr '/' '_')
  mkdir -p "$HC_STATE"
  ( cd "$DIR" && PATH="$(dirname "$0"):$PATH" "$@" > "$HC_STATE/$STEM.out" 2>&1; echo "$?" > "$HC_STATE/$STEM.code" )
  printf '{"terminal":"%s"}\n' "$ADDR"
  exit 0
fi
if [ "$1" = "machine" ] && [ "$2" = "ls" ]; then
  if [ "$HC_MACHINE_LS_EMPTY" = "1" ]; then exit 0; fi
  echo "box connected"
  echo "big-train connected"
  exit 0
fi
if [ "$1" = "wait" ]; then exit 0; fi
if [ "$1" = "get" ]; then
  for a in "$@"; do ADDR="$a"; done
  STEM=$(printf '%s' "$ADDR" | tr '/' '_')
  SENT="true"; if [ "$HC_FIRST_SENT" = "0" ]; then SENT="false"; fi
  if [ "$HC_STATE_MODE" = "live" ]; then printf '{"terminal":{"name":"%s","state":"live","first_message":{"sent":%s}}}\n' "$ADDR" "$SENT"; exit 0; fi
  CODE="0"; if [ -f "$HC_STATE/$STEM.code" ]; then CODE=$(cat "$HC_STATE/$STEM.code"); fi
  printf '{"terminal":{"name":"%s","state":"finished","exit_code":%s,"first_message":{"sent":%s}}}\n' "$ADDR" "$CODE" "$SENT"
  exit 0
fi
if [ "$1" = "read" ]; then
  for a in "$@"; do ADDR="$a"; done
  STEM=$(printf '%s' "$ADDR" | tr '/' '_')
  cat "$HC_STATE/$STEM.out" 2>/dev/null
  exit 0
fi
exit 0
"#,
    )
}

/// Fake check adapter: records the observed slot, then passes/fails on cue.
fn write_fake_adapter(dir: &Path) -> PathBuf {
    write_exe(
        dir,
        "adapter.sh",
        r#"#!/bin/sh
echo "adapter slot:${FACTORY_SLOT:-unset}" >> "$ADAPTER_LOG"
echo "FACTORY-CHECK PASSED"
exit "${ADAPTER_FAIL:-0}"
"#,
    )
}

fn ticket_view(number: u64, title: &str, body: &str, labels: &[&str], state: &str) -> String {
    let labels_json = labels
        .iter()
        .map(|l| format!(r#"{{"name":"{l}"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let body_esc = body
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!(
        r#"{{"number":{number},"title":"{title}","body":"{body_esc}","labels":[{labels_json}],"state":"{state}","comments":[]}}"#
    )
}

struct Harness {
    repo: PathBuf,
    state: PathBuf,
    views: PathBuf,
    hc_state: PathBuf,
    gh_log: PathBuf,
    git_log: PathBuf,
    pi_log: PathBuf,
    adapter_log: PathBuf,
    hc_log: PathBuf,
    gh: PathBuf,
    git_shim: PathBuf,
    pi: PathBuf,
    adapter: PathBuf,
    hc: PathBuf,
}

fn setup(name: &str) -> Harness {
    let root = tmpdir(name);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git_repo(&repo);
    let views = root.join("views");
    fs::create_dir_all(&views).unwrap();
    let h = Harness {
        state: root.join("state"),
        hc_state: root.join("hc-state"),
        gh_log: root.join("gh.log"),
        git_log: root.join("git.log"),
        pi_log: root.join("pi.log"),
        adapter_log: root.join("adapter.log"),
        hc_log: root.join("hc.log"),
        gh: write_fake_gh(&root),
        git_shim: write_git_shim(&root),
        pi: write_fake_pi(&root),
        adapter: write_fake_adapter(&root),
        hc: write_fake_hc(&root),
        repo,
        views,
    };
    fs::create_dir_all(&h.hc_state).unwrap();
    fs::write(&h.gh_log, "").unwrap();
    fs::write(&h.git_log, "").unwrap();
    fs::write(&h.pi_log, "").unwrap();
    fs::write(&h.adapter_log, "").unwrap();
    fs::write(&h.hc_log, "").unwrap();
    h
}

fn write_view(h: &Harness, number: u64, title: &str, body: &str, labels: &[&str], state: &str) {
    fs::write(
        h.views.join(format!("{number}.json")),
        ticket_view(number, title, body, labels, state),
    )
    .unwrap();
}

/// Base env for a `dispatch` run: all subprocess seams faked, state isolated.
fn dispatch_cmd(h: &Harness, args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.args(args).current_dir(&h.repo);
    cmd.env("FACTORY_GH_BIN", &h.gh)
        .env("FACTORY_GIT_BIN", &h.git_shim)
        .env("FACTORY_PI_BIN", &h.pi)
        .env("FACTORY_HC_BIN", &h.hc)
        .env("FACTORY_CHECK_ADAPTER", &h.adapter)
        .env("FACTORY_STATE_DIR", &h.state)
        .env("GH_LOG", &h.gh_log)
        .env("GIT_LOG", &h.git_log)
        .env("PI_LOG", &h.pi_log)
        .env("ADAPTER_LOG", &h.adapter_log)
        .env("HC_LOG", &h.hc_log)
        .env("HC_STATE", &h.hc_state)
        .env("GH_VIEWS_DIR", &h.views)
        .env("GH_LIST_JSON", "[]")
        .env_remove("FACTORY_SLOT")
        // Hermetic worker pool (ticket #92): ambient slot env from the
        // operator's shell must not flip tests into wave mode. Tests that
        // need parallelism set the level explicitly after this. MAX_ATTEMPTS
        // gets the same treatment: the attempt budget defaults to 2 and
        // tests that need another budget set it explicitly.
        .env_remove("MAX_CONCURRENT")
        .env_remove("FACTORY_MAX_CONCURRENT")
        .env_remove("MAX_ATTEMPTS")
        .env_remove("TIMEOUT_IMPL")
        .env_remove("TIMEOUT_REVIEW");
    cmd
}

fn gh_log(h: &Harness) -> String {
    fs::read_to_string(&h.gh_log).unwrap()
}

fn git_log(h: &Harness) -> String {
    fs::read_to_string(&h.git_log).unwrap()
}

/// The safety invariant: no git argv may push, merge into, checkout-and-use,
/// or force-update dev/main; no GitHub write may close an issue.
fn assert_never_touches_dev_or_lands(git: &str, gh: &str) {
    for line in git.lines() {
        let l = line.trim();
        assert!(
            !l.starts_with("push"),
            "dispatcher must never push:\n{line}"
        );
        assert!(
            !(l.starts_with("merge") && (l.contains("dev") || l.contains("main"))),
            "dispatcher must never merge into dev/main:\n{line}"
        );
        assert!(
            !(l.starts_with("checkout") && (l.contains(" dev") || l.contains(" main"))),
            "dispatcher must never checkout dev/main for work:\n{line}"
        );
        assert!(
            !(l.contains("branch")
                && l.contains("-f")
                && (l.contains("dev") || l.contains("main"))),
            "dispatcher must never force-update dev/main:\n{line}"
        );
    }
    assert!(
        !gh.lines().any(|l| l.trim() == "close"),
        "dispatcher must never close issues:\n{gh}"
    );
}

#[test]
fn dispatch_once_moves_ready_ticket_through_review_without_landing() {
    let h = setup("once-happy");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert().success();

    // Ledger: one attempt, carried to review_done with a head commit.
    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(attempts.len(), 1, "ledger:\n{ledger}");
    let a = &attempts[0];
    assert_eq!(a.get("ticket").and_then(|v| v.as_u64()), Some(11));
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{ledger}"
    );
    let head = a.get("head_commit").and_then(|v| v.as_str()).unwrap_or("");
    assert!(!head.is_empty(), "head commit must be recorded");
    assert_ne!(
        head,
        a.get("base_commit").and_then(|v| v.as_str()).unwrap_or(""),
        "head must advance past base"
    );

    // Labels moved ready -> review -> integrated (T35 auto-cut: with no
    // open train the accept path cuts a default-slug train and merges
    // there instead of waiting on accepted-only); evidence posted as comments.
    let gh = gh_log(&h);
    assert!(gh.contains("comment"), "must post progress comments:\n{gh}");
    assert!(
        gh.contains("integrated"),
        "auto-cut must apply integrated label:\n{gh}"
    );

    // Auto-cut train: freshly cut default slug, attempt recorded on it,
    // merge commit present on the train.
    let train_text =
        fs::read_to_string(h.state.join("train.json")).expect("auto-cut must leave an open train");
    let train_v: serde_json::Value = serde_json::from_str(&train_text).unwrap();
    let train = train_v
        .get("branch")
        .and_then(|b| b.as_str())
        .unwrap()
        .to_string();
    assert!(train.starts_with("integration/"), "train: {train}");
    assert!(
        train.ends_with("-train"),
        "auto-cut uses the default slug: {train}"
    );
    assert_eq!(
        a.get("train_branch").and_then(|v| v.as_str()),
        Some(train.as_str()),
        "attempt must record its auto-cut train:\n{ledger}"
    );
    let train_log = std::process::Command::new("git")
        .args(["log", "--oneline", &train])
        .current_dir(&h.repo)
        .output()
        .unwrap();
    let train_log = String::from_utf8(train_log.stdout).unwrap();
    assert!(
        train_log.contains("Merge ticket #11"),
        "auto-cut train must carry the merge:\n{train_log}"
    );

    // Worktree cleaned up: dir gone and unlisted.
    let wt_dir = h.state.join("worktrees");
    let leftover: Vec<_> = fs::read_dir(&wt_dir)
        .map(|rd| rd.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(
        leftover.is_empty(),
        "worktrees must be cleaned up: {leftover:?}"
    );

    // Structured log left behind for the attempt.
    let logs: Vec<_> = fs::read_dir(h.state.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(!logs.is_empty(), "per-attempt logs must exist");
    let mut saw_json = false;
    for entry in &logs {
        let text = fs::read_to_string(entry.path()).unwrap();
        assert!(text.contains("T11"), "log must name the attempt:\n{text}");
        for line in text.lines() {
            if line.trim_start().starts_with('{')
                && serde_json::from_str::<serde_json::Value>(line).is_ok()
            {
                saw_json = true;
            }
        }
    }
    assert!(saw_json, "logs must include JSON-lines entries");

    assert_never_touches_dev_or_lands(&git_log(&h), &gh);
}

#[test]
fn dispatch_once_skips_tickets_with_open_dependencies() {
    let h = setup("once-deps");
    write_view(
        &h,
        11,
        "Blocked widget",
        "Depends on: #12\nBuild after the other one.",
        &["ticket", "ready"],
        "OPEN",
    );
    write_view(&h, 12, "Other", "First.", &["ticket", "ready"], "OPEN");
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert()
        .success()
        .stdout(predicates::str::contains("waiting on open deps"));

    let gh = gh_log(&h);
    assert!(
        !gh.lines().any(|l| l.trim() == "comment"),
        "skipped ticket must get no comments:\n{gh}"
    );
    assert!(
        !h.state.join("dispatch.json").is_file(),
        "skipped ticket must leave no attempt"
    );
}

// Ticket #76: the freeze gate must engage for every spec-link phrasing
// the ticket template can emit — `Part of #N` (sub-issue link) as well as
// `Spec: #N` / `Spec issue: #N`. Each linked spec view carries no
// SPEC-APPROVED comment, so an engaged gate must refuse the ticket and
// name the linked spec; a missed link would sail through to review.
#[test]
fn dispatch_freeze_gate_resolves_all_spec_link_phrasings() {
    for (body, spec) in [
        ("Part of #20\nBuild the widget.", 20),
        ("Spec: #21\nBuild the widget.", 21),
        ("Spec issue: #22\nBuild the widget.", 22),
    ] {
        let h = setup(&format!("spec-link-{spec}"));
        write_view(&h, 11, "Demo widget", body, &["ticket", "ready"], "OPEN");
        write_view(
            &h,
            spec,
            "Linked spec",
            "Some spec text.",
            &["spec"],
            "OPEN",
        );
        let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
        cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
        cmd.assert()
            .success()
            .stdout(predicates::str::contains("freeze mismatch"));

        let ledger: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(h.state.join("dispatch.json")).unwrap())
                .unwrap();
        let attempts = ledger.get("attempts").and_then(|a| a.as_array()).unwrap();
        assert_eq!(
            attempts.len(),
            1,
            "gate refusal is a logged attempt:\n{ledger}"
        );
        assert_eq!(
            attempts[0].get("status").and_then(|v| v.as_str()),
            Some("impl_failed"),
            "body {body:?} must engage the freeze gate:\n{ledger}"
        );
        let gh = gh_log(&h);
        assert!(
            gh.contains(&format!("linked spec #{spec}")),
            "refusal must name the linked spec #{spec} for body {body:?}:\n{gh}"
        );
        assert_never_touches_dev_or_lands(&git_log(&h), &gh);
    }
}

// Ticket #76: a ticket body naming no spec keeps the current behaviour —
// the gate is skipped openly (never a false match) and the ticket flows
// through to review.
#[test]
fn dispatch_without_spec_link_skips_freeze_gate_openly() {
    let h = setup("spec-link-none");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget. No parent link here.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert().success();

    let ledger: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(h.state.join("dispatch.json")).unwrap()).unwrap();
    let a = &ledger.get("attempts").and_then(|v| v.as_array()).unwrap()[0];
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "spec-less ticket must flow through to review:\n{ledger}"
    );
    let gh = gh_log(&h);
    assert!(
        !gh.contains("linked spec"),
        "spec-less ticket must not trip the freeze gate:\n{gh}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h), &gh);
}

#[test]
fn dispatch_once_marks_budget_exhausted_ticket_blocked() {
    let h = setup("once-budget");
    write_view(
        &h,
        11,
        "Flaky widget",
        "Keeps failing.",
        &["ticket", "ready"],
        "OPEN",
    );
    fs::create_dir_all(&h.state).unwrap();
    fs::write(
        h.state.join("dispatch.json"),
        r#"{"attempts":[
{"id":1,"ticket":11,"attempt_no":1,"base_commit":"b","head_commit":"","branch":"factory/T11-x","worktree":"","status":"impl_failed","exit_code":1,"log_path":"","started_at":"s","finished_at":"f"},
{"id":2,"ticket":11,"attempt_no":2,"base_commit":"b","head_commit":"","branch":"factory/T11-x","worktree":"","status":"review_failed","exit_code":1,"log_path":"","started_at":"s","finished_at":"f"}]}"#,
    )
    .unwrap();
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert()
        .success()
        .stdout(predicates::str::contains("exhausted"));

    let gh = gh_log(&h);
    assert!(gh.contains("comment"), "must explain exhaustion:\n{gh}");
    assert!(gh.contains("blocked"), "must apply blocked label:\n{gh}");
    let ledger: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(h.state.join("dispatch.json")).unwrap()).unwrap();
    assert_eq!(
        ledger
            .get("attempts")
            .and_then(|a| a.as_array())
            .map(|a| a.len()),
        Some(2),
        "exhausted ticket must gain no new attempt"
    );
}

#[test]
fn dispatch_status_shows_attempts_and_worktrees() {
    let h = setup("status");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build it.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut once = dispatch_cmd(&h, &["dispatch", "once"]);
    once.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    once.assert().success();

    dispatch_cmd(&h, &["dispatch", "status"])
        .assert()
        .success()
        .stdout(predicates::str::contains("11"))
        .stdout(predicates::str::contains("review_done"));

    // Machine-parseable shape carries attempts + worktrees + stop flag.
    let out = dispatch_cmd(&h, &["--json", "dispatch", "status"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert!(
        parsed
            .get("attempts")
            .and_then(|a| a.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false),
        "status JSON must list attempts: {parsed}"
    );
    assert!(
        parsed.get("worktrees").is_some(),
        "missing worktrees: {parsed}"
    );
    assert_eq!(
        parsed.get("stopped").and_then(|v| v.as_bool()),
        Some(false),
        "fresh loop is running: {parsed}"
    );
}

#[test]
fn dispatch_stop_halts_and_resume_restarts() {
    let h = setup("stop-resume");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build it.",
        &["ticket", "ready"],
        "OPEN",
    );
    dispatch_cmd(&h, &["dispatch", "stop"])
        .assert()
        .success()
        .stdout(predicates::str::contains("stopped"));
    assert!(h.state.join("STOP").is_file(), "stop must create STOP");

    fs::write(&h.gh_log, "").unwrap();
    let mut stalled = dispatch_cmd(&h, &["dispatch", "once"]);
    stalled.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    stalled
        .assert()
        .success()
        .stdout(predicates::str::contains("STOP"));
    assert!(
        !gh_log(&h).contains("view"),
        "halted loop must not even read tickets:\n{}",
        gh_log(&h)
    );
    assert!(
        !h.state.join("dispatch.json").is_file(),
        "halted loop records nothing"
    );

    dispatch_cmd(&h, &["dispatch", "resume"])
        .assert()
        .success()
        .stdout(predicates::str::contains("resumed"));
    assert!(!h.state.join("STOP").is_file(), "resume removes STOP");

    let mut go = dispatch_cmd(&h, &["dispatch", "once"]);
    go.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    go.assert().success();
    assert!(
        h.state.join("dispatch.json").is_file(),
        "resumed loop processes tickets"
    );
}

#[test]
fn concurrent_workers_are_isolated() {
    let h = setup("isolation");
    write_view(
        &h,
        11,
        "First widget",
        "Build one.",
        &["ticket", "ready"],
        "OPEN",
    );
    write_view(
        &h,
        12,
        "Second widget",
        "Build two.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.env("MAX_CONCURRENT", "2")
        .env("GH_LIST_JSON", r#"[{"number":11},{"number":12}]"#);
    cmd.assert().success();

    let ledger: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(h.state.join("dispatch.json")).unwrap()).unwrap();
    let attempts = ledger.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(attempts.len(), 2, "both tickets attempted:\n{ledger}");

    // Distinct slots observed by the implementer and the check adapter.
    let pi = fs::read_to_string(&h.pi_log).unwrap();
    let slots: Vec<String> = pi
        .lines()
        .filter_map(|l| {
            l.split("slot:")
                .nth(1)
                .and_then(|s| s.split_whitespace().next().map(|s| s.to_string()))
        })
        .collect();
    assert_eq!(slots.len(), 4, "implement + review per ticket:\n{pi}");
    let mut uniq = slots.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), 2, "each worker owns its slot:\n{pi}");

    let adapter = fs::read_to_string(&h.adapter_log).unwrap();
    assert!(adapter.contains("T11") && adapter.contains("T12"));
    let tmpdirs: Vec<String> = pi
        .lines()
        .filter_map(|l| {
            l.split("tmpdir:")
                .nth(1)
                .and_then(|s| s.split_whitespace().next().map(|s| s.to_string()))
        })
        .collect();
    assert_eq!(tmpdirs.len(), 4);
    let mut uniq_tmp = tmpdirs.clone();
    uniq_tmp.sort();
    uniq_tmp.dedup();
    assert_eq!(
        uniq_tmp.len(),
        2,
        "no shared temp dirs between workers:\n{pi}"
    );

    // Distinct per-attempt logs; no shared worktrees left behind.
    let logs: Vec<_> = fs::read_dir(h.state.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(logs.len() >= 4, "per-attempt logs: {logs:?}");
    let leftover: Vec<_> = fs::read_dir(h.state.join("worktrees"))
        .map(|rd| rd.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(leftover.is_empty(), "worktrees cleaned: {leftover:?}");

    assert_never_touches_dev_or_lands(&git_log(&h), &gh_log(&h));
}

#[test]
fn dispatch_once_dry_run_touches_nothing() {
    let h = setup("dry-run");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build it.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once", "--dry-run"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert()
        .success()
        .stdout(predicates::str::contains("dry-run"));

    let gh = gh_log(&h);
    assert!(gh.contains("list"), "dry-run still surveys tickets");
    for banned in ["comment", "edit"] {
        assert!(
            !gh.lines().any(|l| l.trim() == banned),
            "dry-run must not write to GitHub (gh issue {banned}):\n{gh}"
        );
    }
    assert!(
        git_log(&h).lines().all(|l| !l.contains("worktree add")),
        "dry-run creates no worktrees"
    );
    assert!(
        !h.state.join("dispatch.json").is_file(),
        "dry-run records no attempts"
    );
}

#[test]
fn dispatch_once_works_oldest_ticket_first() {
    let h = setup("oldest-first");
    for number in [71u64, 86u64] {
        write_view(
            &h,
            number,
            "Demo widget",
            "Build it.",
            &["ticket", "ready"],
            "OPEN",
        );
    }
    // Tracker order is newest-first; the pass must still work oldest-first.
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once", "--dry-run"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":86},{"number":71}]"#);
    let assert = cmd.assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    let pos71 = stdout
        .find("factory/T71-")
        .expect("dry-run surveys ticket 71");
    let pos86 = stdout
        .find("factory/T86-")
        .expect("dry-run surveys ticket 86");
    assert!(
        pos71 < pos86,
        "oldest ready ticket first even when listed newest-first:\n{stdout}"
    );
}

#[test]
fn dispatch_routes_changes_requested_back_to_ready() {
    let h = setup("changes-requested");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build it.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#)
        .env("PI_VERDICT", "changes_requested");
    cmd.assert().success();

    let ledger: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(h.state.join("dispatch.json")).unwrap()).unwrap();
    let a = &ledger.get("attempts").and_then(|v| v.as_array()).unwrap()[0];
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_failed"),
        "ledger:\n{ledger}"
    );
    let gh = gh_log(&h);
    assert!(gh.contains("ready"), "ticket routes back to ready:\n{gh}");
    let leftover: Vec<_> = fs::read_dir(h.state.join("worktrees"))
        .map(|rd| rd.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(leftover.is_empty(), "review worktree cleaned: {leftover:?}");
    assert_never_touches_dev_or_lands(&git_log(&h), &gh);
}

// ---------------------------------------------------------------------------
// TYPED REVIEWER VERDICTS (ticket #105, spec #103 slice 1): the reviewer
// ends with the human `VERDICT:` line plus a `<verdict>{...}</verdict>`
// tag; the tag is authoritative, a missing/malformed tag fails loudly.
// ---------------------------------------------------------------------------

/// Reviewer with a caller-controlled body: review worktrees print
/// `$REVIEW_BODY`, implement worktrees behave like the default fake.
fn write_review_body_pi(dir: &Path) -> PathBuf {
    write_exe(
        dir,
        "pi-review-body",
        r#"#!/bin/sh
case "$(basename "$(pwd)")" in
review-*)
  printf '%s\n' "$REVIEW_BODY"
  ;;
*)
  echo "change from pi" >> change.txt
  echo "notes"
  ;;
esac
"#,
    )
}

fn run_review_body(h: &Harness, ticket: u64, body: &str) {
    write_view(
        h,
        ticket,
        "Demo widget",
        "Build it.",
        &["ticket", "ready"],
        "OPEN",
    );
    let pi = write_review_body_pi(h.repo.parent().unwrap());
    let mut cmd = dispatch_cmd(h, &["dispatch", "once"]);
    cmd.env("GH_LIST_JSON", format!(r#"[{{"number":{ticket}}}]"#))
        .env("FACTORY_PI_BIN", &pi)
        .env("REVIEW_BODY", body);
    cmd.assert().success();
}

fn ledger_attempt(h: &Harness) -> serde_json::Value {
    let ledger: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(h.state.join("dispatch.json")).unwrap()).unwrap();
    ledger.get("attempts").and_then(|v| v.as_array()).unwrap()[0].clone()
}

#[test]
fn typed_verdict_accept_records_decision_and_human_line() {
    let h = setup("typed-accept");
    run_review_body(
        &h,
        11,
        "looks good\nVERDICT: accept\n<verdict>{\"decision\":\"accept\"}</verdict>",
    );
    let a = ledger_attempt(&h);
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{a}"
    );
    // Human VERDICT: line renders in the stored transcript byte-identical.
    let review_log = fs::read_to_string(h.state.join("logs").join("T11-a1-review.log")).unwrap();
    assert!(
        review_log.contains("VERDICT: accept"),
        "human line must survive:\n{review_log}"
    );
    assert!(
        review_log.contains("<verdict>{\"decision\":\"accept\"}</verdict>"),
        "tag must survive:\n{review_log}"
    );
    // Machine output carries the same verdict fact as the human transcript.
    let mut log = dispatch_cmd(&h, &["log", "11", "--json"]);
    let assert = log.assert().success();
    let logged: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&assert.get_output().stdout)).unwrap();
    assert_eq!(
        logged["attempts"][0]["verdict"],
        serde_json::json!("accept"),
        "log --json:\n{logged}"
    );
    assert!(
        logged["attempts"][0]["transcript"]
            .as_str()
            .unwrap()
            .contains("VERDICT: accept"),
        "same transcript in machine output"
    );
    let mut status = dispatch_cmd(&h, &["status", "--json"]);
    let assert = status.assert().success();
    let st: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&assert.get_output().stdout)).unwrap();
    assert_eq!(
        st["attempts"][0]["verdict"],
        serde_json::json!("accept"),
        "status --json:\n{st}"
    );
    let gh = gh_log(&h);
    assert!(gh.contains("integrated"), "accept path integrates:\n{gh}");
    assert_never_touches_dev_or_lands(&git_log(&h), &gh);
}

#[test]
fn typed_verdict_last_tag_wins() {
    // Draft-then-correct: final word is changes_requested.
    let h = setup("typed-last-wins");
    run_review_body(
        &h,
        11,
        "draft\n<verdict>{\"decision\":\"accept\"}</verdict>\ncorrected\nVERDICT: changes_requested\n<verdict>{\"decision\":\"changes_requested\"}</verdict>",
    );
    let a = ledger_attempt(&h);
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_failed"),
        "last tag decides:\n{a}"
    );
    assert!(
        gh_log(&h).contains("ready"),
        "changes_requested routes back to ready"
    );
    // And the mirror: final word accept still accepts.
    let h2 = setup("typed-last-wins-accept");
    run_review_body(
        &h2,
        12,
        "harsh draft\n<verdict>{\"decision\":\"changes_requested\"}</verdict>\nreconsidered\nVERDICT: accept\n<verdict>{\"decision\":\"accept\"}</verdict>",
    );
    let a2 = ledger_attempt(&h2);
    assert_eq!(
        a2.get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "last tag decides:\n{a2}"
    );
}

#[test]
fn typed_verdict_missing_tag_fails_loudly() {
    let h = setup("typed-missing");
    run_review_body(&h, 11, "thorough review, no tag\nVERDICT: accept\n");
    let a = ledger_attempt(&h);
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_failed"),
        "missing tag must fail, never accept:\n{a}"
    );
    let gh = gh_log(&h);
    assert!(gh.contains("missing"), "typed error posted:\n{gh}");
    assert!(gh.contains("#11"), "ticket named:\n{gh}");
    assert!(gh.contains("attempt 1"), "attempt named:\n{gh}");
    assert!(gh.contains("T11-a1-report.md"), "report path named:\n{gh}");
    assert!(gh.contains("ready"), "routes back to ready:\n{gh}");
    assert!(
        !gh.lines().any(|l| l.trim() == "integrated")
            && !gh.lines().any(|l| l.trim() == "accepted"),
        "silent reviewers never read as accepted:\n{gh}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h), &gh);
}

#[test]
fn typed_verdict_invalid_payload_fails_with_raw_text() {
    for (name, body, raw) in [
        ("bad-json", "<verdict>{not json</verdict>", "{not json"),
        (
            "unknown-decision",
            "VERDICT: accept\n<verdict>{\"decision\":\"maybe\"}</verdict>",
            "{\"decision\":\"maybe\"}",
        ),
    ] {
        let h = setup(name);
        run_review_body(&h, 11, body);
        let a = ledger_attempt(&h);
        assert_eq!(
            a.get("status").and_then(|v| v.as_str()),
            Some("review_failed"),
            "{name}: invalid payload must fail, never accept:\n{a}"
        );
        let gh = gh_log(&h);
        assert!(gh.contains("invalid"), "{name}: typed error posted:\n{gh}");
        assert!(gh.contains("#11"), "{name}: ticket named:\n{gh}");
        assert!(gh.contains("attempt 1"), "{name}: attempt named:\n{gh}");
        assert!(
            gh.contains("T11-a1-report.md"),
            "{name}: report path named:\n{gh}"
        );
        assert!(gh.contains(raw), "{name}: raw text attached:\n{gh}");
        assert!(
            !gh.contains("integrated"),
            "{name}: never integrated:\n{gh}"
        );
    }
}

#[test]
fn typed_verdict_fenced_body_accepted() {
    let h = setup("typed-fenced");
    run_review_body(
        &h,
        11,
        "looks good\nVERDICT: accept\n<verdict>\n```json\n{\"decision\":\"accept\"}\n```\n</verdict>",
    );
    let a = ledger_attempt(&h);
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "fence or no fence, same verdict:\n{a}"
    );
    assert!(gh_log(&h).contains("integrated"));
}

#[test]
fn no_api_client_dependency_for_dispatch() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let content = fs::read_to_string(&manifest).unwrap().to_lowercase();
    // Spec #27 mandates Axum in the same binary, and ticket #29's
    // `factory ui` serve path drives it through the Tokio runtime.
    // Tokio is a server runtime, not a dispatch API client: the dispatch
    // loop still shells out through the FACTORY_GH_BIN seam, so only
    // `tokio` leaves this ban list (and `web_serve` must stay its sole
    // user, asserted below).
    for banned in ["rusqlite", "reqwest", "octocrab", "ureq", "hyper"] {
        assert!(
            !content.contains(banned),
            "Cargo.toml must not gain {banned} for dispatch"
        );
    }
    // The crate is split into modules: the UI serve path is `server.rs`
    // (router + `web_serve`) and `streams.rs` (its SSE producers). `tokio::`
    // may appear only in those two files; dispatch stays shell-out only.
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut users = 0;
    for entry in fs::read_dir(&src_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let src = fs::read_to_string(&path).unwrap();
        for line in src.lines() {
            if line.contains("tokio::") {
                users += 1;
                assert!(
                    name == "server.rs" || name == "streams.rs",
                    "tokio must stay inside the UI serve path (server.rs, streams.rs); dispatch stays shell-out only — found in {name}"
                );
            }
        }
    }
    assert!(
        users > 0,
        "the UI serve path is expected to drive Axum through tokio"
    );
}

// ---------------------------------------------------------------------------
// DAEMON MODE (ticket #16): `dispatch daemon [--interval N]` loops single
// passes until the STOP file appears — the Rust port of the bash
// `factory-dispatch daemon` loop. Same seams as above; the fake `gh` gains
// a STOP-after-N-lists hook (via $GH_STOP_AFTER_LISTS) so the loop always
// terminates hermetically with --interval 0.
// ---------------------------------------------------------------------------

/// Fake `gh` for daemon tests: identical survey behaviour to `write_fake_gh`,
/// plus creates $FACTORY_STATE_DIR/STOP after the Nth `issue list` call
/// (when $GH_STOP_AFTER_LISTS is set), so `daemon --interval 0` terminates.
fn write_daemon_gh(dir: &Path) -> PathBuf {
    write_exe(
        dir,
        "gh",
        r#"#!/bin/sh
for a in "$@"; do printf '%s\n' "$a"; done >> "$GH_LOG"
printf -- '---\n' >> "$GH_LOG"
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then
  count_file="$STATE_COUNT_DIR/list.count"
  n=0; [ -f "$count_file" ] && n=$(cat "$count_file")
  n=$((n + 1)); echo "$n" > "$count_file"
  if [ -n "${GH_STOP_AFTER_LISTS:-}" ] && [ "$n" -ge "$GH_STOP_AFTER_LISTS" ]; then
    mkdir -p "$FACTORY_STATE_DIR"
    touch "$FACTORY_STATE_DIR/STOP"
  fi
  printf '%s' "$GH_LIST_JSON"; exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then cat "$GH_VIEWS_DIR/$3.json"; exit 0; fi
exit 0
"#,
    )
}

struct DaemonHarness {
    inner: Harness,
    count_dir: PathBuf,
}

fn setup_daemon(name: &str) -> DaemonHarness {
    let root = tmpdir(name);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git_repo(&repo);
    let views = root.join("views");
    fs::create_dir_all(&views).unwrap();
    let count_dir = root.join("counts");
    fs::create_dir_all(&count_dir).unwrap();
    let gh_log = root.join("gh.log");
    let git_log = root.join("git.log");
    let pi_log = root.join("pi.log");
    let adapter_log = root.join("adapter.log");
    let hc_log = root.join("hc.log");
    let gh = write_daemon_gh(&root);
    let git_shim = write_git_shim(&root);
    let pi = write_fake_pi(&root);
    let adapter = write_fake_adapter(&root);
    let hc = write_fake_hc(&root);
    for p in [&gh_log, &git_log, &pi_log, &adapter_log, &hc_log] {
        fs::write(p, "").unwrap();
    }
    let state = root.join("state");
    let hc_state = root.join("hc-state");
    fs::create_dir_all(&hc_state).unwrap();
    let inner = Harness {
        repo,
        state,
        views,
        hc_state,
        gh_log,
        git_log,
        pi_log,
        adapter_log,
        hc_log,
        gh,
        git_shim,
        pi,
        adapter,
        hc,
    };
    DaemonHarness { inner, count_dir }
}

fn daemon_cmd(h: &DaemonHarness, args: &[&str]) -> Command {
    let mut cmd = dispatch_cmd(&h.inner, args);
    cmd.env("STATE_COUNT_DIR", &h.count_dir);
    cmd
}

#[test]
fn dispatch_daemon_halts_on_stop_and_resumes() {
    let h = setup_daemon("daemon-stop");
    write_view(
        &h.inner,
        11,
        "Demo widget",
        "Build it.",
        &["ticket", "ready"],
        "OPEN",
    );
    // STOP present: daemon exits 0 without work (same semantics as bash).
    dispatch_cmd(&h.inner, &["dispatch", "stop"])
        .assert()
        .success();
    assert!(h.inner.state.join("STOP").is_file());
    fs::write(&h.inner.gh_log, "").unwrap();
    daemon_cmd(&h, &["dispatch", "daemon", "--interval", "0"])
        .assert()
        .success()
        .stdout(predicates::str::contains("STOP"));
    assert!(
        !h.inner.state.join("dispatch.json").is_file(),
        "halted daemon records nothing"
    );
    assert!(
        !gh_log(&h.inner).contains("view"),
        "halted daemon must not read tickets:\n{}",
        gh_log(&h.inner)
    );
    // Resume restarts the loop: one pass lands in the ledger.
    dispatch_cmd(&h.inner, &["dispatch", "resume"])
        .assert()
        .success();
    assert!(!h.inner.state.join("STOP").is_file());
    let mut go = daemon_cmd(&h, &["dispatch", "daemon", "--interval", "0"]);
    go.env("GH_LIST_JSON", r#"[{"number":11}]"#)
        .env("GH_STOP_AFTER_LISTS", "1");
    go.assert().success();
    assert!(
        h.inner.state.join("dispatch.json").is_file(),
        "resumed daemon processes tickets"
    );
}

#[test]
fn dispatch_daemon_pass_matches_once_ledger() {
    let h = setup_daemon("daemon-parity");
    write_view(
        &h.inner,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = daemon_cmd(&h, &["dispatch", "daemon", "--interval", "0"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#)
        .env("GH_STOP_AFTER_LISTS", "1");
    cmd.assert().success();
    // Indistinguishable from a manual `once`: same ledger shape + logs.
    let ledger = fs::read_to_string(h.inner.state.join("dispatch.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(attempts.len(), 1, "ledger:\n{ledger}");
    let a = &attempts[0];
    assert_eq!(a.get("ticket").and_then(|v| v.as_u64()), Some(11));
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{ledger}"
    );
    let head = a.get("head_commit").and_then(|v| v.as_str()).unwrap_or("");
    assert!(!head.is_empty(), "head commit must be recorded");
    assert_ne!(
        head,
        a.get("base_commit").and_then(|v| v.as_str()).unwrap_or(""),
        "head must advance past base"
    );
    let gh = gh_log(&h.inner);
    assert!(gh.contains("comment"), "must post progress comments:\n{gh}");
    assert!(
        gh.contains("integrated"),
        "auto-cut must apply integrated label:\n{gh}"
    );
    // Daemon auto-cut parity: same freshly cut default-slug train as `once`.
    let train_text = fs::read_to_string(h.inner.state.join("train.json"))
        .expect("auto-cut must leave an open train");
    let train_v: serde_json::Value = serde_json::from_str(&train_text).unwrap();
    let train = train_v
        .get("branch")
        .and_then(|b| b.as_str())
        .unwrap()
        .to_string();
    assert!(train.starts_with("integration/"), "train: {train}");
    assert!(
        train.ends_with("-train"),
        "auto-cut uses the default slug: {train}"
    );
    assert_eq!(
        a.get("train_branch").and_then(|v| v.as_str()),
        Some(train.as_str()),
        "attempt must record its auto-cut train:\n{ledger}"
    );
    let logs: Vec<_> = fs::read_dir(h.inner.state.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(!logs.is_empty(), "per-attempt logs must exist");
    let leftover: Vec<_> = fs::read_dir(h.inner.state.join("worktrees"))
        .map(|rd| rd.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(
        leftover.is_empty(),
        "worktrees must be cleaned up: {leftover:?}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h.inner), &gh);
}

#[test]
fn dispatch_daemon_loops_back_to_back_honoring_capacity() {
    let h = setup_daemon("daemon-loop");
    write_view(
        &h.inner,
        11,
        "First widget",
        "Build one.",
        &["ticket", "ready"],
        "OPEN",
    );
    write_view(
        &h.inner,
        12,
        "Second widget",
        "Build two.",
        &["ticket", "ready"],
        "OPEN",
    );
    // NOTE: one `once` pass drains every ready ticket sequentially (capacity
    // only caps *concurrent active* attempts), so MAX_ATTEMPTS=1 pins the
    // ledger at 2 attempts while the list-count proves two passes ran.
    let mut cmd = daemon_cmd(&h, &["dispatch", "daemon", "--interval", "0"]);
    cmd.env("MAX_CONCURRENT", "1")
        .env("MAX_ATTEMPTS", "1")
        .env("GH_LIST_JSON", r#"[{"number":11},{"number":12}]"#)
        .env("GH_STOP_AFTER_LISTS", "2");
    cmd.assert()
        .success()
        .stdout(predicates::str::contains("STOP"));
    let lists = fs::read_to_string(h.count_dir.join("list.count")).unwrap_or_default();
    assert_eq!(
        lists.trim(),
        "2",
        "daemon must loop a second pass back-to-back before halting"
    );
    let ledger: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(h.inner.state.join("dispatch.json")).unwrap())
            .unwrap();
    let attempts = ledger.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(attempts.len(), 2, "both tickets attempted:\n{ledger}");
    let mut tickets: Vec<u64> = attempts
        .iter()
        .filter_map(|a| a.get("ticket").and_then(|v| v.as_u64()))
        .collect();
    tickets.sort();
    assert_eq!(tickets, vec![11, 12]);
    // Slots are per-pass: the same single slot is reused across passes.
    let pi = fs::read_to_string(&h.inner.pi_log).unwrap();
    assert!(
        pi.contains("slot:T11") && pi.contains("slot:T12"),
        "each pass owns its slot:\n{pi}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h.inner), &gh_log(&h.inner));
}

#[test]
fn dispatch_daemon_rejects_bad_interval() {
    let h = setup_daemon("daemon-interval");
    daemon_cmd(&h, &["dispatch", "daemon", "--interval", "abc"])
        .assert()
        .failure();
}

// ---------------------------------------------------------------------------
// STUCK-LEASE HARDENING (ticket #75): a pass can never die holding a lease
// on a missing worktree. When the branch-reuse path finds the branch
// registered but its directory absent, the pass re-cuts the worktree (or
// cleanly releases the ticket) instead of dying with the attempt parked
// in a running state; a kill in the activation window stays retryable.
// ---------------------------------------------------------------------------

/// Real git (not the logging shim): fixture setup the dispatcher never sees.
fn real_git(repo: &Path, args: &[&str]) {
    let st = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .status()
        .unwrap();
    assert!(st.success(), "fixture git {args:?} failed");
}

fn real_git_stdout(repo: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "fixture git {args:?} failed");
    String::from_utf8(out.stdout).unwrap()
}

/// Branch-exists-but-directory-missing reuse recovers: the ticket branch is
/// registered at a worktree directory that no longer exists (the #60
/// incident shape — a dead retry's admin entry), yet the pass cuts a fresh
/// worktree and carries the attempt through instead of skipping forever.
#[test]
fn dispatch_once_recovers_branch_registered_but_directory_missing() {
    let h = setup("stale-worktree");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    // Fixture: ticket branch checked out at a directory that then vanishes
    // without `git worktree remove` — the stale admin entry survives.
    let stale = h.repo.parent().unwrap().join("stale-dir");
    real_git(
        &h.repo,
        &[
            "worktree",
            "add",
            &stale.to_string_lossy(),
            "-b",
            "factory/T11-demo-widget",
        ],
    );
    std::fs::remove_dir_all(&stale).unwrap();
    let listed = real_git_stdout(&h.repo, &["worktree", "list", "--porcelain"]);
    assert!(
        listed.contains("factory/T11-demo-widget"),
        "fixture must leave a stale registration:\n{listed}"
    );

    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert().success();

    // Recovered, not skipped: one attempt carried to review_done.
    let ledger = fs::read_to_string(h.state.join("dispatch.json"))
        .expect("recovered pass must record an attempt");
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(attempts.len(), 1, "ledger:\n{ledger}");
    let a = &attempts[0];
    assert_eq!(
        a.get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{ledger}"
    );
    assert_eq!(
        a.get("branch").and_then(|v| v.as_str()),
        Some("factory/T11-demo-widget"),
        "reuse must keep the ticket branch:\n{ledger}"
    );
    // The stale registration is gone; the merge rode the auto-cut train.
    let listed_after = real_git_stdout(&h.repo, &["worktree", "list", "--porcelain"]);
    assert!(
        !listed_after.contains("stale-dir"),
        "stale admin entry must be repaired:\n{listed_after}"
    );
    let gh = gh_log(&h);
    assert!(gh.contains("integrated"), "must integrate:\n{gh}");
    let leftover: Vec<_> = fs::read_dir(h.state.join("worktrees"))
        .map(|rd| rd.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(
        leftover.is_empty(),
        "worktrees must be cleaned up: {leftover:?}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h), &gh);
}

/// A simulated kill between attempt activation and agent launch (plan
/// checkpoint) leaves the ticket retryable with no human lease cleanup:
/// the next pass resumes the SAME attempt and carries it to completion.
#[test]
fn dispatch_once_plan_kill_resumes_to_completion_without_cleanup() {
    let h = setup("plan-kill-resume");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    dispatch_cmd(&h, &["dispatch", "once"])
        .env("GH_LIST_JSON", r#"[{"number":11}]"#)
        .env("FACTORY_KILL_PHASE", "plan")
        .assert()
        .success();
    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(
        attempts[0].get("status").and_then(|v| v.as_str()),
        Some("plan_interrupted"),
        "ledger:\n{ledger}"
    );

    // No ledger surgery, no sqlite cleanup: the next pass just runs.
    dispatch_cmd(&h, &["dispatch", "once"])
        .env("GH_LIST_JSON", r#"[{"number":11}]"#)
        .assert()
        .success();
    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(
        attempts.len(),
        1,
        "resume must continue the same attempt:\n{ledger}"
    );
    assert_eq!(
        attempts[0].get("attempt_no").and_then(|v| v.as_u64()),
        Some(1),
        "ledger:\n{ledger}"
    );
    assert_eq!(
        attempts[0].get("resumed").and_then(|v| v.as_u64()),
        Some(1),
        "ledger:\n{ledger}"
    );
    assert_eq!(
        attempts[0].get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{ledger}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h), &gh_log(&h));
}

/// An abandoned running lease (kill -9 shape: row reads impl_running with
/// no live worker) is reaped and resumed to completion on the next pass —
/// never skipped forever, never needing human lease cleanup.
#[test]
fn dispatch_once_reaps_abandoned_running_lease() {
    let h = setup("reap-running");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    fs::create_dir_all(h.state.join("logs")).unwrap();
    let log_path = h.state.join("logs").join("T11-a1-impl.log");
    fs::write(&log_path, "abandoned mid-implement\n").unwrap();
    fs::write(
        h.state.join("dispatch.json"),
        format!(
            r#"{{"attempts":[{{"id":1,"ticket":11,"attempt_no":1,"base_commit":"","head_commit":"","branch":"factory/T11-demo-widget","worktree":"","status":"impl_running","exit_code":0,"log_path":"{}","started_at":"s","finished_at":"","train_branch":"","phase":"implement","resumed":0}}]}}"#,
            log_path.to_string_lossy(),
        ),
    )
    .unwrap();

    dispatch_cmd(&h, &["dispatch", "once"])
        .env("GH_LIST_JSON", r#"[{"number":11}]"#)
        .assert()
        .success();

    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(attempts.len(), 1, "no fork, same attempt:\n{ledger}");
    assert_eq!(
        attempts[0].get("attempt_no").and_then(|v| v.as_u64()),
        Some(1),
        "ledger:\n{ledger}"
    );
    assert!(
        attempts[0]
            .get("resumed")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            >= 1,
        "reaped lease must resume:\n{ledger}"
    );
    assert_eq!(
        attempts[0].get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{ledger}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h), &gh_log(&h));
}

/// The human status names the resolved worker slots and their source
/// (presentation): the opt-in state is visible where operators look,
// defaulting to the serial level with no file or env set.
#[test]
fn dispatch_status_names_worker_slots_and_source() {
    let h = setup("status-slots");
    let out = dispatch_cmd(&h, &["dispatch", "status"])
        .env("GH_LIST_JSON", r#"[]"#)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(out).unwrap();
    assert!(
        stdout.contains("worker slots: 1"),
        "serial default named, got:\n{stdout}"
    );
}

/// AC (ticket #125): with --persistent-terminal, implement runs inside
/// `hc run --bg` in a named terminal that stays attachable; the full
/// pass still completes and the log names the terminal address.
#[test]
fn dispatch_once_persistent_terminal_runs_implement_in_named_terminal() {
    let h = setup("hc-happy");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once", "--persistent-terminal"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert().success();

    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(
        attempts[0].get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{ledger}"
    );
    // Ticket #127: the terminal address is recorded on the row.
    assert_eq!(
        attempts[0].get("terminal").and_then(|v| v.as_str()),
        Some("t11-impl-a1"),
        "ledger:\n{ledger}"
    );

    // The terminal lifecycle is visible in the hc call log and attempt log.
    let hc = fs::read_to_string(&h.hc_log).unwrap();
    assert!(hc.contains("run"), "must spawn via hc run:\n{hc}");
    assert!(hc.contains("--bg"), "must be backgrounded:\n{hc}");
    assert!(
        hc.contains("t11-impl-a1"),
        "must use the ticket attempt name:\n{hc}"
    );
    assert!(hc.contains("wait"), "must wait on the terminal:\n{hc}");
    assert!(hc.contains("read"), "must read back output:\n{hc}");
    let log = fs::read_to_string(h.state.join("logs").join("T11-a1.log")).unwrap_or_default();
    let log = if log.is_empty() {
        // Fall back to whatever log exists for the slot.
        let mut found = String::new();
        for e in fs::read_dir(h.state.join("logs"))
            .unwrap()
            .filter_map(|e| e.ok())
        {
            let body = fs::read_to_string(e.path()).unwrap_or_default();
            if body.contains("persistent terminal") {
                found = body;
                break;
            }
        }
        found
    } else {
        log
    };
    assert!(
        log.contains("persistent terminal t11-impl-a1"),
        "log must name the address for attach:\n{log}"
    );
    assert_never_touches_dev_or_lands(&git_log(&h), &gh_log(&h));
}

/// AC: `hc` missing is a loud implement failure naming the sidecar, never
/// a silent fallback to subprocesses (the flag must mean the experiment).
#[test]
fn dispatch_once_persistent_terminal_missing_hc_fails_loudly() {
    let h = setup("hc-missing");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once", "--persistent-terminal"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.env("FACTORY_HC_BIN", "/nonexistent/hc-fixture");
    cmd.assert().success();

    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    assert!(
        ledger.contains("impl_failed"),
        "implement must fail loudly, ledger:\n{ledger}"
    );
}

/// AC: expiry leaves the terminal running (kill policy is #129's call);
/// the attempt resumes next pass and the log names the orphaned address.
#[test]
fn dispatch_once_persistent_terminal_timeout_leaves_terminal_running() {
    let h = setup("hc-timeout");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(
        &h,
        &[
            "dispatch",
            "once",
            "--persistent-terminal",
            "--timeout-impl",
            "5",
        ],
    );
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.env("HC_STATE_MODE", "live");
    cmd.assert().success();

    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    assert!(
        ledger.contains("timed_out") || ledger.contains("interrupted"),
        "attempt must record the expiry, ledger:\n{ledger}"
    );
    let mut found = String::new();
    for e in fs::read_dir(h.state.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok())
    {
        let body = fs::read_to_string(e.path()).unwrap_or_default();
        if body.contains("left running") {
            found = body;
            break;
        }
    }
    assert!(
        found.contains("t11-impl-a1"),
        "log must name the orphaned terminal:\n{found}"
    );
    assert!(
        found.contains("still running"),
        "check-ins must show movement while waiting:\n{found}"
    );
}

/// AC: dry-run with the flag announces the terminal it would have used.
#[test]
fn dispatch_once_persistent_terminal_dry_run_announces_terminal() {
    let h = setup("hc-dry");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(
        &h,
        &["dispatch", "once", "--dry-run", "--persistent-terminal"],
    );
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert().success().stdout(
        predicates::str::contains("persistent terminal")
            .and(predicates::str::contains("t11-impl-a1")),
    );
    assert!(
        !h.state.join("dispatch.json").exists(),
        "dry-run must write nothing"
    );
}

/// AC (ticket #126): an unsent first message (task never arrived, e.g. a
/// trust dialog holds the screen) fails loudly naming the terminal for
/// attach — never blindly resent, never mistaken for a working agent.
#[test]
fn dispatch_once_persistent_terminal_undelivered_task_fails_loudly() {
    let h = setup("hc-readiness");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once", "--persistent-terminal"]);
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.env("HC_FIRST_SENT", "0");
    cmd.assert().success();

    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    assert!(
        ledger.contains("impl_failed"),
        "implement must fail loudly, ledger:\n{ledger}"
    );
    let mut found = String::new();
    for e in fs::read_dir(h.state.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok())
    {
        let body = fs::read_to_string(e.path()).unwrap_or_default();
        if body.contains("not delivered") {
            found = body;
            break;
        }
    }
    assert!(
        found.contains("hc attach t11-impl-a1"),
        "log must name the terminal for attach:\n{found}"
    );
}

/// AC (ticket #128): with --on, the implement terminal spawns on the
/// remote builder and the ledger records the full machine/terminal
/// address; the pass still completes end to end.
#[test]
fn dispatch_once_persistent_terminal_on_machine_runs_remotely() {
    let h = setup("hc-remote");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(
        &h,
        &["dispatch", "once", "--persistent-terminal", "--on", "box"],
    );
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert().success();

    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let attempts = parsed.get("attempts").and_then(|a| a.as_array()).unwrap();
    assert_eq!(
        attempts[0].get("status").and_then(|v| v.as_str()),
        Some("review_done"),
        "ledger:\n{ledger}"
    );
    assert_eq!(
        attempts[0].get("terminal").and_then(|v| v.as_str()),
        Some("box/t11-impl-a1"),
        "full remote address recorded, ledger:\n{ledger}"
    );
    let hc = fs::read_to_string(&h.hc_log).unwrap();
    assert!(
        hc.contains("machine ls"),
        "must preflight the machine:\n{hc}"
    );
    assert!(hc.contains("--on box"), "must schedule remotely:\n{hc}");
    assert_never_touches_dev_or_lands(&git_log(&h), &gh_log(&h));
}

/// AC: an unknown machine fails loudly with the `hc machine add` fix.
#[test]
fn dispatch_once_persistent_terminal_unknown_machine_fails_loudly() {
    let h = setup("hc-nomachine");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(
        &h,
        &["dispatch", "once", "--persistent-terminal", "--on", "ghost"],
    );
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.env("HC_MACHINE_LS_EMPTY", "1");
    cmd.assert().success();

    let ledger = fs::read_to_string(h.state.join("dispatch.json")).unwrap();
    assert!(
        ledger.contains("impl_failed"),
        "implement must fail loudly, ledger:\n{ledger}"
    );
}

/// AC: --on without --persistent-terminal is refused before any work.
#[test]
fn dispatch_once_on_without_persistent_terminal_is_refused() {
    let h = setup("hc-on-alone");
    let out = dispatch_cmd(&h, &["dispatch", "once", "--on", "box"])
        .env("GH_LIST_JSON", r#"[{"number":11}]"#)
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("--persistent-terminal"),
        "must name the required flag, got:\n{text}"
    );
}

/// AC: dry-run with --on announces the remote terminal it would have used.
#[test]
fn dispatch_once_persistent_terminal_dry_run_announces_remote() {
    let h = setup("hc-dry-remote");
    write_view(
        &h,
        11,
        "Demo widget",
        "Build the widget.",
        &["ticket", "ready"],
        "OPEN",
    );
    let mut cmd = dispatch_cmd(
        &h,
        &[
            "dispatch",
            "once",
            "--dry-run",
            "--persistent-terminal",
            "--on",
            "box",
        ],
    );
    cmd.env("GH_LIST_JSON", r#"[{"number":11}]"#);
    cmd.assert().success().stdout(
        predicates::str::contains("--on box").and(predicates::str::contains("t11-impl-a1")),
    );
    assert!(
        !h.state.join("dispatch.json").exists(),
        "dry-run must write nothing"
    );
}

// First-run trap: a halted loop must say how to clear it.
#[test]
fn stopped_loop_names_the_resume_command() {
    let h = setup("stop-hint");
    fs::create_dir_all(&h.state).unwrap();
    fs::write(h.state.join("STOP"), "").unwrap();
    let mut cmd = dispatch_cmd(&h, &["dispatch", "once"]);
    cmd.assert()
        .success()
        .stdout(predicates::str::contains("factory dispatch resume"));
}
