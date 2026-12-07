//! `factory doctor` and `doctor --fix`: prerequisite probes and safe local repair.

use super::*;

// ---------------------------------------------------------------------------
// DOCTOR (ticket #18: diagnose — checks + report + JSON)
//
// Pre-flight check over the catalogue in DOCTOR_ORDER. Every probe reads
// the real environment through the existing shell-out seams (gh via dgh
// with its mise-noise filtering, git/pi binaries, adapter discovery,
// state dir, PATH toolchain) — no API client, no new seam. Doctor is
// read-only: it never writes files, issues, pushes, or starts auth flows;
// failures carry the exact fix command instead. `--fix` (ticket #19, safe
// local repair) applies doctor_fix() first, then reports with the same
// doctor_checks() — so a green post-repair report means the same thing as
// a green plain report. The catalogue lives in this one module
// so later tickets (daemon supervision, policy files) extend DOCTOR_ORDER
// without touching the runner.
// ---------------------------------------------------------------------------

/// Catalogue order. Stable machine names; automation may allowlist them.
pub(crate) const DOCTOR_ORDER: &[&str] = &[
    "gh-installed",
    "gh-auth",
    "gh-repo-access",
    "git-identity",
    "state-dirs",
    "adapter-present",
    "adapter-executable",
    "toolchain",
    "model-runner",
    "agent-runtime",
];

#[derive(Serialize, Clone)]
pub struct DoctorCheck {
    pub(crate) name: &'static str,
    pub(crate) ok: bool,
    pub(crate) detail: String,
    pub(crate) hint: String,
}

#[derive(Serialize)]
pub(crate) struct DoctorOutput {
    pub(crate) ok: bool,
    pub(crate) checks: Vec<DoctorCheck>,
    /// Repairs applied by `--fix`, in the order applied. Always present;
    /// empty without `--fix` or when a `--fix` run had nothing to repair.
    pub(crate) fixed: Vec<String>,
}

// ---------------------------------------------------------------------------
// DOCTOR --fix (ticket #19: safe local repair)
//
// Repairs FIRST, then probes with the same doctor_checks() the read-only
// path uses — so a green post-repair report means the same thing as a
// green plain report. Only safe local state is ever touched:
//   R1 dirs: create a missing state dir; restore the write bit when the
//      readonly bit is set. A path blocked by a non-dir file is left
//      failing with its hint — never delete or move user data.
//   R2 worktree metadata: `git worktree prune -n` (dry run) detects stale
//      entries; only when its stdout is non-empty does the real `git
//      worktree prune` run. Local git metadata only — never fetch, push,
//      remotes, branches, or commits.
//   R3 project files: re-seed missing files through init's own seeding
//      path (seed_project_local, default rust stack, never overwrites),
//      plus chmod +x when the discovered adapter exists but is not
//      executable — exactly the hint's own command.
// No new `gh` calls happen here (probes already ran or will run around
// the repairs): no issues, no labels, no auth flows. No toolchain
// installers, ever — those stay report + hint only.
// ---------------------------------------------------------------------------

// Stack re-seed for repair comes from project detection (same as init).
// `--fix` takes no --stack flag (spec: `doctor [--fix] [--json]`).

pub fn doctor_fix() -> Vec<String> {
    let mut fixed = Vec::new();

    // R1: state + cache dirs (create when missing; restore the write bit
    // when the readonly bit is set). A path blocked by a non-dir file is
    // left failing with its hint — never delete or move user data.
    let state = dispatch_state_dir();
    let cache = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("factory")
        .join(".cache");
    for dir in [&state, &cache] {
        match std::fs::metadata(dir) {
            Err(_) => {
                if std::fs::create_dir_all(dir).is_ok() {
                    fixed.push(format!("state-dirs: created {}", dir.display()));
                }
            }
            Ok(m) if m.is_dir() && m.permissions().readonly() => {
                // Restore owner write without widening to world-writable.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = m.permissions().mode() | 0o200;
                    if std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).is_ok()
                    {
                        fixed.push(format!("state-dirs: made writable {}", dir.display()));
                    }
                }
                #[cfg(not(unix))]
                {
                    let mut perms = m.permissions();
                    perms.set_readonly(false);
                    if std::fs::set_permissions(dir, perms).is_ok() {
                        fixed.push(format!("state-dirs: made writable {}", dir.display()));
                    }
                }
            }
            Ok(_) => {}
        }
    }

    // R2: stale worktree metadata (detect via dry run, repair only on signal).
    // The repair entry reflects the real prune call: a failed prune is
    // surfaced, never claimed as done.
    if let Some(dry) = probe_stdout(&git_bin(), &["worktree", "prune", "-n"]) {
        if !dry.is_empty() {
            let first = dry.lines().next().unwrap_or("stale entries");
            match probe_stdout(&git_bin(), &["worktree", "prune"]) {
                Some(_) => fixed.push(format!("worktree-metadata: pruned ({first})")),
                None => fixed.push(
                    "worktree-metadata: prune failed — retry: git worktree prune".to_string(),
                ),
            }
        }
    }

    // R3: missing project files through init's own seeding path.
    let dest = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut ins = Installer {
        dest: dest.clone(),
        installed: Vec::new(),
        kept: Vec::new(),
        warnings: Vec::new(),
        json: true, // quiet: repairs are reported by doctor, not init chatter
    };
    let detected = detect_project_stack(&dest);
    seed_project_local(
        &mut ins,
        &detected.stack,
        "doctor",
        &dest.join(".agents/skills"),
        false,
    );
    for rel in &ins.installed {
        fixed.push(format!("project-files: re-seeded {rel}"));
    }

    // R3b: existing-but-not-executable adapter (fresh seeds are already 755).
    if let Some(p) = doctor_adapter() {
        if p.is_file() && !path_is_executable(&p) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).is_ok() {
                    fixed.push(format!("adapter-executable: chmod +x {}", p.display()));
                }
            }
        }
    }

    fixed
}

pub(crate) fn doctor_pass(name: &'static str, detail: String) -> DoctorCheck {
    DoctorCheck {
        name,
        ok: true,
        detail,
        hint: String::new(),
    }
}

pub(crate) fn doctor_fail(name: &'static str, detail: String, hint: String) -> DoctorCheck {
    DoctorCheck {
        name,
        ok: false,
        detail,
        hint,
    }
}

/// Run `program args`, returning trimmed stdout on exit 0, None otherwise
/// (including spawn failure, e.g. binary missing from PATH).
pub(crate) fn probe_stdout(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Resolve the check adapter exactly as the `check` runner does.
pub(crate) fn doctor_adapter() -> Option<PathBuf> {
    std::env::var_os("FACTORY_CHECK_ADAPTER")
        .map(PathBuf::from)
        .or_else(discover_adapter)
}

#[cfg(unix)]
pub(crate) fn path_is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
pub(crate) fn path_is_executable(path: &Path) -> bool {
    path.is_file()
}

pub fn doctor_checks() -> Vec<DoctorCheck> {
    let mut checks = Vec::with_capacity(DOCTOR_ORDER.len());

    // gh-installed: the gh shell-out seam must answer (via dgh, which
    // filters version-manager noise like the rest of the gh call sites).
    let gh_version = dgh(&["--version"]).ok();
    checks.push(match gh_version {
        Some(v) => doctor_pass(
            "gh-installed",
            format!(
                "GitHub CLI found ({}).",
                v.split('\n').next().unwrap_or("gh")
            ),
        ),
        None => doctor_fail(
            "gh-installed",
            format!("GitHub CLI not found (looked for `{}` on PATH).", gh_bin()),
            "Install the GitHub CLI: https://cli.github.com — then re-run: factory doctor"
                .to_string(),
        ),
    });

    // gh-auth: login must be live.
    let auth = dgh(&["auth", "status"]).ok();
    checks.push(match auth {
        Some(_) => doctor_pass(
            "gh-auth",
            "GitHub login works — gh commands can authenticate.".to_string(),
        ),
        None => doctor_fail(
            "gh-auth",
            "GitHub login is missing or expired — gh cannot authenticate.".to_string(),
            "Run: gh auth login — then re-run: factory doctor".to_string(),
        ),
    });

    // gh-repo-access: the current repo must be readable via gh.
    let repo = dgh(&["repo", "view", "--json", "nameWithOwner"]).ok();
    checks.push(match repo {
        Some(v) => doctor_pass(
            "gh-repo-access",
            format!(
                "Can read this repo through gh ({}).",
                serde_json::from_str::<serde_json::Value>(&v)
                    .ok()
                    .and_then(|j| j
                        .get("nameWithOwner")
                        .and_then(|n| n.as_str())
                        .map(|s| s.to_string()))
                    .unwrap_or_else(|| "repo view works".to_string())
            ),
        ),
        // A brand-new local project has no remote yet: that is setup, not
        // breakage. Only a repo that HAS a remote gh cannot read is a failure.
        None if probe_stdout(&git_bin(), &["remote"]).is_some_and(|r| r.trim().is_empty()) => {
            doctor_pass(
                "gh-repo-access",
                "No GitHub remote yet — fine for a local-only start. Dispatch and issue commands need one: run `gh repo create --source . --private --push` when you are ready.".to_string(),
            )
        }
        None => doctor_fail(
            "gh-repo-access",
            "Cannot read this repo through gh — wrong directory, no access, or login expired."
                .to_string(),
            "Run: gh repo view — to see the cause; for access ask a maintainer, for login run: gh auth login".to_string(),
        ),
    });

    // git-identity: dispatcher commits need name + email.
    let name = probe_stdout(&git_bin(), &["config", "user.name"]).unwrap_or_default();
    let email = probe_stdout(&git_bin(), &["config", "user.email"]).unwrap_or_default();
    checks.push(if !name.is_empty() && !email.is_empty() {
        doctor_pass(
            "git-identity",
            format!("Git identity is set ({name} <{email}>)."),
        )
    } else {
        doctor_fail(
            "git-identity",
            "Git name/email is not configured — dispatcher commits would fail.".to_string(),
            "Run: git config --global user.name \"Your Name\" && git config --global user.email \"you@example.com\""
                .to_string(),
        )
    });

    // state-dirs: state + cache dirs must exist, be dirs, and be writable;
    // worktree metadata must be consistent (no stale entries). Read-only
    // probe: existence + dir + permission bits + prune dry-run, never creates.
    let state = dispatch_state_dir();
    let cache = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("factory")
        .join(".cache");
    let mut dir_problems: Vec<(String, String)> = Vec::new();
    for (label, dir) in [("State", &state), ("Cache", &cache)] {
        match std::fs::metadata(dir) {
            Ok(m) if !m.is_dir() => dir_problems.push((
                format!(
                    "{label} path {} exists but is not a directory.",
                    dir.display()
                ),
                format!(
                    "Run: mv {} {}.bak && mkdir -p {}",
                    dir.display(),
                    dir.display(),
                    dir.display()
                ),
            )),
            Ok(m) if m.permissions().readonly() => dir_problems.push((
                format!("{label} directory {} is not writable.", dir.display()),
                format!("Run: chmod u+rwX {}", dir.display()),
            )),
            Ok(_) => {}
            Err(_) => dir_problems.push((
                format!("{label} directory {} does not exist yet.", dir.display()),
                format!("Run: mkdir -p {}", dir.display()),
            )),
        }
    }
    match probe_stdout(&git_bin(), &["worktree", "prune", "-n"]) {
        Some(dry) if !dry.is_empty() => dir_problems.push((
            format!(
                "Stale worktree metadata: {}.",
                dry.lines().next().unwrap_or("stale entries")
            ),
            "Run: git worktree prune — to clear stale entries (or: factory doctor --fix)"
                .to_string(),
        )),
        Some(_) => {}
        None => dir_problems.push((
            "Worktree metadata could not be verified (git worktree prune -n failed).".to_string(),
            "Run: git worktree prune -n — to see the cause".to_string(),
        )),
    }
    checks.push(if dir_problems.is_empty() {
        doctor_pass(
            "state-dirs",
            format!(
                "State directory {} and cache directory {} exist and are writable; worktree metadata is consistent.",
                state.display(),
                cache.display()
            ),
        )
    } else {
        let detail = dir_problems
            .iter()
            .map(|(d, _)| d.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let hint = dir_problems
            .iter()
            .map(|(_, h)| h.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        doctor_fail("state-dirs", detail, hint)
    });

    // adapter-present: discovered exactly as the `check` runner discovers it.
    let adapter = doctor_adapter();
    checks.push(match &adapter {
        Some(p) if p.is_file() => doctor_pass(
            "adapter-present",
            format!("Check adapter found at {}.", p.display()),
        ),
        Some(p) => doctor_fail(
            "adapter-present",
            format!("Check adapter path {} does not exist.", p.display()),
            "Run: factory init --stack rust — to re-seed scripts/factory-check".to_string(),
        ),
        None => doctor_fail(
            "adapter-present",
            "No check adapter found — verification has nothing to run.".to_string(),
            "Run: factory init --stack rust — to seed scripts/factory-check (or set FACTORY_CHECK_ADAPTER)".to_string(),
        ),
    });

    // adapter-executable: the adapter must run.
    checks.push(match &adapter {
        Some(p) if p.is_file() && path_is_executable(p) => doctor_pass(
            "adapter-executable",
            format!("Check adapter {} is executable.", p.display()),
        ),
        Some(p) if p.is_file() => doctor_fail(
            "adapter-executable",
            format!("Check adapter {} is not executable.", p.display()),
            format!("Run: chmod +x {}", p.display()),
        ),
        _ => doctor_fail(
            "adapter-executable",
            "No check adapter to execute.".to_string(),
            "Run: factory init --stack rust — to seed scripts/factory-check".to_string(),
        ),
    });

    // toolchain: the rust adapter's toolchain must answer via PATH.
    let cargo = probe_stdout("cargo", &["--version"]);
    let rustc = probe_stdout("rustc", &["--version"]);
    checks.push(match (cargo, rustc) {
        (Some(c), Some(r)) => doctor_pass(
            "toolchain",
            format!("Rust toolchain answers ({c}; {r})."),
        ),
        (Some(c), None) => doctor_fail(
            "toolchain",
            format!("cargo answers ({c}) but rustc does not — toolchain incomplete."),
            "Install Rust via: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh — then re-run: factory doctor".to_string(),
        ),
        _ => doctor_fail(
            "toolchain",
            "Rust toolchain (cargo) not found on PATH — checks would fail after model spend."
                .to_string(),
            "Install Rust via: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh — then re-run: factory doctor".to_string(),
        ),
    });

    // model-runner: the configured runner binary must respond.
    let runner =
        probe_stdout(&pi_bin(), &["--version"]).or_else(|| probe_stdout(&pi_bin(), &["--help"]));
    checks.push(match runner {
        Some(v) => doctor_pass(
            "model-runner",
            format!(
                "Model runner answers ({}).",
                v.split('\n').next().unwrap_or(&pi_bin())
            ),
        ),
        None => doctor_fail(
            "model-runner",
            format!(
                "Model runner `{}` does not respond — implement/review steps cannot run.",
                pi_bin()
            ),
            "Install the runner on PATH as `pi` (or point FACTORY_PI_BIN at it) — then re-run: factory doctor".to_string(),
        ),
    });

    // agent-runtime: the hc sidecar must answer. Reports the version and
    // the session this process would use, so a daemon/UI/CLI session
    // mismatch is visible instead of silent (different sessions see
    // different terminal worlds). Read-only: `hc --version` only.
    let hc_version = probe_stdout(&hc_bin(), &["--version"]);
    let hc_session = std::env::var("HC_SESSION").unwrap_or_else(|_| "(default)".to_string());
    checks.push(match hc_version {
        Some(v) => doctor_pass(
            "agent-runtime",
            format!(
                "Agent runtime answers ({}; session {}).",
                v.split('\n').next().unwrap_or(&hc_bin()),
                hc_session
            ),
        ),
        // #143: `hc` is optional. Default dispatch is the one-shot subprocess
        // path and never touches it; only `--persistent-terminal` needs it, and
        // that flag still fails loudly when `hc` is missing.
        None => doctor_pass(
            "agent-runtime",
            format!(
                "Optional agent runtime `{}` not found \u{2014} persistent terminals (`dispatch once --persistent-terminal`, live peeks) are unavailable; normal dispatch is unaffected. To enable them install herdr-core (https://herdr.dev/core) as `hc` (or point FACTORY_HC_BIN at it) and agree on one HC_SESSION for daemon, UI, and CLI.",
                hc_bin()
            ),
        ),
    });

    debug_assert_eq!(
        checks.iter().map(|c| c.name).collect::<Vec<_>>(),
        DOCTOR_ORDER,
        "doctor catalogue drifted from DOCTOR_ORDER"
    );
    checks
}

/// Sidecar contract (ticket #123): herdr-core (`hc`) owns terminal
/// liveness — persistent terminals, delegation, waits, remote machines.
/// The factory owns audit and product decisions — the dispatch ledger,
/// spec freeze hashes, train membership, land. Doctor only probes that
/// the sidecar answers and reports which session this process would use
/// (`HC_SESSION`, else the core default): daemon, UI server, and CLI
/// must agree on it or they see different terminal worlds.
///
/// Exit 0 iff every check passes, else 1 — the green/red answer.
/// With `fix`, safe local repairs apply first and both the human report
/// and JSON list them under `fixed:` / `fixed`.
pub fn cmd_doctor(json: bool, fix: bool) -> i32 {
    let fixed = if fix { doctor_fix() } else { Vec::new() };
    let checks = doctor_checks();
    let ok = checks.iter().all(|c| c.ok);
    if json {
        println!(
            "{}",
            serde_json::to_string(&DoctorOutput { ok, checks, fixed })
                .expect("doctor JSON serialization")
        );
    } else {
        if fix {
            println!("== factory doctor --fix ==");
            if fixed.is_empty() {
                if ok {
                    println!("fix: nothing to repair — already green");
                } else {
                    println!("fix: nothing safe to repair automatically");
                }
            } else {
                for f in &fixed {
                    println!("fixed: {f}");
                }
            }
        } else {
            println!("== factory doctor ==");
        }
        for c in &checks {
            if c.ok {
                println!("[ok] {}: {}", c.name, c.detail);
            } else {
                println!("[FAIL] {}: {}", c.name, c.detail);
                println!("       fix: {}", c.hint);
            }
        }
        if ok {
            println!("doctor: ready — all {} checks pass", checks.len());
        } else {
            let failing: Vec<&str> = checks.iter().filter(|c| !c.ok).map(|c| c.name).collect();
            println!(
                "doctor: blocked — {} of {} checks failing ({}) — apply the fix commands above, then re-run: factory doctor",
                failing.len(),
                checks.len(),
                failing.join(", ")
            );
        }
    }
    i32::from(!ok)
}
