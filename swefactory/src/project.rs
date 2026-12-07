//! Project switcher, `hc` core probes, telemetry, and `factory start`.

use super::*;

/// Project switcher (ticket #140, spec #135): list local repos under
/// `root` containing factory project files (same presence rule as
/// `status`: every STATUS_PROJECT_FILES entry is a file). Sorted by
/// name; selection scopes board/agents/detail in the client.
pub fn list_factory_projects(root: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        if STATUS_PROJECT_FILES.iter().all(|rel| p.join(rel).is_file()) {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                out.push(name.to_string());
            }
        }
    }
    out.sort();
    out
}

/// Usability of the hc core sidecar (ticket #140): `usable` when `hc`
/// answers `--version`, `missing` when no binary responds, and
/// `guided-upgrade` when a binary exists but does not answer (stale or
/// incompatible core gets a guided upgrade, mirroring the herdr-app
/// installer flow). Linux + macOS ARM installers ship or bootstrap hc.
pub fn hc_core_usability() -> &'static str {
    let hc = hc_bin();
    match probe_stdout(&hc, &["--version"]) {
        Some(_) => "usable",
        None => {
            if tool_present(&hc) || std::path::Path::new(&hc).exists() {
                "guided-upgrade"
            } else {
                "missing"
            }
        }
    }
}

/// Machine-readable core status over the `hc_bin` seam.
pub fn hc_core_status() -> serde_json::Value {
    let usability = hc_core_usability();
    let version = probe_stdout(&hc_bin(), &["--version"])
        .map(|v| v.lines().next().unwrap_or("").to_string())
        .map(serde_json::Value::String)
        .unwrap_or(serde_json::Value::Null);
    serde_json::json!({
        "bin": hc_bin(),
        "usability": usability,
        "version": version,
        "guided_upgrade": usability == "guided-upgrade",
    })
}

/// Background-update contract (ticket #140): the client downloads in
/// the background and takes over on restart; terminals survive because
/// they live in the hc core, which the client never owns.
pub fn background_update_policy() -> serde_json::Value {
    serde_json::json!({
        "download": "background",
        "takeover": "on-restart",
        "terminals_survive": true,
        "terminal_owner": "hc-core",
    })
}

/// Telemetry opt-out file: <state>/telemetry-opt-out (state root honours
/// FACTORY_STATE_DIR via dispatch_state_dir; project-local default is
/// factory/.cache/telemetry-opt-out for the CLI surface).
pub(crate) fn telemetry_opt_out_file() -> PathBuf {
    let dir = std::env::var_os("FACTORY_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("factory")
                .join(".cache")
        });
    dir.join("telemetry-opt-out")
}

/// Usage telemetry (ticket #140): on by default in releases; opt out
/// via the Settings Privacy opt-out file or FACTORY_TELEMETRY=0.
pub fn telemetry_enabled() -> bool {
    if let Ok(v) = std::env::var("FACTORY_TELEMETRY") {
        if v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off") {
            return false;
        }
    }
    !telemetry_opt_out_file().is_file()
}

/// Write (opt_out=true) or remove (opt_out=false) the opt-out file.
pub fn set_telemetry_opt_out(opt_out: bool) -> bool {
    let f = telemetry_opt_out_file();
    if opt_out {
        if let Some(parent) = f.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&f, "opt-out\n").is_ok()
    } else {
        if f.is_file() {
            std::fs::remove_file(&f).is_ok()
        } else {
            true
        }
    }
}

/// Auth reuse (ticket #140, spec decision): the client reuses `gh` auth
/// tokens + SSH config; no separate credential store.
pub fn client_auth_reuse() -> serde_json::Value {
    serde_json::json!({
        "gh_auth_token": "reuse",
        "ssh_config": "reuse",
        "credential_store": "none",
    })
}

pub fn cmd_projects(json: bool, root: Option<&std::path::Path>) -> i32 {
    let scan = root
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let projects = list_factory_projects(&scan);
    if json {
        println!(
            "{}",
            serde_json::json!({ "root": scan.to_string_lossy(), "projects": projects })
        );
        return 0;
    }
    if projects.is_empty() {
        println!("no factory projects under {}", scan.display());
    } else {
        for p in &projects {
            println!("{p}");
        }
    }
    0
}

pub fn cmd_telemetry(json: bool, opt_out: bool, opt_in: bool) -> i32 {
    if opt_out && opt_in {
        eprintln!("cannot pass both --opt-out and --opt-in");
        return 1;
    }
    if opt_out {
        set_telemetry_opt_out(true);
    } else if opt_in {
        set_telemetry_opt_out(false);
    }
    let enabled = telemetry_enabled();
    if json {
        println!(
            "{}",
            serde_json::json!({"enabled": enabled, "opt_out_file": telemetry_opt_out_file().to_string_lossy()})
        );
        return 0;
    }
    println!(
        "telemetry {}",
        if enabled {
            "enabled"
        } else {
            "disabled (opt-out)"
        }
    );
    0
}

#[derive(Serialize)]
pub(crate) struct StartOutput {
    pub(crate) ticket: u64,
    pub(crate) branch: String,
    pub(crate) worktree: String,
    pub(crate) brief: String,
    pub(crate) base: String,
}

pub fn cmd_start(ticket: &str, worktree_override: Option<&PathBuf>, json: bool) -> i32 {
    let view = match run_gh_output(&["issue", "view", ticket, "--json", "number,title,body"]) {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(out) => {
            eprintln!(
                "factory start: gh issue view {ticket} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            return 1;
        }
        Err(e) => {
            eprintln!("factory start: {e}");
            return 1;
        }
    };
    let info: serde_json::Value = match serde_json::from_str(&view) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("factory start: cannot parse gh issue view output: {e}");
            return 1;
        }
    };
    let number = info.get("number").and_then(|n| n.as_u64()).unwrap_or(0);
    let title = info.get("title").and_then(|t| t.as_str()).unwrap_or("");
    let body = info.get("body").and_then(|b| b.as_str()).unwrap_or("");
    let slug = slugify(title);
    let slug = if slug.is_empty() {
        format!("ticket-{number}")
    } else {
        slug
    };
    let branch = format!("factory/T{number}-{slug}");
    let base = run_git(&["rev-parse", "origin/dev"], None)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            run_git(&["rev-parse", "HEAD"], None)
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "HEAD".to_string());
    let worktree = match worktree_override {
        Some(dir) => dir.clone(),
        None => {
            let repo = std::env::current_dir()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "repo".to_string());
            PathBuf::from(format!("../{repo}-T{number}"))
        }
    };
    if let Some(parent) = worktree.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!(
                    "factory start: cannot create worktree parent {}: {e}",
                    parent.display()
                );
                return 1;
            }
        }
    }
    match run_git(
        &[
            "worktree",
            "add",
            &worktree.to_string_lossy(),
            "-b",
            &branch,
            &base,
        ],
        None,
    ) {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            eprintln!(
                "factory start: git worktree add failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            return 1;
        }
        Err(e) => {
            eprintln!("factory start: {e}");
            return 1;
        }
    }
    let brief_path = worktree.join(".factory-brief.md");
    let brief = format!("Ticket issue: #{number}\nBranch: {branch} (base {base})\n\n{body}\n");
    if let Err(e) = std::fs::write(&brief_path, &brief) {
        eprintln!("factory start: cannot write {}: {e}", brief_path.display());
        return 1;
    }
    // Parity with bash: when the build prompt exists, compose .factory-prompt.md.
    // The template interpolates through PromptArgs (ticket #106); the brief
    // body stays verbatim. Head and freeze are unknown before dispatch, so
    // referencing them here fails fast naming the key.
    let build_prompt = PathBuf::from(".pi/prompts/build.md");
    if build_prompt.is_file() {
        if let Ok(prefix) = std::fs::read_to_string(&build_prompt) {
            let start_args = PromptArgs::new(Some(base.clone()), None, None);
            match compose_prompt_template(&prefix, &start_args) {
                Ok(composed) => {
                    let _ = std::fs::write(
                        worktree.join(".factory-prompt.md"),
                        format!("{composed}{brief}"),
                    );
                }
                Err(e) => {
                    eprintln!("factory start: prompt template: {e}");
                    return 1;
                }
            }
        }
    }
    if json {
        let out = StartOutput {
            ticket: number,
            branch: branch.clone(),
            worktree: worktree.to_string_lossy().into_owned(),
            brief: brief_path.to_string_lossy().into_owned(),
            base: base.clone(),
        };
        println!(
            "{}",
            serde_json::to_string(&out).expect("start JSON serialization")
        );
    } else {
        println!(
            "worktree: {} | branch: {branch} | brief: {}",
            worktree.to_string_lossy(),
            brief_path.to_string_lossy()
        );
    }
    0
}
