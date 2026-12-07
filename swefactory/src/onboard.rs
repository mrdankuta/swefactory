//! `factory onboard`: the guided front door (install check, auth tour, repo, idea, draft-approve).

use super::*;

// ---------------------------------------------------------------------------
// ONBOARD (ticket #42, spec #41 backbone: install check, auth tour, repo)
//
// `factory onboard [--plain] [--repo NAME] [--new NAME]
// [--visibility private|public] [--idea TEXT]` walks Bea from zero to a
// ready repo. Each step is a function returning the next step; progress
// persists to `<state>/onboard.json` so a rerun resumes where the last run
// stopped and never duplicates created resources (the `gh repo create`
// call is skipped when the state already records `created: true` for the
// same name).
//
// Seams reused, never reinvented: `gh` through `dgh` (FACTORY_GH_BIN-
// overridable, like every other call site), state through
// `dispatch_state_dir` (FACTORY_STATE_DIR-overridable). No custom OAuth,
// no held secrets: auth is the guided `gh` inheritance the spec locks in
// (detect, install hint, browser device-flow tour, verify with an API
// call). Fresh repos are private by default and get the identity-only
// seed (name README, idea file, ignore file, first commit) — never sample
// code. `--plain` covers every step: the `/onboard` screen is primary
// (ticket #43) and carries the same facts as the plain transcript.
// ---------------------------------------------------------------------------

/// Fixed bytes of the identity-only seed README (`{name}` substituted).
/// Byte-checked by `cli_onboard.rs`: change these bytes and the test must
/// change with them (the spec locks identity-only scope).
pub fn onboard_readme_text(name: &str) -> String {
    format!("# {name}\n\nBuilt with the factory.\n")
}

/// Fixed bytes of the identity-only seed ignore file.
pub fn onboard_gitignore_text() -> &'static str {
    "target/\nfactory/.state/\n.DS_Store\n"
}

/// Default idea text when Bea has not described hers yet (stored verbatim
/// once given via `--idea` / FACTORY_ONBOARD_IDEA).
pub fn onboard_default_idea() -> &'static str {
    "My factory idea.\n"
}

/// Resumable onboarding progress. `steps` holds the visited step names in
/// order (`install`, `auth`, `repo`, `idea`, `draft`, `approve`, `ready`);
/// `created` is true only after a successful `gh repo create` for `repo`,
/// so resumes skip the create. `idea` is her telling verbatim;
/// `draft_version` counts the approve-loop rounds (v1 kept when v2
/// lands); `approved_version` + `draft_hash` freeze what she approved
/// (freeze lineage starts here, per the spec). New fields carry
/// `#[serde(default)]` so pre-loop state files still parse.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct OnboardState {
    pub install_ok: bool,
    pub auth: String,
    pub repo: String,
    pub visibility: String,
    pub created: bool,
    pub seeded: bool,
    pub steps: Vec<String>,
    #[serde(default)]
    pub idea: String,
    #[serde(default)]
    pub draft_version: u64,
    #[serde(default)]
    pub approved_version: u64,
    #[serde(default)]
    pub draft_hash: String,
    #[serde(default)]
    pub changes: Vec<String>,
}

impl Default for OnboardState {
    fn default() -> Self {
        Self {
            install_ok: false,
            auth: String::new(),
            repo: String::new(),
            visibility: "private".to_string(),
            created: false,
            seeded: false,
            steps: Vec::new(),
            idea: String::new(),
            draft_version: 0,
            approved_version: 0,
            draft_hash: String::new(),
            changes: Vec::new(),
        }
    }
}

/// CLI-supplied onboarding choices (flags win over FACTORY_ONBOARD_* env).
#[derive(Debug, Clone, Default)]
pub struct OnboardOpts {
    pub plain: bool,
    pub repo: Option<String>,
    pub new: Option<String>,
    pub visibility: Option<String>,
    pub idea: Option<String>,
    pub approve: bool,
    pub change: Option<String>,
}

pub(crate) fn onboard_state_path(state: &std::path::Path) -> PathBuf {
    state.join("onboard.json")
}

pub(crate) fn onboard_load(state: &std::path::Path) -> OnboardState {
    std::fs::read_to_string(onboard_state_path(state))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub(crate) fn onboard_save(state: &std::path::Path, progress: &OnboardState) -> Result<(), String> {
    std::fs::create_dir_all(state)
        .map_err(|e| format!("cannot create {}: {e}", state.display()))?;
    let tmp = state.join("onboard.json.tmp");
    let text = serde_json::to_string_pretty(progress)
        .map_err(|e| format!("cannot serialize onboard state: {e}"))?;
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write onboard state: {e}"))?;
    std::fs::rename(&tmp, onboard_state_path(state))
        .map_err(|e| format!("cannot replace onboard state: {e}"))?;
    Ok(())
}

pub(crate) fn onboard_note_step(progress: &mut OnboardState, step: &str) {
    if !progress.steps.iter().any(|s| s == step) {
        progress.steps.push(step.to_string());
    }
}

pub(crate) fn onboard_choice(flag: Option<String>, env_name: &str) -> Option<String> {
    flag.or_else(|| {
        std::env::var(env_name)
            .ok()
            .filter(|v| !v.trim().is_empty())
    })
}

/// Step 1, install check: the `gh` shell-out seam must answer (the same
/// probe `doctor_checks` uses for `gh-installed`), and the state dir must
/// exist. Read-only except for creating the state dir. Returns the next
/// step (`auth`) on success.
pub(crate) fn onboard_step_install(progress: &mut OnboardState) -> Result<&'static str, String> {
    println!("[onboard:install] Checking the factory's prerequisites.");
    match dgh(&["--version"]) {
        Ok(_) => {
            println!("[onboard:install] GitHub CLI found — good, that is all we need.");
        }
        Err(_) => {
            return Err(format!(
                "factory onboard: the GitHub CLI (`{}`) is not installed. Install it first: https://cli.github.com — then re-run: factory onboard",
                gh_bin()
            ));
        }
    }
    let state = dispatch_state_dir();
    if let Err(e) = std::fs::create_dir_all(&state) {
        return Err(format!(
            "factory onboard: cannot create state dir {}: {e}",
            state.display()
        ));
    }
    progress.install_ok = true;
    onboard_note_step(progress, "install");
    if let Err(e) = onboard_save(&state, progress) {
        return Err(format!("factory onboard: {e}"));
    }
    Ok("auth")
}

/// Step 2, the GitHub auth tour: verifies the login with an API call. On
/// an expired or missing login it prints the browser device-flow tour and
/// stops (resumable: rerun after approving in the browser). Returns the
/// next step (`repo`) on success.
pub(crate) fn onboard_step_auth(progress: &mut OnboardState) -> Result<&'static str, String> {
    println!("[onboard:auth] Checking your GitHub login.");
    match dgh(&["auth", "status"]) {
        Ok(_) => {
            println!("[onboard:auth] GitHub login works — no codes, no tokens to copy.");
        }
        Err(_) => {
            return Err(
                "factory onboard: GitHub login is missing or expired. I will show you a code — approve it in your browser and you are done: run `gh auth login`, follow the browser step, then re-run: factory onboard"
                    .to_string(),
            );
        }
    }
    progress.auth = "valid".to_string();
    onboard_note_step(progress, "auth");
    if let Err(e) = onboard_save(&dispatch_state_dir(), progress) {
        return Err(format!("factory onboard: {e}"));
    }
    Ok("repo")
}

/// Parse the visibility choice: empty means the safe default (`private`);
/// anything other than private/public is refused in plain words.
pub(crate) fn onboard_visibility(choice: Option<String>) -> Result<String, String> {
    match choice.as_deref().map(str::trim) {
        None | Some("") => Ok("private".to_string()),
        Some("private") => Ok("private".to_string()),
        Some("public") => Ok("public".to_string()),
        Some(other) => Err(format!(
            "factory onboard: visibility {other:?} is not a choice — say `private` (keeps your idea yours, the default) or `public`: factory onboard --new NAME --visibility public"
        )),
    }
}

/// Write the identity-only seed into `<cwd>/<name>`: name README, idea
/// file, ignore file — never sample code — then `git init` plus a first
/// commit (hermetic: local `-c` identity, best-effort when git is
/// missing). Byte-exact: `cli_onboard.rs` asserts the file bytes.
pub(crate) fn onboard_seed_fresh(name: &str, idea: &str) -> Result<(), String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let dir = cwd.join(name);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("factory onboard: cannot create {}: {e}", dir.display()))?;
    std::fs::write(dir.join("README.md"), onboard_readme_text(name))
        .map_err(|e| format!("factory onboard: cannot seed README.md: {e}"))?;
    std::fs::write(dir.join("IDEA.md"), idea)
        .map_err(|e| format!("factory onboard: cannot seed IDEA.md: {e}"))?;
    std::fs::write(dir.join(".gitignore"), onboard_gitignore_text())
        .map_err(|e| format!("factory onboard: cannot seed .gitignore: {e}"))?;
    // First commit, hermetic: repo-local identity so Bea's global git
    // config (or its absence) never blocks the seed. Best-effort: files
    // on disk are the seed; a missing git binary must not fail onboarding.
    let git_ok = run_git(&["init", "-b", "main"], Some(&dir))
        .map(|o| o.status.success())
        .unwrap_or(false);
    if git_ok {
        let _ = run_git(
            &["config", "user.name", "Bea (factory onboard)"],
            Some(&dir),
        );
        let _ = run_git(&["config", "user.email", "bea@factory.local"], Some(&dir));
        let _ = run_git(&["add", "-A"], Some(&dir));
        let _ = run_git(
            &["commit", "-qm", "factory onboard: identity seed"],
            Some(&dir),
        );
    }
    Ok(())
}

/// Step 3, repo pick-or-create. Existing (`--repo`): verify through `gh
/// repo view`, record, continue. Fresh (`--new`): create private by
/// default (public only as a plain-words choice), then the identity-only
/// seed — skipping the create when the state already records it for the
/// same name (resume without duplicating). Neither: stop in plain words
/// naming both flags (resumable). Returns the next step (`ready`).
pub(crate) fn onboard_step_repo(
    progress: &mut OnboardState,
    opts: &OnboardOpts,
) -> Result<&'static str, String> {
    println!("[onboard:repo] Choosing where your idea will live.");
    let pick = onboard_choice(opts.repo.clone(), "FACTORY_ONBOARD_REPO");
    let fresh = onboard_choice(opts.new.clone(), "FACTORY_ONBOARD_NEW");
    let visibility = onboard_visibility(onboard_choice(
        opts.visibility.clone(),
        "FACTORY_ONBOARD_VISIBILITY",
    ))?;
    let requested_idea = onboard_choice(opts.idea.clone(), "FACTORY_ONBOARD_IDEA")
        .filter(|idea| !idea.trim().is_empty());
    // A rerun continues from the stored words. Once approved, even an
    // explicit replacement is ignored so the seed and frozen draft agree.
    let idea = if progress.approved_version > 0 && !progress.idea.is_empty() {
        progress.idea.clone()
    } else if let Some(idea) = requested_idea {
        idea
    } else if !progress.idea.is_empty() {
        progress.idea.clone()
    } else {
        onboard_default_idea().to_string()
    };

    if let Some(name) = pick {
        let name = name.trim().to_string();
        dgh(&["repo", "view", &name, "--json", "nameWithOwner"]).map_err(|_| {
            format!(
                "factory onboard: cannot read repo {name:?} through gh — check the name (or your access) with: gh repo view {name} — then re-run: factory onboard --repo {name}"
            )
        })?;
        println!("[onboard:repo] Using your existing repo {name} — nothing created.");
        progress.repo = name;
        progress.visibility = "existing".to_string();
        progress.created = false;
        progress.seeded = false;
    } else if let Some(name) = fresh {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(
                "factory onboard: the fresh repo needs a name — re-run: factory onboard --new NAME"
                    .to_string(),
            );
        }
        progress.visibility = visibility.clone();
        let already = progress.created && progress.repo == name;
        if already {
            println!(
                "[onboard:repo] {name} is already yours from the last run — not creating it again."
            );
        } else {
            let scope = if visibility == "public" {
                "--public"
            } else {
                "--private"
            };
            println!(
                "[onboard:repo] Creating {name} as {visibility} (your idea stays yours by default)."
            );
            dgh(&["repo", "create", &name, scope, "--confirm"]).map_err(|e| {
                format!("factory onboard: could not create repo {name:?}: {e} — fix it, then re-run: factory onboard --new {name}")
            })?;
            progress.repo = name.clone();
            progress.created = true;
        }
        progress.repo = name.clone();
        onboard_seed_fresh(&name, &idea)?;
        println!("[onboard:repo] Seeded {name} with identity only (name, idea, ignore files) — no sample code.");
        progress.seeded = true;
    } else {
        return Err(
            "factory onboard: tell me where your idea should live — pick an existing repo: factory onboard --repo OWNER/NAME — or start fresh (private by default): factory onboard --new NAME"
                .to_string(),
        );
    }
    onboard_note_step(progress, "repo");
    if let Err(e) = onboard_save(&dispatch_state_dir(), progress) {
        return Err(format!("factory onboard: {e}"));
    }
    Ok("idea")
}

/// Split Bea's idea into sentences (her own words, kept in order).
/// Splits on `.`, `!`, `?`; empty pieces are dropped. Pure: the draft
/// renderer and its readers share it, so the CLI and the screen agree.
pub fn onboard_sentences(idea: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in idea.chars() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?') {
            let s = cur.trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
            cur.clear();
        }
    }
    let tail = cur.trim().to_string();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Epic title in her own words: the repo plus her first sentence.
pub fn onboard_epic_title(repo: &str, idea: &str) -> String {
    match onboard_sentences(idea).into_iter().next() {
        Some(first) => format!("{repo}: {first}"),
        None => format!("{repo}: Bea's idea"),
    }
}

/// Ticket beginnings in her own words: capture the verbatim idea, shape
/// it into an approvable plan, build the approved plan onto the board.
pub fn onboard_tickets(repo: &str, idea: &str) -> Vec<String> {
    let sentences = onboard_sentences(idea);
    let first = sentences
        .first()
        .cloned()
        .unwrap_or_else(|| "Bea's idea.".to_string());
    let second = sentences.get(1).cloned().unwrap_or_else(|| first.clone());
    vec![
        format!("Capture \u{2014} keep Bea's idea verbatim: \"{first}\""),
        format!(
            "Shape \u{2014} turn \"{second}\" into an epic, a spec, and tickets for approval."
        ),
        format!(
            "Build \u{2014} put the approved {repo} plan on the board with moving cards (`factory ui`)."
        ),
    ]
}

/// Render draft vN: her idea verbatim first, then the epic/spec/tickets
/// phrased from her sentences, then the change history. Pure over inputs
/// so the CLI transcript, the stored file, and the `/onboard` screen
/// print one story. Deterministic: re-rendering the same inputs yields
/// the same bytes (the approval hash covers exactly these bytes).
pub fn onboard_draft_text(repo: &str, idea: &str, version: u64, changes: &[String]) -> String {
    let clean = format!("{}\n", idea.trim_end());
    let mut text = format!(
        "# Draft v{version} \u{2014} {repo}\n\n## Your idea, in your words\n\n{clean}\n## Epic\n\n{}\n\n## Spec\n\nBea wants: {clean}\n## Tickets\n\n",
        onboard_epic_title(repo, idea)
    );
    for (i, ticket) in onboard_tickets(repo, idea).iter().enumerate() {
        text.push_str(&format!("{}. {ticket}\n", i + 1));
    }
    text.push_str("\n## Change history\n\n- v1: first draft.\n");
    for change in changes {
        text.push_str(&format!("- you asked: \"{}\"\n", change.trim()));
    }
    text
}

pub(crate) fn onboard_draft_path(state: &std::path::Path, version: u64) -> PathBuf {
    state.join(format!("onboard-draft-v{version}.md"))
}

pub(crate) fn onboard_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Write the current `progress.draft_version` from the progress fields.
/// Versions are append-only: a written file is never rewritten (a change
/// round mints the next version instead).
pub(crate) fn onboard_write_draft(
    state: &std::path::Path,
    progress: &OnboardState,
) -> Result<(), String> {
    let text = onboard_draft_text(
        &progress.repo,
        &progress.idea,
        progress.draft_version,
        &progress.changes,
    );
    std::fs::write(onboard_draft_path(state, progress.draft_version), &text)
        .map_err(|e| format!("factory onboard: cannot write draft: {e}"))?;
    Ok(())
}

/// True when the idea arrived explicitly (flag or env), i.e. Bea told us
/// her idea this run. Without it there is nothing to approve, and the
/// flow keeps the backbone contract: ready without a decision.
pub(crate) fn onboard_explicit_idea(opts: &OnboardOpts) -> bool {
    onboard_choice(opts.idea.clone(), "FACTORY_ONBOARD_IDEA")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

/// True when approval arrived via `--approve` or FACTORY_ONBOARD_APPROVE.
pub(crate) fn onboard_wants_approve(opts: &OnboardOpts) -> bool {
    if opts.approve {
        return true;
    }
    matches!(
        std::env::var("FACTORY_ONBOARD_APPROVE").as_deref(),
        Ok(v) if !v.trim().is_empty() && v.trim() != "0"
    )
}

/// Step 4, idea capture: two free sentences stored verbatim (the seed
/// already carries them; here they enter the draft loop). A restated
/// idea before approval is a change round: the next version, with the
/// old ones kept. Returns the next step (`draft`).
pub(crate) fn onboard_step_idea(
    progress: &mut OnboardState,
    opts: &OnboardOpts,
) -> Result<&'static str, String> {
    println!("[onboard:idea] Capturing your idea in your own words.");
    let supplied_idea = onboard_choice(opts.idea.clone(), "FACTORY_ONBOARD_IDEA")
        .filter(|idea| !idea.trim().is_empty());
    if progress.approved_version > 0 {
        if supplied_idea
            .as_ref()
            .is_some_and(|idea| idea != &progress.idea)
        {
            println!(
                "[onboard:idea] This plan is already approved and frozen — keeping the approved idea."
            );
        }
    } else {
        // Absence of --idea on a resume means keep Bea's stored words; it
        // is not a restatement with the default idea.
        let idea = supplied_idea.unwrap_or_else(|| {
            if progress.idea.is_empty() {
                onboard_default_idea().to_string()
            } else {
                progress.idea.clone()
            }
        });
        let restated =
            progress.draft_version > 0 && !progress.idea.is_empty() && progress.idea != idea;
        progress.idea = idea.clone();
        if restated {
            progress
                .changes
                .push(format!("Restated idea: {}", idea.trim()));
            progress.draft_version += 1;
            let state = dispatch_state_dir();
            onboard_write_draft(&state, progress)?;
        }
    }
    onboard_note_step(progress, "idea");
    if let Err(e) = onboard_save(&dispatch_state_dir(), progress) {
        return Err(format!("factory onboard: {e}"));
    }
    Ok("draft")
}

/// Step 5, draft generation: render v1 from her stored idea (her own
/// words first, then epic/spec/tickets), or replay the current version
/// when a rerun arrives without a new decision. Versions are never
/// re-rendered in place. Returns the next step (`approve`).
pub(crate) fn onboard_step_draft(progress: &mut OnboardState) -> Result<&'static str, String> {
    let state = dispatch_state_dir();
    if progress.draft_version == 0 {
        progress.draft_version = 1;
        onboard_write_draft(&state, progress)?;
    }
    let body = std::fs::read_to_string(onboard_draft_path(&state, progress.draft_version))
        .map_err(|e| format!("factory onboard: cannot read draft: {e}"))?;
    println!(
        "[onboard:draft] Draft v{} for {} \u{2014} in your own words:",
        progress.draft_version, progress.repo
    );
    println!("{body}");
    onboard_note_step(progress, "draft");
    if let Err(e) = onboard_save(&state, progress) {
        return Err(format!("factory onboard: {e}"));
    }
    Ok("approve")
}

/// One draft as the `/onboard` screen sees it: sections plus the
/// decision state. Rebuilt from the same state files the CLI walks, so
/// the screen and `--plain` can never disagree.
#[derive(Debug, Clone, PartialEq)]
pub struct OnboardDraft {
    pub version: u64,
    pub repo: String,
    pub idea: String,
    pub epic: String,
    pub spec: String,
    pub tickets: Vec<String>,
    pub changes: Vec<String>,
    pub approved_version: u64,
    pub hash: String,
}

/// Read the current draft from the state dir. `None` when no draft was
/// generated yet (Bea has not described her idea). Read-only.
pub fn onboard_current_draft() -> Option<OnboardDraft> {
    let state = dispatch_state_dir();
    let progress = onboard_load(&state);
    if progress.draft_version == 0 || progress.repo.is_empty() {
        return None;
    }
    std::fs::read_to_string(onboard_draft_path(&state, progress.draft_version)).ok()?;
    Some(OnboardDraft {
        version: progress.draft_version,
        repo: progress.repo.clone(),
        idea: progress.idea.clone(),
        epic: onboard_epic_title(&progress.repo, &progress.idea),
        spec: format!("Bea wants: {}", progress.idea.trim_end()),
        tickets: onboard_tickets(&progress.repo, &progress.idea),
        changes: progress.changes.clone(),
        approved_version: progress.approved_version,
        hash: progress.draft_hash.clone(),
    })
}

/// Apply her change words: mint the next version (v1 kept), record what
/// she asked, persist. Shared by the CLI `--change` and the screen's
/// Change-something form. Returns the new version.
pub fn onboard_apply_change(feedback: &str) -> Result<u64, String> {
    let feedback = feedback.trim().to_string();
    if feedback.is_empty() {
        return Err(
            "factory onboard: say what to change in plain words — re-run: factory onboard --change TEXT"
                .to_string(),
        );
    }
    let state = dispatch_state_dir();
    let mut progress = onboard_load(&state);
    if progress.approved_version > 0 {
        return Err(format!(
            "factory onboard: plan v{} is already approved and frozen — changes are not applied after approval.",
            progress.approved_version
        ));
    }
    if progress.draft_version == 0 {
        return Err(
            "factory onboard: no draft to change yet — start one: factory onboard --idea TEXT"
                .to_string(),
        );
    }
    progress.changes.push(feedback);
    progress.draft_version += 1;
    onboard_write_draft(&state, &progress)?;
    onboard_note_step(&mut progress, "draft");
    onboard_save(&state, &progress)?;
    Ok(progress.draft_version)
}

/// Approve the current version: freeze it with the sha256 of the exact
/// draft bytes (what she approved is provable later). Shared by the CLI
/// `--approve` and the screen's Approve button. Returns (version, hash).
pub fn onboard_apply_approve() -> Result<(u64, String), String> {
    let state = dispatch_state_dir();
    let mut progress = onboard_load(&state);
    if progress.approved_version > 0 {
        // Approval freezes an immutable version. Repeated approvals are a
        // no-op and must never hash a newer, unapproved draft.
        return Ok((progress.approved_version, progress.draft_hash));
    }
    if progress.draft_version == 0 {
        return Err(
            "factory onboard: no draft to approve yet — start one: factory onboard --idea TEXT"
                .to_string(),
        );
    }
    let body = std::fs::read_to_string(onboard_draft_path(&state, progress.draft_version))
        .map_err(|e| format!("factory onboard: cannot read draft: {e}"))?;
    let hash = onboard_sha256_hex(body.as_bytes());
    progress.approved_version = progress.draft_version;
    progress.draft_hash = hash.clone();
    onboard_note_step(&mut progress, "approve");
    onboard_save(&state, &progress)?;
    Ok((progress.approved_version, hash))
}

/// Step 6, the approve loop: `--change` mints the next version and stops
/// for review; `--approve` freezes the current version and continues;
/// without a decision an explicit idea stops with the draft and the two
/// plain-words reruns; without an explicit idea there is nothing to
/// approve and the backbone flows straight to ready. Returns `ready`.
pub(crate) fn onboard_step_approve(
    progress: &mut OnboardState,
    opts: &OnboardOpts,
    pending_draft_on_entry: bool,
) -> Result<&'static str, String> {
    if progress.approved_version > 0 {
        if let Some(feedback) = onboard_choice(opts.change.clone(), "FACTORY_ONBOARD_CHANGE") {
            onboard_apply_change(&feedback).map_err(|e| e.to_string())?;
        }
        if onboard_wants_approve(opts) {
            let (version, hash) = onboard_apply_approve().map_err(|e| e.to_string())?;
            println!(
                "[onboard:approve] Plan v{version} is already approved and frozen ({}).",
                hash.chars().take(12).collect::<String>()
            );
        }
        return Ok("ready");
    }
    if let Some(feedback) = onboard_choice(opts.change.clone(), "FACTORY_ONBOARD_CHANGE") {
        let version = onboard_apply_change(&feedback).map_err(|e| e.to_string())?;
        *progress = onboard_load(&dispatch_state_dir());
        let body = std::fs::read_to_string(onboard_draft_path(&dispatch_state_dir(), version))
            .unwrap_or_default();
        println!("[onboard:draft] Draft v{version} \u{2014} with your change:");
        println!("{body}");
        return Err(format!(
            "factory onboard: draft v{version} is ready to review — rerun with the same repo and idea using `factory onboard --new NAME --idea TEXT --approve` (or `--change TEXT`); for an existing repo, use `--repo OWNER/NAME` instead of `--new NAME`."
        ));
    }
    if onboard_wants_approve(opts) {
        let (version, hash) = onboard_apply_approve().map_err(|e| e.to_string())?;
        *progress = onboard_load(&dispatch_state_dir());
        println!(
            "[onboard:approve] Approved plan v{version} ({}) \u{2014} frozen as the plan the board builds from.",
            &hash[..12.min(hash.len())]
        );
        return Ok("ready");
    }
    if onboard_explicit_idea(opts) || pending_draft_on_entry {
        let body = std::fs::read_to_string(onboard_draft_path(
            &dispatch_state_dir(),
            progress.draft_version,
        ))
        .unwrap_or_default();
        println!(
            "[onboard:draft] Draft v{} \u{2014} your decision:",
            progress.draft_version
        );
        println!("{body}");
        return Err(format!(
            "factory onboard: review draft v{} above — rerun with the same repo and idea using `factory onboard --new NAME --idea TEXT --approve` (or `--change TEXT`); for an existing repo, use `--repo OWNER/NAME` instead of `--new NAME`.",
            progress.draft_version
        ));
    }
    Ok("ready")
}

// --- onboard screen (ticket #43, spec #41 draft-approve loop) -------------
//
// The approve loop with eyes: her draft in sections (idea, epic, spec,
// tickets, change history), an Approve button and a Change-something
// form, and — once frozen — the handoff to the living board. Same-binary
// Axum, server-rendered HTML, polling fragment (~15s), no websockets.
//
// Reads flow through the same state files the CLI walks
// (`dispatch_state_dir`, overridable with FACTORY_STATE_DIR): the screen
// and `--plain` print one story. Writes flow only through the POST
// handlers below, which call `onboard_apply_approve` /
// `onboard_apply_change` — the same functions the CLI calls. GETs never
// mutate (snapshot-tested like the board).

/// Poll interval for the onboard fragment (board-class panel: ~15s).
pub const ONBOARD_POLL_MS: u64 = 15_000;

/// Calm sentence when no draft exists yet (Bea: an invitation, not an error).
pub fn onboard_empty_sentence() -> &'static str {
    "No draft yet \u{2014} describe your idea to begin: factory onboard --idea TEXT."
}

/// Fragment HTML for the draft (the polling unit). Pure over the draft
/// so tests assert markers without a server: `data-onboard` plus
/// `data-draft`, sections `data-idea`/`data-epic`/`data-spec`/
/// `data-tickets`, the decision forms (`data-approve-form` +
/// `data-change-form`) while unapproved, and the frozen version
/// (`data-approved`) with the board handoff (`data-board-link`) after.
/// The web front door's first step: describe the idea (and optionally the
/// repo). Posts to `/onboard/idea`, which calls the same `cmd_onboard` the
/// CLI does — no second implementation of the state machine.
pub fn onboard_idea_form_html() -> String {
    "<form method=\"post\" action=\"/onboard/idea\" data-idea-form>\
<label for=\"idea\">What do you want to build?</label>\
<textarea id=\"idea\" name=\"idea\" rows=\"4\" cols=\"60\" required placeholder=\"A few plain sentences about the thing you want.\"></textarea>\
<details><summary>Which GitHub repo? (optional)</summary>\
<label for=\"repo\">Existing repo (owner/name)</label><input id=\"repo\" name=\"repo\" placeholder=\"owner/name\">\
<label for=\"new\">or a new private repo name</label><input id=\"new\" name=\"new\" placeholder=\"my-new-project\"></details>\
<button type=\"submit\">Draft my plan</button></form>"
        .to_string()
}

pub fn onboard_fragment_html(draft: Option<&OnboardDraft>) -> String {
    let Some(d) = draft else {
        return format!(
            "<section data-onboard><p data-onboard-empty>{}</p>{}</section>",
            onboard_empty_sentence(),
            onboard_idea_form_html()
        );
    };
    let mut html = format!("<section data-onboard data-draft=\"{}\">", d.version);
    html.push_str(&format!(
        "<h2>Draft v{} for {}</h2><div data-idea>{}</div>",
        d.version,
        escape_html(&d.repo),
        escape_html(&d.idea),
    ));
    html.push_str(&format!(
        "<section data-epic><h3>Epic</h3><p>{}</p></section>",
        escape_html(&d.epic)
    ));
    html.push_str(&format!(
        "<section data-spec><h3>Spec</h3><p>{}</p></section>",
        escape_html(&d.spec)
    ));
    html.push_str("<section data-tickets><h3>Tickets</h3><ol>");
    for ticket in &d.tickets {
        html.push_str(&format!("<li>{}</li>", escape_html(ticket)));
    }
    html.push_str("</ol></section>");
    if !d.changes.is_empty() {
        html.push_str("<section data-changes><h3>Change history</h3><ol>");
        for change in &d.changes {
            html.push_str(&format!("<li>{}</li>", escape_html(change)));
        }
        html.push_str("</ol></section>");
    }
    if d.approved_version > 0 {
        html.push_str(&format!(
            "<p data-approved=\"{}\">Approved plan v{} ({}) \u{2014} frozen.</p><p><a data-board-link href=\"/\">Open the board</a> and watch it move.</p>",
            d.approved_version, d.approved_version, escape_html(&d.hash),
        ));
    } else {
        html.push_str("<div data-decide><form method=\"post\" action=\"/onboard/approve\" data-approve-form><button type=\"submit\">Approve</button></form>");
        html.push_str("<form method=\"post\" action=\"/onboard/change\" data-change-form><input name=\"change\" placeholder=\"What should change?\"><button type=\"submit\">Change something</button></form></div>");
    }
    html.push_str("</section>");
    html
}

/// Full onboard page: the draft plus the polling hook that refreshes
/// only the fragment (no full reloads). Pure over the draft for testing.
pub fn onboard_page_html(draft: Option<&OnboardDraft>) -> String {
    let fragment = onboard_fragment_html(draft);
    let version = env!("CARGO_PKG_VERSION");
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Factory onboard</title><style>{}</style></head>\
<body><header class=\"site\"><h1>Factory onboard</h1>\
<p>Your idea, your draft, your decision. Matches <code>factory onboard --plain</code>.</p>\
<nav><a href=\"/\">Board</a> | <a href=\"/onboard\">Onboard</a> | <a href=\"/dispatch\">Dispatcher live</a></nav>\
<p data-version>factory {version}</p></header>\
<main><div id=\"onboard\" data-onboard-fragment=\"/fragments/onboard\" data-poll-ms=\"{}\">\
{fragment}</div></main>\
<script>(function(){{var el=document.getElementById('onboard');if(!el)return;var url=el.getAttribute('data-onboard-fragment');var ms=parseInt(el.getAttribute('data-poll-ms')||'15000',10);\
setInterval(function(){{fetch(url).then(function(r){{return r.text();}}).then(function(h){{el.innerHTML=h;}}).catch(function(){{}});}},ms);}})();</script>\
</body></html>",
        SITE_CSS,
        ONBOARD_POLL_MS,
    )
}

/// GET /onboard: the draft screen. Read-only observer.
pub async fn onboard_page_handler(
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> axum::response::Html<String> {
    let page = onboard_page_html(onboard_current_draft().as_ref());
    if q.contains_key("failed") {
        return axum::response::Html(page.replacen(
            "<main>",
            &format!("<main>{}", onboard_failed_notice_html()),
            1,
        ));
    }
    axum::response::Html(page)
}

/// Shown after a form submit whose onboard run did not finish.
pub fn onboard_failed_notice_html() -> String {
    "<p data-onboard-failed style=\"background:#fdecea;border:1px solid #e5a29a;border-radius:10px;padding:12px 16px\">That did not finish. Run <code>factory onboard --plain</code> in a terminal to see exactly why (GitHub sign-in is the usual cause), then try again.</p>".to_string()
}

/// GET /fragments/onboard: the polling unit. Read-only observer.
pub async fn onboard_fragment_handler() -> axum::response::Html<String> {
    axum::response::Html(onboard_fragment_html(onboard_current_draft().as_ref()))
}

/// POST /onboard/approve: freeze the current version through the same
/// `onboard_apply_approve` the CLI calls, then back to the screen.
pub async fn onboard_approve_handler() -> axum::response::Redirect {
    let _ = onboard_apply_approve();
    axum::response::Redirect::to("/onboard")
}

/// Change form for POST /onboard/change (one field: her words).
#[derive(Debug, serde::Deserialize)]
pub struct OnboardChangeForm {
    pub change: String,
}

/// POST /onboard/change: mint the next version through the same
/// `onboard_apply_change` the CLI calls, then back to the screen.
pub async fn onboard_change_handler(
    axum::Form(form): axum::Form<OnboardChangeForm>,
) -> axum::response::Redirect {
    let _ = onboard_apply_change(&form.change);
    axum::response::Redirect::to("/onboard")
}

/// Idea form for POST /onboard/idea.
#[derive(Debug, serde::Deserialize)]
pub struct OnboardIdeaForm {
    pub idea: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub new: String,
}

/// `factory onboard`: drive install → auth → repo → ready, resuming from
/// `<state>/onboard.json`. Exit 0 with the ready sentence; nonzero with a
/// plain-English cause naming the fix and the rerun. `--plain` selects the
/// plain transcript explicitly; `--json` carries the same facts
/// structurally. Completed steps are never repeated; created repos are
/// never created twice.
pub fn cmd_onboard(json: bool, opts: OnboardOpts) -> i32 {
    let state = dispatch_state_dir();
    let mut progress = onboard_load(&state);
    // Remember that this invocation is resuming an unapproved draft. The
    // legacy no-idea first run still reaches ready; a later resume cannot
    // bypass the decision merely because --idea was omitted.
    let pending_draft_on_entry = progress.draft_version > 0
        && progress.approved_version == 0
        && progress.steps.iter().any(|step| step == "draft")
        && !progress.steps.iter().any(|step| step == "ready");
    if opts.plain {
        println!("[onboard] Plain mode: every step in plain words, no visuals.");
    }

    let mut step: &'static str = "install";
    loop {
        let next = match step {
            "install" => onboard_step_install(&mut progress),
            "auth" => onboard_step_auth(&mut progress),
            "repo" => onboard_step_repo(&mut progress, &opts),
            "idea" => onboard_step_idea(&mut progress, &opts),
            "draft" => onboard_step_draft(&mut progress),
            "approve" => onboard_step_approve(&mut progress, &opts, pending_draft_on_entry),
            "ready" => break,
            other => {
                return fail_onboard(json, &format!("factory onboard: unknown step {other:?}"))
            }
        };
        match next {
            Ok(n) => step = n,
            Err(e) => return fail_onboard(json, &e),
        }
    }
    onboard_note_step(&mut progress, "ready");
    if let Err(e) = onboard_save(&state, &progress) {
        return fail_onboard(json, &format!("factory onboard: {e}"));
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "ready": true,
                "repo": progress.repo,
                "visibility": progress.visibility,
                "created": progress.created,
                "seeded": progress.seeded,
                "steps": progress.steps,
                "draft_version": progress.draft_version,
                "approved_version": progress.approved_version,
                "draft_hash": progress.draft_hash,
            })
        );
    } else {
        println!(
            "[onboard:ready] Your repo {} is ready — the board will pick it up from here.",
            progress.repo
        );
        if progress.approved_version > 0 {
            println!(
                "[onboard:board] Approved plan v{} ({}) is on your board — watch it move: factory ui",
                progress.approved_version,
                progress.draft_hash.chars().take(12).collect::<String>(),
            );
        }
    }
    0
}

pub(crate) fn fail_onboard(json: bool, msg: &str) -> i32 {
    if json {
        println!("{}", serde_json::json!({"ready": false, "error": msg}));
    }
    eprintln!("{msg}");
    1
}
