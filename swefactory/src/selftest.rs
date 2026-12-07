//! Hermetic release-mechanics self-test (`factory dispatch self-test`).

use super::*;

// ---------------------------------------------------------------------------
// HERMETIC SELF-TEST (ticket #15)
//
// The parity oracle: a hermetic proof of the release mechanics — temp bare
// origin, no gh, no network, no tokens, no spend. It drives the real
// `release` subcommands as child processes of this binary against a scratch
// clone, so green here is what parity means. Every step names the mechanics
// it proves; any failure prints FAIL with want/got and the run exits
// non-zero with SELF-TEST FAILURES. A gh-bomb script (records any call,
// exits 1) stands in for `gh`: a clean run proves the mechanics never
// needed it.
// ---------------------------------------------------------------------------

pub(crate) struct SelfTest {
    pub(crate) exe: PathBuf,
    pub(crate) proj: PathBuf,
    pub(crate) state: PathBuf,
    pub(crate) gh_bomb: PathBuf,
    pub(crate) gh_log: PathBuf,
    pub(crate) json: bool,
    pub(crate) checks: Vec<(String, bool)>,
}

impl SelfTest {
    pub(crate) fn pass(&mut self, name: &str) {
        self.checks.push((name.to_string(), true));
        if self.json {
            eprintln!("PASS: {name}");
        } else {
            println!("PASS: {name}");
        }
    }

    pub(crate) fn fail(&mut self, name: &str, want: &str, got: &str) {
        self.checks.push((name.to_string(), false));
        if self.json {
            eprintln!("FAIL: {name} (want [{want}] got [{got}])");
        } else {
            println!("FAIL: {name} (want [{want}] got [{got}])");
        }
    }

    pub(crate) fn check(&mut self, name: &str, ok: bool, want: &str, got: String) {
        if ok {
            self.pass(name);
        } else {
            self.fail(name, want, &got);
        }
    }

    pub(crate) fn base_env(&self, cmd: &mut Command) {
        cmd.env("FACTORY_STATE_DIR", &self.state)
            .env("FACTORY_GH_BIN", &self.gh_bomb)
            .env("GH_BOMB_LOG", &self.gh_log)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "selftest")
            .env("GIT_AUTHOR_EMAIL", "selftest@local")
            .env("GIT_COMMITTER_NAME", "selftest")
            .env("GIT_COMMITTER_EMAIL", "selftest@local")
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env_remove("GH_HOST")
            .env_remove("GITHUB_API_URL");
    }

    /// Run `factory <args...>` as a child with cwd=proj + hermetic env.
    pub(crate) fn factory(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = Command::new(&self.exe);
        cmd.args(args).current_dir(&self.proj);
        self.base_env(&mut cmd);
        cmd.output().expect("self-test child factory must spawn")
    }

    /// Run `git <args...>` in `dir` with hermetic env.
    pub(crate) fn git(&self, dir: &std::path::Path, args: &[&str]) -> std::process::Output {
        let mut cmd = Command::new(git_bin());
        cmd.args(args).current_dir(dir);
        self.base_env(&mut cmd);
        cmd.output().expect("self-test git must spawn")
    }
}

pub(crate) fn selftest_text(out: &std::process::Output) -> (String, String) {
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// One-line failure evidence: exit code + first stderr line.
pub(crate) fn selftest_got(out: &std::process::Output, stderr: &str) -> String {
    let code = out
        .status
        .code()
        .map(|c| c.to_string())
        .unwrap_or("?".to_string());
    let first = stderr.lines().next().unwrap_or("");
    format!("exit={code} err={first}")
}

/// Parse `release: train <branch> cut from <base>` from start output.
pub(crate) fn selftest_train(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("release: train "))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("")
        .to_string()
}

/// Ledger with the DispatchLedger shape recording ticket branches on a train.
pub(crate) fn write_selftest_ledger(state: &std::path::Path, entries: &[(u64, &str, &str)]) {
    let _ = std::fs::create_dir_all(state);
    let attempts: Vec<serde_json::Value> = entries
        .iter()
        .enumerate()
        .map(|(i, (ticket, branch, train))| {
            serde_json::json!({
                "id": i as u64 + 1,
                "ticket": ticket,
                "attempt_no": 1,
                "base_commit": "selftest",
                "head_commit": "selftest",
                "branch": branch,
                "worktree": "",
                "status": "review_done",
                "exit_code": 0,
                "log_path": "",
                "started_at": "selftest",
                "finished_at": "selftest",
                "train_branch": train,
            })
        })
        .collect();
    let _ = std::fs::write(
        state.join("dispatch.json"),
        serde_json::json!({"attempts": attempts}).to_string(),
    );
}

#[allow(clippy::too_many_lines)]
pub fn cmd_dispatch_selftest(json: bool) -> i32 {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("factory"));
    let tmp = std::env::temp_dir().join(format!(
        "swefactory-selftest-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let origin = tmp.join("origin.git");
    let proj = tmp.join("proj");
    let state = tmp.join("state");
    let gh_bomb = tmp.join("gh-bomb.sh");
    let gh_log = tmp.join("gh-bomb.log");

    // Summary + cleanup: exactly one stdout shape per mode, temp dir always
    // removed before returning.
    let finish = |st: &SelfTest, tmp: &std::path::Path| -> i32 {
        let failed = st.checks.iter().filter(|(_, ok)| !ok).count();
        if json {
            let checks: Vec<serde_json::Value> = st
                .checks
                .iter()
                .map(|(name, ok)| serde_json::json!({"name": name, "ok": ok}))
                .collect();
            println!(
                "{}",
                serde_json::json!({"passed": failed == 0, "checks": checks})
            );
            if failed == 0 {
                eprintln!("SELF-TEST ALL PASS");
            } else {
                eprintln!("SELF-TEST FAILURES ({failed} mechanics broke)");
            }
        } else if failed == 0 {
            println!("SELF-TEST ALL PASS");
        } else {
            println!("SELF-TEST FAILURES ({failed} mechanics broke)");
        }
        let _ = std::fs::remove_dir_all(tmp);
        if failed == 0 {
            0
        } else {
            1
        }
    };

    let mut st = SelfTest {
        exe,
        proj: proj.clone(),
        state: state.clone(),
        gh_bomb: gh_bomb.clone(),
        gh_log: gh_log.clone(),
        json,
        checks: Vec::new(),
    };

    // --- scratch setup: bare origin + clone on dev, pushed locally ---
    // (file remote only: no network can be involved).
    let setup_ok = (|| {
        std::fs::create_dir_all(&proj).ok()?;
        std::fs::create_dir_all(&state).ok()?;
        std::fs::write(
            &gh_bomb,
            "#!/bin/sh\necho \"GH CALLED: $*\" >> \"$GH_BOMB_LOG\"\nexit 1\n",
        )
        .ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh_bomb, std::fs::Permissions::from_mode(0o755)).ok()?;
        }
        let origin_s = origin.to_string_lossy().into_owned();
        let proj_s = proj.to_string_lossy().into_owned();
        if !st
            .git(&tmp, &["init", "--bare", "-q", &origin_s])
            .status
            .success()
        {
            return None;
        }
        if !st
            .git(&tmp, &["init", "-q", "-b", "dev", &proj_s])
            .status
            .success()
        {
            return None;
        }
        std::fs::write(proj.join("seed.txt"), "seed\n").ok()?;
        for args in [&["add", "-A"][..], &["commit", "-qm", "seed selftest"][..]] {
            if !st.git(&proj, args).status.success() {
                return None;
            }
        }
        if !st
            .git(&proj, &["remote", "add", "origin", &origin_s])
            .status
            .success()
        {
            return None;
        }
        if !st
            .git(&proj, &["push", "-q", "origin", "dev"])
            .status
            .success()
        {
            return None;
        }
        Some(())
    })();
    if setup_ok.is_none() {
        st.fail(
            "scratch setup",
            "bare origin + dev pushed locally",
            "git failed",
        );
        return finish(&st, &tmp);
    }

    // --- start cuts the train ---
    let out = st.factory(&["release", "start", "proof"]);
    let (stdout, _stderr) = selftest_text(&out);
    let train = selftest_train(&stdout);
    st.check(
        "start cuts train",
        out.status.success() && train.starts_with("integration/") && train.ends_with("-proof"),
        "integration/<date>-proof",
        if train.is_empty() {
            selftest_got(&out, &stdout)
        } else {
            train.clone()
        },
    );

    // --- a second train is refused while one is open ---
    let out = st.factory(&["release", "start", "again"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "second train refused",
        !out.status.success() && stderr.contains("already open"),
        "refused (already open)",
        selftest_got(&out, &stderr),
    );

    // --- status shows the open train ---
    let out = st.factory(&["release", "status"]);
    let (stdout, stderr) = selftest_text(&out);
    st.check(
        "status shows open train",
        out.status.success() && !train.is_empty() && stdout.contains(&train),
        &format!("status listing {train}"),
        selftest_got(&out, &stderr),
    );

    // --- clean merge ---
    st.git(&proj, &["checkout", "-qb", "factory/T1-demo"]);
    let _ = std::fs::write(proj.join("f.txt"), "eleven\n");
    st.git(&proj, &["add", "-A"]);
    st.git(&proj, &["commit", "-qm", "feat(T1): demo"]);
    st.git(&proj, &["checkout", "-q", "dev"]);
    write_selftest_ledger(&state, &[(1, "factory/T1-demo", &train)]);
    let out = st.factory(&["release", "merge", "1"]);
    let (stdout, stderr) = selftest_text(&out);
    st.check(
        "merge clean",
        out.status.success() && stdout.contains("merged"),
        "merged",
        selftest_got(&out, &stderr),
    );

    // --- merge commit present on the train ---
    let log = st.git(&proj, &["log", "--oneline", &train]);
    let (log_out, _) = selftest_text(&log);
    st.check(
        "merge commit present",
        log.status.success() && log_out.contains("Merge ticket #1"),
        "Merge ticket #1 in train log",
        log_out.lines().next().unwrap_or("(empty log)").to_string(),
    );

    // --- drop reverts the merge ---
    let out = st.factory(&["release", "drop", "1"]);
    let (stdout, stderr) = selftest_text(&out);
    st.check(
        "drop reverts",
        out.status.success() && stdout.contains("dropped"),
        "dropped",
        selftest_got(&out, &stderr),
    );

    // --- drop idempotence: a second drop fails loudly, never silently ---
    let out = st.factory(&["release", "drop", "1"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "drop-idempotence refusal",
        !out.status.success() && stderr.contains("NOT merged"),
        "refused (NOT merged)",
        selftest_got(&out, &stderr),
    );

    // --- conflict-abort: ticket and train sides collide on one file ---
    st.git(&proj, &["checkout", "-qb", "factory/T2-conf"]);
    let _ = std::fs::write(proj.join("c.txt"), "ticket-side\n");
    st.git(&proj, &["add", "-A"]);
    st.git(&proj, &["commit", "-qm", "ticket side"]);
    st.git(&proj, &["checkout", "-q", "dev"]);
    let twt = state.join("train-worktree");
    if twt.is_dir() {
        let _ = std::fs::write(twt.join("c.txt"), "train-side\n");
        st.git(&twt, &["add", "-A"]);
        st.git(&twt, &["commit", "-qm", "train-side"]);
    }
    let head_before = st.git(&proj, &["rev-parse", &train]);
    let (head_before_s, _) = selftest_text(&head_before);
    let head_before_s = head_before_s.trim().to_string();
    write_selftest_ledger(
        &state,
        &[
            (1, "factory/T1-demo", &train),
            (2, "factory/T2-conf", &train),
        ],
    );
    let out = st.factory(&["release", "merge", "2"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "conflict-abort refuses merge",
        !out.status.success() && stderr.contains("conflicted"),
        "refused (conflicted)",
        selftest_got(&out, &stderr),
    );

    // --- the aborted conflict leaves head + worktree clean ---
    let head_after = st.git(&proj, &["rev-parse", &train]);
    let (head_after_s, _) = selftest_text(&head_after);
    let head_after_s = head_after_s.trim().to_string();
    let porcelain = st.git(&twt, &["status", "--porcelain"]);
    let (porcelain_s, _) = selftest_text(&porcelain);
    st.check(
        "train clean after abort",
        !head_before_s.is_empty()
            && head_before_s == head_after_s
            && porcelain.status.success()
            && porcelain_s.trim().is_empty(),
        &format!("head={head_before_s} worktree clean"),
        format!("head={head_after_s} porcelain={}", porcelain_s.trim()),
    );

    // --- status still runs after the abort ---
    let out = st.factory(&["release", "status"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "status runs after abort",
        out.status.success(),
        "exit 0",
        selftest_got(&out, &stderr),
    );

    // --- finish refuses an unmerged train: the human must merge first ---
    let out = st.factory(&["release", "finish"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "finish unmerged refusal",
        !out.status.success() && stderr.contains("not merged"),
        "refused (not merged)",
        selftest_got(&out, &stderr),
    );

    // --- human merges the train into dev (automation never does this) ---
    st.git(&proj, &["checkout", "-q", "dev"]);
    st.git(
        &proj,
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            "-m",
            "human lands train",
            &train,
        ],
    );
    let out = st.factory(&["release", "finish"]);
    let (stdout, stderr) = selftest_text(&out);
    let train_closed = !state.join("train.json").is_file();
    st.check(
        "finish merged close",
        out.status.success()
            && stdout.contains("merged into dev")
            && stdout.contains("git branch -d")
            && train_closed,
        "merged into dev + cleanup + train closed",
        selftest_got(&out, &stderr),
    );

    // --- finish with no open train is refused ---
    let out = st.factory(&["release", "finish"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "finish no-train refusal",
        !out.status.success() && stderr.contains("no open train"),
        "refused (no open train)",
        selftest_got(&out, &stderr),
    );

    // --- abandon with no open train is refused ---
    let out = st.factory(&["release", "abandon"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "abandon refuses with no train",
        !out.status.success() && stderr.contains("no open train"),
        "refused (no open train)",
        selftest_got(&out, &stderr),
    );

    // --- a new train starts after the finish ---
    let out = st.factory(&["release", "start", "proof2"]);
    let (stdout, _stderr) = selftest_text(&out);
    let train2 = selftest_train(&stdout);
    st.check(
        "train restarts after finish",
        out.status.success() && train2.starts_with("integration/") && train2.ends_with("-proof2"),
        "integration/<date>-proof2",
        if train2.is_empty() {
            selftest_got(&out, &stdout)
        } else {
            train2.clone()
        },
    );

    // --- abandon closes the unmerged train without a merge check ---
    let out = st.factory(&["release", "abandon"]);
    let (stdout, stderr) = selftest_text(&out);
    let abandoned_closed = !state.join("train.json").is_file();
    st.check(
        "abandon closes unmerged train",
        out.status.success() && stdout.contains("abandoned") && abandoned_closed,
        "abandoned + train closed",
        selftest_got(&out, &stderr),
    );

    // --- abandon prints cleanup but never deletes the branch ---
    let branch = st.git(&proj, &["rev-parse", "--verify", "--quiet", &train2]);
    st.check(
        "abandon never deletes branches",
        !train2.is_empty() && branch.status.success(),
        &format!("{train2} still exists"),
        if train2.is_empty() {
            "(no train2)".to_string()
        } else {
            format!("{train2} deleted")
        },
    );

    // --- a second abandon is refused ---
    let out = st.factory(&["release", "abandon"]);
    let (_stdout, stderr) = selftest_text(&out);
    st.check(
        "second abandon refused",
        !out.status.success() && stderr.contains("no open train"),
        "refused (no open train)",
        selftest_got(&out, &stderr),
    );

    // --- replayable attempts (ticket #63, spec #59): kill mid-phase plus
    // --- resume, hermetically. A fake gh serves one canned ticket view
    // --- from local files, a fake implementer stands in for `pi` (no
    // --- model, no spend), and a fake adapter stands in for the checks —
    // --- so green here proves the guarantee with no network and no spend,
    // --- exactly like the release mechanics above.
    let gh_views = tmp.join("dispatch-views");
    let gh_dispatch_log = tmp.join("gh-dispatch.log");
    let pi_dispatch_log = tmp.join("pi-dispatch.log");
    let _ = std::fs::create_dir_all(&gh_views);
    let _ = std::fs::write(
        gh_views.join("71.json"),
        r#"{"number":71,"title":"Widget","body":"Build it.","labels":[{"name":"ticket"},{"name":"ready"}],"state":"OPEN","comments":[]}"#,
    );
    let fake_gh = tmp.join("fake-gh.sh");
    let _ = std::fs::write(
        &fake_gh,
        "#!/bin/sh\necho \"GH-DISPATCH: $*\" >> \"$GH_DISPATCH_LOG\"\nif [ \"$1\" = \"issue\" ] && [ \"$2\" = \"list\" ]; then printf '[{\"number\":71}]'; exit 0; fi\nif [ \"$1\" = \"issue\" ] && [ \"$2\" = \"view\" ]; then cat \"$GH_DISPATCH_VIEWS/$3.json\"; exit 0; fi\nexit 0\n",
    );
    let fake_pi = tmp.join("fake-pi.sh");
    let _ = std::fs::write(
        &fake_pi,
        "#!/bin/sh\necho \"PI-DISPATCH: cwd=$(pwd)\" >> \"$PI_DISPATCH_LOG\"\necho \"change from hermetic implementer\" >> change.txt\necho \"notes\"\necho \"VERDICT: accept\"\necho '<verdict>{\"decision\":\"accept\"}</verdict>'\n",
    );
    let fake_adapter = tmp.join("fake-adapter.sh");
    let _ = std::fs::write(
        &fake_adapter,
        "#!/bin/sh\necho \"adapter ran\" >> \"$PI_DISPATCH_LOG\"\necho \"FACTORY-CHECK PASSED\"\nexit 0\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&fake_gh, &fake_pi, &fake_adapter] {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
        }
    }
    let dispatch_env = |cmd: &mut Command| {
        cmd.env("FACTORY_GH_BIN", &fake_gh)
            .env("FACTORY_PI_BIN", &fake_pi)
            .env("FACTORY_CHECK_ADAPTER", &fake_adapter)
            .env("GH_DISPATCH_LOG", &gh_dispatch_log)
            .env("GH_DISPATCH_VIEWS", &gh_views)
            .env("PI_DISPATCH_LOG", &pi_dispatch_log);
    };
    // Pass 1: a kill mid-implement interrupts (resumable), never fails.
    let mut kill = Command::new(&st.exe);
    kill.args(["dispatch", "once"]).current_dir(&st.proj);
    st.base_env(&mut kill);
    dispatch_env(&mut kill);
    kill.env("FACTORY_KILL_PHASE", "implement");
    let out = kill.output().expect("self-test dispatch kill must spawn");
    let (stdout, _stderr) = selftest_text(&out);
    let kill_status = std::fs::read_to_string(state.join("dispatch.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| {
            v.get("attempts")?
                .as_array()?
                .iter()
                .find(|a| a.get("ticket").and_then(|t| t.as_u64()) == Some(71))?
                .get("status")?
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default();
    st.check(
        "dispatch kill-mid-phase interrupts (resumable)",
        out.status.success()
            && stdout.contains("interrupted")
            && stdout.contains("resumable")
            && kill_status == "implement_interrupted",
        "implement_interrupted (resumable)",
        format!(
            "status={kill_status} out={}",
            stdout.lines().last().unwrap_or("(empty)")
        ),
    );
    // Pass 2: the next pass resumes the same attempt to completion —
    // no fork, transcript preserved, resumed marked for the audit.
    let mut resume = Command::new(&st.exe);
    resume.args(["dispatch", "once"]).current_dir(&st.proj);
    st.base_env(&mut resume);
    dispatch_env(&mut resume);
    let out = resume
        .output()
        .expect("self-test dispatch resume must spawn");
    let ledger_text = std::fs::read_to_string(state.join("dispatch.json")).unwrap_or_default();
    let attempts: Vec<serde_json::Value> = serde_json::from_str::<serde_json::Value>(&ledger_text)
        .ok()
        .and_then(|v| v.get("attempts")?.as_array().cloned())
        .map(|all| {
            all.into_iter()
                .filter(|a| a.get("ticket").and_then(|t| t.as_u64()) == Some(71))
                .collect()
        })
        .unwrap_or_default();
    let resumed_ok = attempts.len() == 1
        && attempts[0].get("resumed").and_then(|r| r.as_u64()) == Some(1)
        && attempts[0].get("status").and_then(|s| s.as_str()) == Some("review_done");
    st.check(
        "dispatch resume completes the same attempt",
        out.status.success() && resumed_ok,
        "one attempt, resumed=1, review_done",
        format!("ledger={ledger_text}"),
    );
    // No network, no spend: the gh bomb never fired (the dispatch fakes
    // answered everything from local files) and only the fake
    // implementer ran (no model, no tokens in env by construction).
    let pi_log = std::fs::read_to_string(&pi_dispatch_log).unwrap_or_default();
    let bomb_after = std::fs::read_to_string(&gh_log).unwrap_or_default();
    st.check(
        "dispatch resume spends nothing (no network, fake implementer only)",
        bomb_after.trim().is_empty() && pi_log.contains("PI-DISPATCH:"),
        "gh never called, fake implementer ran",
        format!(
            "bomb={} pi={}",
            bomb_after.lines().next().unwrap_or("(empty)"),
            pi_log.lines().next().unwrap_or("(empty)")
        ),
    );

    // --- facts conflict path (ticket #79, spec #64): stale rejected,
    // --- fresh retry succeeds, hermetically. The same child-`factory`
    // --- seam as the release mechanics above, against the same isolated
    // --- state dir — no issue-tracker calls, no network, no spend.
    let out = st.factory(&[
        "facts",
        "create",
        "costs/total",
        "--revision",
        "0",
        "--value",
        "42",
    ]);
    let (_stdout, _stderr) = selftest_text(&out);
    let created_ok = out.status.success();
    let out = st.factory(&[
        "facts",
        "set",
        "costs/total",
        "--revision",
        "1",
        "--value",
        "43",
    ]);
    let (_stdout, _stderr2) = selftest_text(&out);
    let advanced_ok = out.status.success();
    // A loser presenting the stale revision 0 against current 2 is
    // rejected naming both revisions, with the stored value intact.
    let out = st.factory(&[
        "facts",
        "set",
        "costs/total",
        "--revision",
        "0",
        "--value",
        "99",
    ]);
    let (_stdout, conflict_err) = selftest_text(&out);
    let show = st.factory(&["facts", "show", "costs/total", "--json"]);
    let (show_out, _) = selftest_text(&show);
    let kept: bool = serde_json::from_str::<serde_json::Value>(&show_out)
        .map(|v| v.get("value").and_then(|n| n.as_u64()) == Some(43))
        .unwrap_or(false);
    st.check(
        "facts conflict rejects stale",
        created_ok
            && advanced_ok
            && !out.status.success()
            && conflict_err.contains('0')
            && conflict_err.contains('2')
            && kept,
        "stale rev 0 refused against current 2, value 43 intact",
        selftest_got(&out, &conflict_err),
    );
    // The loser rereads, observes revision 2, and retries: succeeds,
    // advancing the revision by exactly one to 3.
    let show = st.factory(&["facts", "show", "costs/total", "--json"]);
    let (show_out, _) = selftest_text(&show);
    let current = serde_json::from_str::<serde_json::Value>(&show_out)
        .ok()
        .and_then(|v| v.get("revision")?.as_u64())
        .unwrap_or(u64::MAX);
    let current_s = current.to_string();
    let out = st.factory(&[
        "facts",
        "set",
        "costs/total",
        "--revision",
        current_s.as_str(),
        "--value",
        "100",
    ]);
    let (_stdout, retry_err) = selftest_text(&out);
    let show = st.factory(&["facts", "show", "costs/total", "--json"]);
    let (show_out, _) = selftest_text(&show);
    let (rev_after, val_after) = serde_json::from_str::<serde_json::Value>(&show_out)
        .map(|v| {
            (
                v.get("revision").and_then(|r| r.as_u64()).unwrap_or(0),
                v.get("value").and_then(|n| n.as_u64()).unwrap_or(0),
            )
        })
        .unwrap_or((0, 0));
    st.check(
        "facts retry succeeds",
        out.status.success() && current == 2 && rev_after == 3 && val_after == 100,
        "retry at rev 2 commits rev 3 value 100",
        if retry_err.trim().is_empty() {
            format!("rev={rev_after} value={val_after}")
        } else {
            selftest_got(&out, &retry_err)
        },
    );

    // --- fork-at-entry + resume-on-a-fork (ticket #82, spec #65): the
    // --- experiment line inherits the attempt prefix, survives an
    // --- interruption with its transcript preserved, and resumes as the
    // --- same line — through the same child-`factory` seam, with no gh,
    // --- no network, and no spend (fork lines run no implementer).
    let out = st.factory(&["fork", "71", "--at", "1", "--name", "selftest-exp"]);
    let (stdout, stderr) = selftest_text(&out);
    let attempt_log =
        std::fs::read_to_string(state.join("logs").join("T71-a1-impl.log")).unwrap_or_default();
    let fork_log_path = state.join("logs").join("T71-fork-selftest-exp.log");
    let fork_body = std::fs::read_to_string(&fork_log_path).unwrap_or_default();
    let prefix_ok =
        !attempt_log.is_empty() && !fork_body.is_empty() && attempt_log.starts_with(&fork_body);
    st.check(
        "fork-at-entry inherits the prefix",
        out.status.success() && stdout.contains("Forked ticket #71") && prefix_ok,
        "Forked ticket #71 with the attempt prefix",
        selftest_got(&out, &stderr),
    );
    // The experiment line does work: one transcript line from the worker.
    let _ = std::fs::write(&fork_log_path, format!("{fork_body}experiment work line\n"));
    // Interruption marks the line resumable and releases its worktree.
    let out = st.factory(&["fork", "71", "--interrupt", "selftest-exp"]);
    let (_stdout, stderr) = selftest_text(&out);
    let ledger_text = std::fs::read_to_string(state.join("dispatch.json")).unwrap_or_default();
    let interrupted = serde_json::from_str::<serde_json::Value>(&ledger_text)
        .ok()
        .and_then(|v| {
            v.get("forks")?
                .as_array()?
                .first()?
                .get("status")?
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default();
    let wt_list = st.git(&proj, &["worktree", "list"]);
    let (wt_out, _) = selftest_text(&wt_list);
    st.check(
        "fork interrupt releases the worktree (resumable)",
        out.status.success()
            && interrupted == "implement_interrupted"
            && !wt_out.contains("T71-fork-selftest-exp"),
        "implement_interrupted, worktree released",
        format!("status={interrupted} out={}", selftest_got(&out, &stderr)),
    );
    // Resume continues the same line: no new fork, transcript kept.
    let out = st.factory(&["fork", "71", "--resume", "selftest-exp"]);
    let (stdout, stderr) = selftest_text(&out);
    let ledger_text = std::fs::read_to_string(state.join("dispatch.json")).unwrap_or_default();
    let (fork_count, resumed, status) = serde_json::from_str::<serde_json::Value>(&ledger_text)
        .ok()
        .and_then(|v| {
            let forks = v.get("forks")?.as_array()?;
            let first = forks.first()?;
            Some((
                forks.len(),
                first.get("resumed")?.as_u64()?,
                first.get("status")?.as_str()?.to_string(),
            ))
        })
        .unwrap_or((0, 0, String::new()));
    let wt_list = st.git(&proj, &["worktree", "list"]);
    let (wt_out, _) = selftest_text(&wt_list);
    st.check(
        "fork resume continues the same line",
        out.status.success()
            && stdout.contains("resumed")
            && fork_count == 1
            && resumed == 1
            && status == "forked"
            && wt_out.contains("T71-fork-selftest-exp"),
        "one fork, resumed=1, forked, worktree re-attached",
        format!(
            "count={fork_count} resumed={resumed} status={status} out={}",
            selftest_got(&out, &stderr)
        ),
    );
    // The resumed transcript holds prefix + work + both markers, and
    // the existing tail bound still applies on the fork line.
    let resumed_body = std::fs::read_to_string(&fork_log_path).unwrap_or_default();
    let out = st.factory(&["log", "71", "--fork", "selftest-exp", "--tail", "2"]);
    let (tail_out, _) = selftest_text(&out);
    st.check(
        "fork resume preserves the transcript under tail bounds",
        out.status.success()
            && resumed_body.contains("experiment work line")
            && resumed_body.contains("interrupted during implement")
            && resumed_body.contains("resume #1")
            && tail_out.contains("resume #1")
            && !tail_out.contains("experiment work line"),
        "prefix + work + markers kept, tail 2 shows the newest lines",
        selftest_got(&out, &tail_out),
    );

    // --- the gh bomb never fired: the mechanics needed no gh ---
    let bomb = std::fs::read_to_string(&gh_log).unwrap_or_default();
    st.check(
        "no gh invoked",
        bomb.trim().is_empty(),
        "gh never called",
        bomb.lines().next().unwrap_or("(empty)").to_string(),
    );

    finish(&st, &tmp)
}
