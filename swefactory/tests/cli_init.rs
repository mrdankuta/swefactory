use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Fresh scratch dir for one test (unique per test, no extra deps).
/// Also pins XDG_CONFIG_HOME (once per test-binary process) so `init`'s
/// agent-template seeding never touches the developer's real config.
fn scratch_dir(name: &str) -> PathBuf {
    use std::sync::OnceLock;
    static XDG: OnceLock<PathBuf> = OnceLock::new();
    XDG.get_or_init(|| {
        let xdg =
            std::env::temp_dir().join(format!("factory-init-test-xdg-{}", std::process::id()));
        std::fs::create_dir_all(&xdg).unwrap();
        std::env::set_var("XDG_CONFIG_HOME", &xdg);
        xdg
    });
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "factory-init-test-{}-{}-{}",
        name,
        std::process::id(),
        n
    ));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// PATH pointing at an empty dir: `gh`/`herdr` are "missing".
fn empty_path() -> (PathBuf, String) {
    let bin = scratch_dir("nobin");
    (bin.clone(), bin.to_string_lossy().into_owned())
}

/// PATH with a stub `gh` that logs argv to a file and exits 0.
fn stub_gh_path(log: &Path) -> String {
    let bin = scratch_dir("stubbin");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {}\nexit 0\n",
        log.to_string_lossy()
    );
    let gh = bin.join("gh");
    fs::write(&gh, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin.to_string_lossy().into_owned()
}

fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p.strip_prefix(dir).unwrap().to_path_buf();
                out.push((rel, fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn fresh_init_installs_prompts_skills_adapter_and_templates() {
    let dir = scratch_dir("fresh");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    // prompts
    for p in ["plan", "build", "review", "handoff"] {
        let f = dir.join(".pi/prompts").join(format!("{p}.md"));
        assert!(f.is_file(), "missing .pi/prompts/{p}.md");
    }
    // skills (vendored set incl. land placeholder source)
    for s in ["tdd", "to-spec", "land", "code-review"] {
        let f = dir.join(".agents/skills").join(s).join("SKILL.md");
        assert!(f.is_file(), "missing skill {s}/SKILL.md");
    }
    // check adapter (empty dir: honest generic stub, never a pretend stack)
    let adapter = dir.join("scripts/factory-check");
    assert!(adapter.is_file(), "missing scripts/factory-check");
    let body = fs::read_to_string(&adapter).unwrap();
    assert!(
        body.contains("# STACK: generic"),
        "empty-dir adapter must be the generic stub"
    );
    assert!(body.contains("FACTORY-CHECK PASSED"));
    // issue templates
    assert!(dir.join(".github/ISSUE_TEMPLATE/spec.yml").is_file());
    assert!(dir.join(".github/ISSUE_TEMPLATE/ticket.yml").is_file());
    let spec = fs::read_to_string(dir.join(".github/ISSUE_TEMPLATE/spec.yml")).unwrap();
    assert!(spec.contains("name: Spec"));
    // AGENTS.md header + glossary + version marker
    let agents = fs::read_to_string(dir.join("AGENTS.md")).unwrap();
    assert!(agents.contains("factory:header:start"));
    assert!(dir.join("GLOSSARY.md").is_file());
    assert!(dir.join(".factory-version").is_file());
}

#[test]
fn rerunning_init_changes_nothing() {
    let dir = scratch_dir("idempotent");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();
    let before = snapshot(&dir);

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert()
        .success()
        .stdout(predicates::str::contains("keep:"));
    let after = snapshot(&dir);
    assert_eq!(before, after, "re-running init must change nothing");
}

#[test]
fn update_is_idempotent_noop() {
    let dir = scratch_dir("update");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();
    let before = snapshot(&dir);

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).args(["update"]);
    cmd.assert().success();
    let after = snapshot(&dir);
    assert_eq!(before, after, "update must change nothing when in place");
}

#[test]
fn stack_selects_matching_check_adapter() {
    for (stack, marker) in [
        ("rust", "cargo"),
        ("elixir", "mix"),
        ("node", "npm"),
        ("python", "pytest"),
    ] {
        let dir = scratch_dir(stack);
        let (_bin, path) = empty_path();
        let mut cmd = Command::cargo_bin("factory").unwrap();
        cmd.current_dir(&dir)
            .env("PATH", &path)
            .args(["init", "--stack", stack]);
        cmd.assert().success();
        let body =
            fs::read_to_string(dir.join("scripts/factory-check")).expect("adapter installed");
        assert!(
            body.contains(marker),
            "--stack {stack} adapter must mention {marker}"
        );
    }
}

#[test]
fn missing_gh_warns_instead_of_failing() {
    let dir = scratch_dir("nogh");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert()
        .success()
        .stderr(predicates::str::contains("WARN").and(predicates::str::contains("gh")));
}

#[test]
fn existing_files_are_never_clobbered() {
    let dir = scratch_dir("noclobber");
    let (_bin, path) = empty_path();
    let custom = "# my custom plan prompt — hands off\n";
    fs::create_dir_all(dir.join(".pi/prompts")).unwrap();
    fs::write(dir.join(".pi/prompts/plan.md"), custom).unwrap();

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    let kept = fs::read_to_string(dir.join(".pi/prompts/plan.md")).unwrap();
    assert_eq!(kept, custom, "existing files must never be overwritten");
}

#[test]
fn init_attempts_labels_via_gh_best_effort() {
    let dir = scratch_dir("labels");
    let log = dir.join("gh-argv.log");
    let path = stub_gh_path(&log);

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    let logged = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        logged.contains("label"),
        "init should ensure labels via gh, got: {logged}"
    );
}

#[test]
fn json_init_is_machine_parseable() {
    let dir = scratch_dir("json");
    let (_bin, path) = empty_path();
    for args in [&["--json", "init"][..], &["init", "--json"][..]] {
        // fresh dir per spelling so both assert the install path
        let d = dir.join(if args[0] == "--json" { "a" } else { "b" });
        fs::create_dir_all(&d).unwrap();
        let mut cmd = Command::cargo_bin("factory").unwrap();
        cmd.current_dir(&d).env("PATH", &path).args(args);
        let output = cmd.output().unwrap();
        assert!(
            output.status.success(),
            "args {args:?} exited with {}",
            output.status
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("args {args:?} stdout is not JSON: {e}\n{stdout}"));
        assert!(
            parsed.get("installed").is_some(),
            "args {args:?} JSON must have installed key: {parsed}"
        );
        assert!(
            parsed.get("kept").is_some(),
            "args {args:?} JSON must have kept key: {parsed}"
        );
    }
}

#[test]
fn update_pin_is_acknowledged_not_recorded() {
    let dir = scratch_dir("pin");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["update", "--pin", "v9.9.9"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("v9.9.9"),
        "pin output must name the tag, got:\n{text}"
    );
    assert!(
        !text.contains("recorded"),
        "pin must not claim persistence it does not do, got:\n{text}"
    );
}

#[test]
fn update_detects_installed_stack() {
    let dir = scratch_dir("update-stack");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["init", "--stack", "node"]);
    cmd.assert().success();
    let before = fs::read(dir.join("scripts/factory-check")).unwrap();

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["update", "--json"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("JSON");
    assert_eq!(
        parsed.get("stack").and_then(|s| s.as_str()),
        Some("node"),
        "update must report the detected stack, got: {parsed}"
    );
    assert_eq!(
        fs::read(dir.join("scripts/factory-check")).unwrap(),
        before,
        "update must not clobber the installed adapter"
    );
}

#[test]
fn init_does_not_chmod_kept_adapter() {
    let dir = scratch_dir("keepmode");
    let (_bin, path) = empty_path();
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/factory-check"), "# custom adapter\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            dir.join("scripts/factory-check"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("keep: scripts/factory-check"),
        "kept adapter must be reported as kept, got:\n{stdout}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("scripts/factory-check")).unwrap(),
        "# custom adapter\n",
        "kept adapter content must be untouched"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir.join("scripts/factory-check"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o644, "kept adapter permissions must stay untouched");
    }
}

#[test]
fn global_skills_installs_to_home() {
    let dir = scratch_dir("globalskills");
    let home = scratch_dir("fakehome");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env("HOME", &home)
        .args(["init", "--global-skills"]);
    cmd.assert().success();

    assert!(
        home.join(".agents/skills/tdd/SKILL.md").is_file(),
        "global skills must land under $HOME"
    );
    assert!(
        !dir.join(".agents/skills").exists(),
        "project skills dir must stay absent with --global-skills"
    );
}

#[test]
fn agents_header_merges_into_existing_file() {
    let dir = scratch_dir("agentsmerge");
    let (_bin, path) = empty_path();
    fs::write(dir.join("AGENTS.md"), "# my project notes\n").unwrap();

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    let body = fs::read_to_string(dir.join("AGENTS.md")).unwrap();
    assert!(
        body.contains("factory:header:start"),
        "header must be prepended, got:\n{body}"
    );
    assert!(
        body.contains("# my project notes"),
        "existing body must be preserved, got:\n{body}"
    );
}

#[test]
fn gitignore_gains_cache_entry() {
    let dir = scratch_dir("gitignore-append");
    let (_bin, path) = empty_path();
    fs::write(dir.join(".gitignore"), "node_modules/\n").unwrap();

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    let body = fs::read_to_string(dir.join(".gitignore")).unwrap();
    assert!(
        body.contains("node_modules/"),
        "existing entries must be preserved, got:\n{body}"
    );
    assert!(
        body.contains("factory/.cache/"),
        "cache entry must be appended, got:\n{body}"
    );
}

#[test]
fn gitignore_is_created_when_absent() {
    let dir = scratch_dir("gitignore-create");
    let (_bin, path) = empty_path();
    assert!(!dir.join(".gitignore").exists());

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    let body = fs::read_to_string(dir.join(".gitignore")).unwrap();
    assert!(
        body.contains("factory/.cache/"),
        "fresh init must create .gitignore with the cache entry, got:\n{body}"
    );
}

#[test]
fn init_detects_node_in_svelte_convex_project() {
    let dir = scratch_dir("detect-node");
    for f in [
        "package.json",
        "svelte.config.js",
        "convex.json",
        "tsconfig.json",
    ] {
        fs::write(dir.join(f), "{}\n").unwrap();
    }
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains(
            "detected stack: node (package.json + svelte.config.js + convex.json + tsconfig.json)"
        ),
        "must report the detected stack with evidence, got:\n{text}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(
        body.contains("npm"),
        "svelte/convex project must get the node adapter"
    );
}

#[test]
fn init_prefers_strongest_manifest_in_polyglot_checkout() {
    let dir = scratch_dir("polyglot");
    fs::write(dir.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("detected stack: rust (Cargo.toml)"),
        "rust must win by precedence, got:\n{text}"
    );
    assert!(
        text.contains("also found node (package.json)"),
        "losing markers must be reported, got:\n{text}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(body.contains("cargo"), "winner adapter must be rust");
}

#[test]
fn explicit_stack_overrides_detection_without_commentary() {
    let dir = scratch_dir("explicit");
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["init", "--stack", "rust"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !text.contains("detected stack"),
        "explicit stacks need no detection report, got:\n{text}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(body.contains("cargo"), "explicit --stack rust must win");
}

#[test]
fn unknown_stack_seeds_generic_stub() {
    let dir = scratch_dir("unknown");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["init", "--stack", "cobol"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("generic stub"),
        "stub provenance must be announced, got:\n{text}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(
        body.contains("# STACK: cobol"),
        "stub must carry its stack marker, got:\n{body}"
    );
    assert!(body.contains("FACTORY-CHECK PASSED"));
}

#[test]
fn update_round_trips_custom_stack() {
    let dir = scratch_dir("roundtrip");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["init", "--stack", "cobol"]);
    cmd.assert().success();
    let before = fs::read(dir.join("scripts/factory-check")).unwrap();

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["update", "--json"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(&String::from_utf8(output.stdout).unwrap()).expect("JSON");
    assert_eq!(
        parsed.get("stack").and_then(|s| s.as_str()),
        Some("cobol"),
        "update must report the marked stack, got: {parsed}"
    );
    assert_eq!(
        fs::read(dir.join("scripts/factory-check")).unwrap(),
        before,
        "update must not clobber the installed stub"
    );
}

#[test]
fn json_init_carries_detection_evidence() {
    let dir = scratch_dir("jsonevidence");
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .args(["init", "--json"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(&String::from_utf8(output.stdout).unwrap()).expect("JSON");
    assert_eq!(
        parsed.get("stack").and_then(|s| s.as_str()),
        Some("node"),
        "JSON must carry the detected stack, got: {parsed}"
    );
    assert!(
        parsed
            .get("detected_from")
            .and_then(|s| s.as_str())
            .is_some_and(|e| e.contains("package.json")),
        "JSON must carry detection evidence, got: {parsed}"
    );

    let empty = scratch_dir("jsonempty");
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&empty)
        .env("PATH", &path)
        .args(["init", "--json"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(&String::from_utf8(output.stdout).unwrap()).expect("JSON");
    assert_eq!(
        parsed.get("stack").and_then(|s| s.as_str()),
        Some("generic"),
        "empty dir must report generic, got: {parsed}"
    );
}

// --- bounded guided mode (ticket #49, spec #45) -----------------------------
// Seams: the `factory init` CLI surface only — which adapter lands, which
// lines are reported, prompt/no-prompt behavior. Never adapter internals.
// Every test pins stdin (piped ⇒ non-terminal) and arms a timeout, so a
// regression that blocks on a prompt fails instead of hanging the suite.
// `FACTORY_FORCE_TTY` simulates a terminal for the prompting tests; the
// silent tests remove it so ambient env cannot flip them.

#[test]
fn interactive_piped_input_never_prompts_and_uses_default() {
    let dir = scratch_dir("guided-piped");
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env_remove("FACTORY_FORCE_TTY")
        .timeout(std::time::Duration::from_secs(10))
        .args(["init", "--interactive"])
        .write_stdin("");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("Select a stack"),
        "piped input must never see the stack prompt, got:\n{stderr}"
    );
    assert!(
        !stderr.contains("Where should skills"),
        "piped input must never see the skills prompt, got:\n{stderr}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(
        body.contains("npm"),
        "detection default (node) must win when piped"
    );
}

#[test]
fn interactive_json_never_prompts() {
    let dir = scratch_dir("guided-json");
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env("FACTORY_FORCE_TTY", "1")
        .timeout(std::time::Duration::from_secs(10))
        .args(["init", "--interactive", "--json"])
        .write_stdin("1\n1\n");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout must stay pure JSON");
    assert_eq!(
        parsed.get("stack").and_then(|s| s.as_str()),
        Some("node"),
        "JSON keeps the detected stack, got: {parsed}"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("Select a stack") && !stdout.contains("Select a stack"),
        "JSON mode must never prompt, stderr was:\n{stderr}"
    );
}

#[test]
fn interactive_flag_selects_stack_by_number() {
    let dir = scratch_dir("guided-pick");
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env("FACTORY_FORCE_TTY", "1")
        .timeout(std::time::Duration::from_secs(10))
        .args(["init", "--interactive"])
        .write_stdin("1\n1\n");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("Select a stack"),
        "flagged terminal run must ask the stack question, got:\n{text}"
    );
    assert!(
        text.contains("Where should skills"),
        "flagged terminal run must ask the skills question, got:\n{text}"
    );
    assert!(
        text.contains("selected stack: rust"),
        "choice 1 (rust) must be reported, got:\n{text}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(
        body.contains("cargo"),
        "choice 1 must install the rust adapter"
    );
}

#[test]
fn interactive_flag_empty_answer_keeps_detection_winner() {
    let dir = scratch_dir("guided-default");
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env("FACTORY_FORCE_TTY", "1")
        .timeout(std::time::Duration::from_secs(10))
        .args(["init", "--interactive"])
        .write_stdin("");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("selected stack: node"),
        "empty answer must keep the detected winner (node), got:\n{text}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(
        body.contains("npm"),
        "default must install the node adapter"
    );
}

#[test]
fn ambiguous_detection_prompts_without_flag_on_terminal() {
    let dir = scratch_dir("guided-auto");
    fs::write(dir.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env("FACTORY_FORCE_TTY", "1")
        .timeout(std::time::Duration::from_secs(10))
        .arg("init")
        .write_stdin("9\n");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("Select a stack"),
        "ambiguous detection on a terminal must prompt, stderr was:\n{stderr}"
    );
    assert!(
        !stderr.contains("Where should skills") && !stdout.contains("Where should skills"),
        "auto mode asks the stack only, got stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("selected stack: node"),
        "choice 9 (node) must win over the silent rust guess, got:\n{stdout}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(
        body.contains("npm"),
        "chosen stack must install the node adapter"
    );
}

#[test]
fn ambiguous_detection_stays_silent_when_piped() {
    let dir = scratch_dir("guided-silent");
    fs::write(dir.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env_remove("FACTORY_FORCE_TTY")
        .timeout(std::time::Duration::from_secs(10))
        .arg("init")
        .write_stdin("");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("Select a stack") && !stdout.contains("Select a stack"),
        "piped runs must never prompt, got stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("detected stack: rust (Cargo.toml)"),
        "precedence winner must be reported as before, got:\n{stdout}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(body.contains("cargo"), "silent run keeps the rust adapter");
}

#[test]
fn interactive_skills_choice_global_lands_under_home() {
    let dir = scratch_dir("guided-skills");
    let home = scratch_dir("guided-fakehome");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env("HOME", &home)
        .env("FACTORY_FORCE_TTY", "1")
        .timeout(std::time::Duration::from_secs(10))
        .args(["init", "--interactive"])
        .write_stdin("11\n2\n");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("skills location: global"),
        "skills answer must be reported, got:\n{text}"
    );
    assert!(
        home.join(".agents/skills/tdd/SKILL.md").is_file(),
        "choice 2 must install skills under $HOME"
    );
    assert!(
        !dir.join(".agents/skills").exists(),
        "project skills dir must stay absent on the global choice"
    );
}

#[test]
fn explicit_stack_skips_prompt_even_on_terminal() {
    let dir = scratch_dir("guided-explicit");
    fs::write(dir.join("package.json"), "{}\n").unwrap();
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir)
        .env("PATH", &path)
        .env("FACTORY_FORCE_TTY", "1")
        .timeout(std::time::Duration::from_secs(10))
        .args(["init", "--interactive", "--stack", "rust"])
        .write_stdin("9\n");
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("Select a stack") && !stdout.contains("Select a stack"),
        "explicit --stack always wins, no stack question, got stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let body = fs::read_to_string(dir.join("scripts/factory-check")).unwrap();
    assert!(body.contains("cargo"), "explicit rust must install rust");
}

/// Absolute path to a bash interpreter (the seeded adapters are bash
/// scripts, so `sh -n` would reject their `pipefail` prelude).
fn bash_bin() -> PathBuf {
    for p in ["/usr/bin/bash", "/bin/bash"] {
        if Path::new(p).is_file() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from("bash")
}

/// Ticket #50: each of the six new stacks seeds a first-class adapter
/// mentioning its toolchain's checks (never the generic stub).
#[test]
fn six_new_stacks_seed_first_class_adapters() {
    for (stack, markers) in [
        ("go", &["gofmt", "go vet", "go test"][..]),
        ("ruby", &["rubocop", "rspec"][..]),
        ("php", &["pint", "phpunit"][..]),
        ("java", &["mvn", "gradle"][..]),
        ("dotnet", &["dotnet format", "dotnet test"][..]),
        ("swift", &["swiftformat", "swift test"][..]),
    ] {
        let dir = scratch_dir(&format!("first-class-{stack}"));
        let (_bin, path) = empty_path();
        let mut cmd = Command::cargo_bin("factory").unwrap();
        cmd.current_dir(&dir)
            .env("PATH", &path)
            .args(["init", "--stack", stack]);
        cmd.assert().success();
        let body =
            fs::read_to_string(dir.join("scripts/factory-check")).expect("adapter installed");
        for m in markers {
            assert!(body.contains(m), "--stack {stack} adapter must mention {m}");
        }
        assert!(
            !body.contains("no first-class adapter"),
            "--stack {stack} must seed a first-class adapter, not the generic stub"
        );
    }
}

/// Ticket #50: every new adapter passes a shell syntax check and no-ops
/// cleanly (exit 0 + success marker) in an empty project with no
/// toolchains on PATH.
#[test]
fn six_new_adapters_pass_syntax_check_and_noop_when_empty() {
    for stack in ["go", "ruby", "php", "java", "dotnet", "swift"] {
        let dir = scratch_dir(&format!("noop-{stack}"));
        let (_bin, path) = empty_path();
        let mut cmd = Command::cargo_bin("factory").unwrap();
        cmd.current_dir(&dir)
            .env("PATH", &path)
            .args(["init", "--stack", stack]);
        cmd.assert().success();
        let adapter = dir.join("scripts/factory-check");
        let status = std::process::Command::new(bash_bin())
            .arg("-n")
            .arg(&adapter)
            .status()
            .expect("bash -n runs");
        assert!(
            status.success(),
            "--stack {stack} adapter must pass bash -n"
        );
        // Empty project, hermetic PATH: the no-op guard must fire before
        // any toolchain is touched.
        let out = std::process::Command::new(bash_bin())
            .arg(&adapter)
            .current_dir(&dir)
            .env("PATH", &path)
            .output()
            .expect("adapter runs");
        assert!(
            out.status.success(),
            "--stack {stack} adapter must no-op green in an empty project, stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("FACTORY-CHECK PASSED"),
            "--stack {stack} no-op must print the success marker"
        );
    }
}

/// Ticket #50: every new stack is selectable by explicit flag and
/// round-trips through refresh byte-for-byte.
#[test]
fn six_new_adapters_round_trip_through_refresh() {
    for stack in ["go", "ruby", "php", "java", "dotnet", "swift"] {
        let dir = scratch_dir(&format!("roundtrip-{stack}"));
        let (_bin, path) = empty_path();
        let mut cmd = Command::cargo_bin("factory").unwrap();
        cmd.current_dir(&dir)
            .env("PATH", &path)
            .args(["init", "--stack", stack]);
        cmd.assert().success();
        let before = fs::read(dir.join("scripts/factory-check")).unwrap();

        let mut cmd = Command::cargo_bin("factory").unwrap();
        cmd.current_dir(&dir)
            .env("PATH", &path)
            .args(["update", "--json"]);
        let output = cmd.output().unwrap();
        assert!(output.status.success());
        let parsed: serde_json::Value =
            serde_json::from_str(&String::from_utf8(output.stdout).unwrap()).expect("JSON");
        assert_eq!(
            parsed.get("stack").and_then(|s| s.as_str()),
            Some(stack),
            "update must report the seeded stack {stack}, got: {parsed}"
        );
        assert_eq!(
            fs::read(dir.join("scripts/factory-check")).unwrap(),
            before,
            "update must preserve the {stack} adapter byte-for-byte"
        );
    }
}

/// Ticket #50: the new adapters keep the uniform contract — strict
/// failure mode, format before lint/compile before test, and the success
/// marker printed only on the green path.
#[test]
fn six_new_adapters_follow_the_uniform_contract() {
    for stack in ["go", "ruby", "php", "java", "dotnet", "swift"] {
        let dir = scratch_dir(&format!("contract-{stack}"));
        let (_bin, path) = empty_path();
        let mut cmd = Command::cargo_bin("factory").unwrap();
        cmd.current_dir(&dir)
            .env("PATH", &path)
            .args(["init", "--stack", stack]);
        cmd.assert().success();
        let body =
            fs::read_to_string(dir.join("scripts/factory-check")).expect("adapter installed");
        assert!(
            body.contains("set -euo pipefail"),
            "--stack {stack} adapter must fail fast (set -euo pipefail)"
        );
        // Format, then lint/compile, then test: stage keywords in order.
        let fmt = body.find("format").expect("format stage");
        let lint = body
            .find("vet")
            .or_else(|| body.find("lint"))
            .or_else(|| body.find("compile"))
            .or_else(|| body.find("build"))
            .expect("lint/compile stage");
        let test = body.rfind("==> ").expect("test stage echo");
        assert!(
            fmt < lint,
            "--stack {stack} adapter must run format before lint/compile"
        );
        assert!(
            lint < test,
            "--stack {stack} adapter must run lint/compile before test"
        );
        assert!(
            body.trim_end().ends_with("echo \"FACTORY-CHECK PASSED\""),
            "--stack {stack} adapter must print the success marker last (green path only)"
        );
    }
}

/// Serializes the agent-template tests: they share one pinned XDG dir,
/// so install-assertions and customize-and-restore must not interleave.
static AGENT_TEMPLATES_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// AC (ticket #124): init installs the implementer + reviewer role templates
/// where `hc` resolves them, with the command and reporting contract.
#[test]
fn init_installs_agent_role_templates() {
    let _guard = AGENT_TEMPLATES_LOCK.lock().unwrap();
    let dir = scratch_dir("agent-templates");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    let xdg = std::env::var("XDG_CONFIG_HOME").expect("XDG pinned by scratch_dir");
    for name in ["implementer.md", "reviewer.md"] {
        let f = PathBuf::from(&xdg).join("herdr-core/templates").join(name);
        let body = fs::read_to_string(&f).unwrap_or_else(|_| panic!("missing template {name}"));
        assert!(
            body.contains("command: pi"),
            "{name} must name the runner command"
        );
        assert!(
            body.contains("hc send $HC_TERMINAL_ID"),
            "{name} must carry the report-back contract"
        );
    }
    let reviewer =
        fs::read_to_string(PathBuf::from(&xdg).join("herdr-core/templates/reviewer.md")).unwrap();
    assert!(
        reviewer.to_lowercase().contains("do not edit"),
        "reviewer must be read-only scoped"
    );
}

/// AC: rerun keeps customized templates byte-identical (never overwrites).
/// Serialized with the install-test above; restores the template after.
#[test]
fn init_never_clobbers_customized_agent_templates() {
    let _guard = AGENT_TEMPLATES_LOCK.lock().unwrap();
    let dir = scratch_dir("agent-templates-keep");
    let (_bin, path) = empty_path();
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert().success();

    let xdg = PathBuf::from(std::env::var("XDG_CONFIG_HOME").expect("XDG pinned"));
    let reviewer = xdg.join("herdr-core/templates/reviewer.md");
    let shipped = fs::read(&reviewer).expect("reviewer seeded by earlier init");
    fs::write(&reviewer, "customized by human\n").unwrap();

    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("init");
    cmd.assert()
        .success()
        .stdout(predicates::str::contains("keep:"));
    assert_eq!(
        fs::read_to_string(&reviewer).unwrap(),
        "customized by human\n",
        "customized template must survive re-init"
    );

    // update also refreshes without clobbering.
    let mut cmd = Command::cargo_bin("factory").unwrap();
    cmd.current_dir(&dir).env("PATH", &path).arg("update");
    cmd.assert().success();
    assert_eq!(
        fs::read_to_string(&reviewer).unwrap(),
        "customized by human\n",
        "customized template must survive update"
    );
    // Restore for the shared XDG dir, then done.
    fs::write(&reviewer, &shipped).unwrap();
}

// First-run experience: a freshly initialised project answers `status`
// (no "cannot read ledger" dead end) and init never touches a real ledger.
#[test]
fn fresh_init_leaves_status_working() {
    let dir = scratch_dir("first-run");
    let (_bin, path) = empty_path();
    Command::cargo_bin("factory")
        .unwrap()
        .current_dir(&dir)
        .env("PATH", &path)
        .env_remove("FACTORY_STATE_DIR")
        .arg("init")
        .assert()
        .success()
        .stdout(predicates::str::contains("dispatch.json"));
    assert!(dir.join("factory/.state/dispatch.json").is_file());
    Command::cargo_bin("factory")
        .unwrap()
        .current_dir(&dir)
        .env("PATH", &path)
        .env_remove("FACTORY_STATE_DIR")
        .arg("status")
        .assert()
        .success();
}

#[test]
fn init_never_overwrites_an_existing_ledger() {
    let dir = scratch_dir("keep-ledger");
    let (_bin, path) = empty_path();
    fs::create_dir_all(dir.join("factory/.state")).unwrap();
    let ledger = r#"{"attempts":[]} "#;
    fs::write(dir.join("factory/.state/dispatch.json"), ledger).unwrap();
    Command::cargo_bin("factory")
        .unwrap()
        .current_dir(&dir)
        .env("PATH", &path)
        .env_remove("FACTORY_STATE_DIR")
        .arg("init")
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(dir.join("factory/.state/dispatch.json")).unwrap(),
        ledger
    );
}
