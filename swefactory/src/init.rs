//! `factory init` / `update`: embedded templates, stack detection, seeding, labels.

use super::*;

#[derive(Serialize)]
pub struct InitOutput {
    pub(crate) stack: String,
    pub(crate) detected_from: Option<String>,
    pub(crate) installed: Vec<String>,
    pub(crate) kept: Vec<String>,
    pub(crate) warnings: Vec<String>,
}

// --- embedded templates (the binary is hermetic: no network, no checkout) ---

pub(crate) const PROMPT_PLAN: &str = include_str!("../templates/prompts/plan.md");
pub(crate) const PROMPT_BUILD: &str = include_str!("../templates/prompts/build.md");
pub(crate) const PROMPT_REVIEW: &str = include_str!("../templates/prompts/review.md");
pub(crate) const PROMPT_HANDOFF: &str = include_str!("../templates/prompts/handoff.md");

/// herdr-core agent-role templates, seeded into the herdr config dir
/// (`$XDG_CONFIG_HOME/herdr-core/templates/`, else
/// `~/.config/herdr-core/templates/`; `%APPDATA%` on Windows).
/// `hc run --bg <name>` resolves a template there and combines its
/// instructions with the task. Never overwrite: filenames are fixed.
pub(crate) const HC_IMPLEMENTER: &str = include_str!("../templates/hc/implementer.md");
pub(crate) const HC_REVIEWER: &str = include_str!("../templates/hc/reviewer.md");

pub(crate) const HC_TEMPLATES: &[(&str, &str)] = &[
    ("implementer.md", HC_IMPLEMENTER),
    ("reviewer.md", HC_REVIEWER),
];

/// Where `hc templates` looks. Honors XDG_CONFIG_HOME so tests can point
/// it at a sandbox; falls back to the platform config home.
pub(crate) fn herdr_templates_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("herdr-core/templates");
    }
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("herdr-core/templates");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    Path::new(&home).join(".config/herdr-core/templates")
}

pub(crate) const ISSUE_SPEC: &str = include_str!("../templates/issue-templates/spec.yml");
pub(crate) const ISSUE_TICKET: &str = include_str!("../templates/issue-templates/ticket.yml");

pub(crate) const ADAPTER_RUST: &str = include_str!("../templates/check-adapters/rust");
pub(crate) const ADAPTER_ELIXIR: &str = include_str!("../templates/check-adapters/elixir");
pub(crate) const ADAPTER_NODE: &str = include_str!("../templates/check-adapters/node");
pub(crate) const ADAPTER_PYTHON: &str = include_str!("../templates/check-adapters/python");
pub(crate) const ADAPTER_GO: &str = include_str!("../templates/check-adapters/go");
pub(crate) const ADAPTER_RUBY: &str = include_str!("../templates/check-adapters/ruby");
pub(crate) const ADAPTER_PHP: &str = include_str!("../templates/check-adapters/php");
pub(crate) const ADAPTER_JAVA: &str = include_str!("../templates/check-adapters/java");
pub(crate) const ADAPTER_DOTNET: &str = include_str!("../templates/check-adapters/dotnet");
pub(crate) const ADAPTER_SWIFT: &str = include_str!("../templates/check-adapters/swift");

pub(crate) const AGENTS_HEADER: &str = include_str!("../templates/header/AGENTS.header.md");
pub(crate) const GLOSSARY: &str = include_str!("../templates/glossary/GLOSSARY.md");
pub(crate) const DOCS_README: &str = include_str!("../templates/docs/README.md");

/// (relative path under a skills dir, content)
pub(crate) const SKILLS: &[(&str, &str)] = &[
    (
        "code-review/SKILL.md",
        include_str!("../templates/skills/code-review/SKILL.md"),
    ),
    (
        "diagnosing-bugs/SKILL.md",
        include_str!("../templates/skills/diagnosing-bugs/SKILL.md"),
    ),
    (
        "diagnosing-bugs/scripts/hitl-loop.template.sh",
        include_str!("../templates/skills/diagnosing-bugs/scripts/hitl-loop.template.sh"),
    ),
    (
        "grill-with-docs/SKILL.md",
        include_str!("../templates/skills/grill-with-docs/SKILL.md"),
    ),
    (
        "land/SKILL.md",
        include_str!("../templates/skills/land/SKILL.md"),
    ),
    (
        "pr/CREDITS.md",
        include_str!("../templates/skills/pr/CREDITS.md"),
    ),
    (
        "pr/SKILL.md",
        include_str!("../templates/skills/pr/SKILL.md"),
    ),
    (
        "retro/SKILL.md",
        include_str!("../templates/skills/retro/SKILL.md"),
    ),
    (
        "tdd/SKILL.md",
        include_str!("../templates/skills/tdd/SKILL.md"),
    ),
    (
        "tdd/mocking.md",
        include_str!("../templates/skills/tdd/mocking.md"),
    ),
    (
        "tdd/tests.md",
        include_str!("../templates/skills/tdd/tests.md"),
    ),
    (
        "to-spec/SKILL.md",
        include_str!("../templates/skills/to-spec/SKILL.md"),
    ),
    (
        "to-tickets/SKILL.md",
        include_str!("../templates/skills/to-tickets/SKILL.md"),
    ),
];

/// Factory protocol labels: (name, color, description).
pub(crate) const LABELS: &[(&str, &str, &str)] = &[
    (
        "spec",
        "0E8A16",
        "Product spec (authoritative at SPEC-APPROVED)",
    ),
    ("epic", "5319E7", "Epic grouping specs and tickets"),
    ("ticket", "FBCA04", "Single unit of implementation work"),
    ("ready", "1D76DB", "Ticket ready for implementation"),
    ("running", "F9D0C4", "Ticket under implementation"),
    ("review", "B60205", "Ticket awaiting independent review"),
    ("accepted", "0E8A16", "Ticket reviewed and accepted"),
    ("integrated", "5319E7", "Ticket merged into a release train"),
    (
        "blocked",
        "B60205",
        "Ticket blocked on a decision or dependency",
    ),
    (
        "spec-approved",
        "0E8A16",
        "Spec frozen — body hash recorded in SPEC-APPROVED comment",
    ),
];

pub(crate) fn adapter_for(stack: &str) -> Option<&'static str> {
    match stack {
        "rust" => Some(ADAPTER_RUST),
        "elixir" => Some(ADAPTER_ELIXIR),
        "node" => Some(ADAPTER_NODE),
        "python" => Some(ADAPTER_PYTHON),
        "go" => Some(ADAPTER_GO),
        "ruby" => Some(ADAPTER_RUBY),
        "php" => Some(ADAPTER_PHP),
        "java" => Some(ADAPTER_JAVA),
        "dotnet" => Some(ADAPTER_DOTNET),
        "swift" => Some(ADAPTER_SWIFT),
        _ => None,
    }
}

/// One stack family the project probe knows: plain marker filenames plus
/// filename extensions (without dot) matched against the directory listing.
/// Order is precedence: strongest manifest first, `package.json` late because
/// it is the most common secondary file (Rails+JS, Go+JS, …).
pub(crate) struct StackProbe {
    pub(crate) stack: &'static str,
    pub(crate) markers: &'static [&'static str],
    pub(crate) ext_markers: &'static [&'static str],
}

pub(crate) const STACK_PROBES: &[StackProbe] = &[
    StackProbe {
        stack: "rust",
        markers: &["Cargo.toml"],
        ext_markers: &[],
    },
    StackProbe {
        stack: "go",
        markers: &["go.mod"],
        ext_markers: &[],
    },
    StackProbe {
        stack: "elixir",
        markers: &["mix.exs"],
        ext_markers: &[],
    },
    StackProbe {
        stack: "ruby",
        markers: &["Gemfile", "Gemfile.lock", ".ruby-version"],
        ext_markers: &["gemspec"],
    },
    StackProbe {
        stack: "java",
        markers: &["pom.xml", "build.gradle", "build.gradle.kts"],
        ext_markers: &[],
    },
    StackProbe {
        stack: "php",
        markers: &["composer.json"],
        ext_markers: &[],
    },
    StackProbe {
        stack: "dotnet",
        markers: &["global.json"],
        ext_markers: &["csproj", "sln"],
    },
    StackProbe {
        stack: "swift",
        markers: &["Package.swift"],
        ext_markers: &[],
    },
    StackProbe {
        stack: "node",
        markers: &["package.json"],
        ext_markers: &[],
    },
    StackProbe {
        stack: "python",
        markers: &[
            "pyproject.toml",
            "requirements.txt",
            "setup.py",
            "setup.cfg",
        ],
        ext_markers: &[],
    },
];

/// Extra files that mark the node family even without a package manifest
/// (they only exist inside JavaScript/TypeScript projects) and enrich
/// node evidence when the manifest is present.
pub(crate) const NODE_EVIDENCE_FILES: &[&str] = &[
    "bun.lock",
    "svelte.config.js",
    "convex.json",
    "vite.config.ts",
    "vite.config.js",
    "tsconfig.json",
    "pnpm-lock.yaml",
    "yarn.lock",
];

/// A project stack guess: winning stack, human-readable evidence for it,
/// and every marker seen (winner first, precedence order).
pub(crate) struct DetectedStack {
    pub(crate) stack: String,
    pub(crate) evidence: String,
    pub(crate) markers: Vec<String>,
}

pub(crate) fn has_extension(dir: &Path, ext: &str) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some(ext) {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Guess the project stack from manifest files — never assumed, always
/// reported with evidence. Empty-handed directories fall back to "generic"
/// (an honest stub, never a pretend stack). Explicit `--stack` always
/// bypasses this: it only runs when the user named no stack.
pub(crate) fn detect_project_stack(dir: &Path) -> DetectedStack {
    let mut markers: Vec<String> = Vec::new();
    let mut winner: Option<(String, Vec<String>)> = None;
    for probe in STACK_PROBES {
        let mut found: Vec<String> = probe
            .markers
            .iter()
            .filter(|m| dir.join(m).is_file())
            .map(|m| m.to_string())
            .collect();
        for ext in probe.ext_markers {
            if let Some(name) = has_extension(dir, ext) {
                found.push(name);
            }
        }
        if found.is_empty() {
            // Node-family config files are weak markers on their own: they
            // only exist inside JavaScript/TypeScript projects.
            if probe.stack == "node" {
                for extra in NODE_EVIDENCE_FILES {
                    if dir.join(extra).is_file() {
                        found.push(extra.to_string());
                    }
                }
            }
        }
        if found.is_empty() {
            continue;
        }
        markers.push(format!("{} ({})", probe.stack, found.join(", ")));
        if winner.is_none() {
            winner = Some((probe.stack.to_string(), found));
        }
    }
    match winner {
        None => DetectedStack {
            stack: "generic".to_string(),
            evidence: "no stack markers found".to_string(),
            markers,
        },
        Some((stack, mut files)) => {
            if stack == "node" {
                for extra in NODE_EVIDENCE_FILES {
                    if !files.iter().any(|f| f == extra) && dir.join(extra).is_file() {
                        files.push(extra.to_string());
                    }
                }
            }
            DetectedStack {
                evidence: files.join(" + "),
                markers,
                stack,
            }
        }
    }
}

/// Generic check adapter, parameterized by stack name. It probes for the
/// obvious tools of the known families (manifest-gated, so a Ruby checkout
/// never runs Go tools), runs whatever it finds in contract order, skips
/// with a reason what it lacks, and fails with wiring guidance when the
/// project has markers but nothing runnable. Empty projects pass cleanly.
/// The `# STACK:` line lets the refresh path recognize the seed.
pub(crate) fn generic_adapter(stack: &str) -> String {
    format!(
        r###"#!/usr/bin/env bash
# factory-check (generic stub for '{stack}')
# STACK: {stack}
# Seeded by `factory init`: no first-class adapter for '{stack}' yet.
# Contract: format check -> lint/compile -> tests; exit non-zero on ANY
# real failure; print FACTORY-CHECK PASSED only on success. Extra args pass
# through to the test runner. This stub runs whatever it finds (each stage
# is manifest-gated), skips with a reason what it lacks, and fails with
# wiring guidance when nothing runnable matches. Edit this file to wire
# your runner precisely — seeds never overwrite, so customizations stick.
set -euo pipefail

cd "$(dirname "$0")/.."

have() {{ command -v "$1" >/dev/null 2>&1; }}

ran_any=0
note() {{ echo "(skip: $1)"; }}

# --- manifest inventory: a markerless tree has nothing to check ---
if ! {{ ls Cargo.toml go.mod go.sum mix.exs Gemfile Gemfile.lock pom.xml build.gradle build.gradle.kts settings.gradle composer.json Package.swift package.json pyproject.toml requirements.txt setup.py setup.cfg stack.yaml dune-project dune-workspace CMakeLists.txt meson.build Makefile Pipfile poetry.lock *.gemspec *.csproj *.sln *.cabal 2>/dev/null || true; }} | grep -q .; then
  echo "factory-check: no project markers yet — nothing to check"
  echo "FACTORY-CHECK PASSED"
  exit 0
fi

fail_missing() {{
  echo "factory-check: '{stack}' project detected but no runnable checks found (missing toolchains?)"
  echo "Edit scripts/factory-check to wire your runner (contract: format→lint→test, non-zero on fail)"
  exit 1
}}

if [ -f Cargo.toml ]; then
  have cargo || fail_missing
  echo "==> cargo fmt --check"; cargo fmt --check
  echo "==> cargo clippy (deny warnings)"; cargo clippy --all-targets -- -D warnings
  echo "==> cargo test"; cargo test -- "$@"
  ran_any=1
elif [ -f go.mod ]; then
  have go || fail_missing
  echo "==> gofmt -l"; test -z "$(gofmt -l .)"
  echo "==> go vet"; go vet ./...
  echo "==> go test"; go test ./... "$@"
  ran_any=1
elif [ -f mix.exs ]; then
  have mix || fail_missing
  echo "==> mix format --check-formatted"; mix format --check-formatted
  echo "==> mix compile (warnings as errors)"; mix compile --warnings-as-errors
  echo "==> mix test"; MIX_ENV=test mix test "$@"
  ran_any=1
elif [ -f Gemfile ] || ls *.gemspec >/dev/null 2>&1; then
  have bundle || fail_missing
  if bundle exec rubocop -V >/dev/null 2>&1; then echo "==> rubocop"; bundle exec rubocop; else note "rubocop not available"; fi
  if [ -f Rakefile ]; then echo "==> rake test"; bundle exec rake test "$@"; elif [ -d spec ] && bundle exec rspec -V >/dev/null 2>&1; then echo "==> rspec"; bundle exec rspec "$@"; else note "no Rakefile or spec/ suite found"; fi
  ran_any=1
elif [ -f pom.xml ] || [ -f build.gradle ] || [ -f build.gradle.kts ]; then
  if [ -f pom.xml ]; then have mvn || fail_missing; echo "==> mvn test"; mvn -B -q test "$@";
  elif [ -x ./gradlew ]; then echo "==> gradlew test"; ./gradlew test "$@";
  elif have gradle; then echo "==> gradle test"; gradle test "$@";
  else fail_missing; fi
  ran_any=1
elif [ -f composer.json ]; then
  have php || fail_missing
  if [ -x vendor/bin/pint ]; then echo "==> pint --test"; vendor/bin/pint --test; else note "pint not installed"; fi
  if [ -x vendor/bin/phpunit ]; then echo "==> phpunit"; vendor/bin/phpunit "$@"; else note "phpunit not installed"; fi
  ran_any=1
elif ls *.csproj *.sln >/dev/null 2>&1; then
  have dotnet || fail_missing
  echo "==> dotnet format (verify)"; dotnet format --verify-no-changes --verbosity quiet || note "dotnet format reported changes (run: dotnet format)"
  echo "==> dotnet test"; dotnet test "$@"
  ran_any=1
elif [ -f Package.swift ]; then
  have swift || fail_missing
  if have swiftformat; then echo "==> swiftformat --lint"; swiftformat --lint .; else note "swiftformat not installed"; fi
  echo "==> swift test"; swift test "$@"
  ran_any=1
elif [ -f package.json ]; then
  if have npx && [ -f .prettierrc ] || [ -f .prettierrc.json ] || grep -q '"prettier"' package.json 2>/dev/null; then echo "==> prettier --check"; npx prettier --check .; else note "prettier not configured"; fi
  if {{ ls eslint.config.* .eslintrc* 2>/dev/null || true; }} | grep -q .; then echo "==> eslint"; npx eslint .; else note "eslint not configured"; fi
  echo "==> npm test"; npm test -- "$@"
  ran_any=1
elif [ -f pyproject.toml ] || [ -f requirements.txt ] || [ -f setup.py ]; then
  if have ruff; then echo "==> ruff format --check"; ruff format --check .; echo "==> ruff check"; ruff check .; else note "ruff not installed"; fi
  have pytest || have python || fail_missing
  echo "==> pytest"; python -m pytest "$@"
  ran_any=1
fi

if [ "$ran_any" = 0 ]; then
  fail_missing
fi

echo "FACTORY-CHECK PASSED"
"###,
        stack = stack,
    )
}

/// Adapter text for a stack: the embedded first-class script when one
/// exists, otherwise the generic stub parameterized by stack name.
/// Returns the text plus whether it is first-class.
pub(crate) fn adapter_text(stack: &str) -> (String, bool) {
    match adapter_for(stack) {
        Some(adapter) => (adapter.to_string(), true),
        None => (generic_adapter(stack), false),
    }
}

/// Installed stack, detected from the seeded adapter — never assumed.
/// Byte-matches first-class scripts, parses the `# STACK:` marker on
/// templated stubs, and falls back to "rust" for missing or fully custom
/// adapters: seeding never overwrites, so a guess only affects a missing
/// adapter plus the reported stack string.
pub(crate) fn detect_stack(dest: &Path) -> String {
    let body = std::fs::read_to_string(dest.join("scripts/factory-check")).unwrap_or_default();
    for (name, adapter) in [
        ("rust", ADAPTER_RUST),
        ("elixir", ADAPTER_ELIXIR),
        ("node", ADAPTER_NODE),
        ("python", ADAPTER_PYTHON),
        ("go", ADAPTER_GO),
        ("ruby", ADAPTER_RUBY),
        ("php", ADAPTER_PHP),
        ("java", ADAPTER_JAVA),
        ("dotnet", ADAPTER_DOTNET),
        ("swift", ADAPTER_SWIFT),
    ] {
        if body == adapter {
            return name.to_string();
        }
    }
    for line in body.lines() {
        if let Some(name) = line.strip_prefix("# STACK:") {
            let name = name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    "rust".to_string()
}

pub(crate) fn tool_present(name: &str) -> bool {
    std::process::Command::new(name)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub(crate) struct Installer {
    pub(crate) dest: PathBuf,
    pub(crate) installed: Vec<String>,
    pub(crate) kept: Vec<String>,
    pub(crate) warnings: Vec<String>,
    pub(crate) json: bool,
}

impl Installer {
    pub(crate) fn say(&self, line: &str) {
        if !self.json {
            println!("{line}");
        }
    }

    pub(crate) fn warn(&mut self, line: &str) {
        eprintln!("{line}");
        self.warnings.push(line.to_string());
    }

    /// Write `content` to `rel` unless it already exists. Never overwrites.
    pub(crate) fn seed(&mut self, rel: &str, content: &str) {
        let target = self.dest.join(rel);
        if target.exists() {
            self.kept.push(rel.to_string());
            self.say(&format!("keep: {rel} exists, not overwriting"));
            return;
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                self.warn(&format!("WARN: cannot create {}: {e}", parent.display()));
                return;
            }
        }
        match std::fs::write(&target, content) {
            Ok(()) => {
                self.installed.push(rel.to_string());
                self.say(&format!("install: {rel}"));
            }
            Err(e) => self.warn(&format!("WARN: cannot write {rel}: {e}")),
        }
    }

    pub(crate) fn seed_executable(&mut self, rel: &str, content: &str) {
        // Only chmod what was newly installed: a kept file is reported as
        // untouched, so its permissions must stay untouched too. (A present
        // but non-executable adapter is --fix territory: doctor R3b.)
        let fresh = !self.dest.join(rel).exists();
        self.seed(rel, content);
        if !fresh {
            return;
        }
        #[cfg(unix)]
        {
            let target = self.dest.join(rel);
            if target.exists() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
            }
        }
    }

    pub(crate) fn ensure_labels(&mut self, gh_ok: bool) {
        if !gh_ok {
            self.say(
                "skip: gh not authenticated — copy .github/ISSUE_TEMPLATE manually and create labels (spec, epic, ticket, ready, running, review, accepted, integrated, blocked, spec-approved)",
            );
            return;
        }
        let mut failed = false;
        for (name, color, desc) in LABELS {
            let created = std::process::Command::new("gh")
                .args([
                    "label",
                    "create",
                    name,
                    "--color",
                    color,
                    "--description",
                    desc,
                ])
                .current_dir(&self.dest)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if created {
                continue;
            }
            let edited = std::process::Command::new("gh")
                .args([
                    "label",
                    "edit",
                    name,
                    "--color",
                    color,
                    "--description",
                    desc,
                ])
                .current_dir(&self.dest)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if !edited {
                failed = true;
            }
        }
        if failed {
            self.warn("WARN: some labels could not be ensured via gh — create them from the factory protocol set manually");
        } else {
            self.say("labels: ensured factory label set");
        }
    }

    pub(crate) fn finish_dirs_and_markers(&mut self) {
        for d in [
            "factory/.cache",
            "docs/product",
            "docs/architecture",
            "docs/adr",
            "docs/runbooks",
            "scripts",
        ] {
            let _ = std::fs::create_dir_all(self.dest.join(d));
        }
        // gitignore cache entry (created when absent, appended when present)
        let gi = self.dest.join(".gitignore");
        if gi.is_file() {
            let body = std::fs::read_to_string(&gi).unwrap_or_default();
            if !body.contains("factory/.cache/") {
                let mut body = body;
                if !body.ends_with('\n') {
                    body.push('\n');
                }
                body.push_str("factory/.cache/\n");
                if std::fs::write(&gi, body).is_ok() {
                    self.installed.push(".gitignore".to_string());
                    self.say("install: .gitignore (factory/.cache/)");
                }
            }
        } else if std::fs::write(&gi, "factory/.cache/\n").is_ok() {
            self.installed.push(".gitignore".to_string());
            self.say("install: .gitignore (factory/.cache/)");
        } else {
            self.warn("WARN: cannot create .gitignore");
        }
        // version marker (always records the running binary's version)
        let want = env!("CARGO_PKG_VERSION");
        let vf = self.dest.join(".factory-version");
        let cur = std::fs::read_to_string(&vf).unwrap_or_default();
        if cur.trim() != want {
            if std::fs::write(&vf, format!("{want}\n")).is_ok() {
                self.installed.push(".factory-version".to_string());
                self.say("install: .factory-version");
            }
        } else {
            self.kept.push(".factory-version".to_string());
        }
    }
}

/// Seed every project-local file init owns (prompts, skills, adapter,
/// AGENTS header, glossary, docs, issue templates, dirs + markers).
/// Shared by `init`/`update` and `doctor --fix` so repair re-seeds through
/// init's own path. Seeded files never overwrite: existing files are kept,
/// which is what makes both init and --fix idempotent. Exception: the two
/// markers in finish_dirs_and_markers (.factory-version is always rewritten
/// to the running binary's version; .gitignore gains the cache entry) —
/// both are recorded in `installed` so --fix can report them. No gh calls
/// in here — label management stays in run_init so --fix never touches issues.
pub(crate) fn seed_project_local(
    ins: &mut Installer,
    stack: &str,
    cmd: &str,
    skill_root: &Path,
    global_skills: bool,
) {
    // --- prompts ---
    ins.seed(".pi/prompts/plan.md", PROMPT_PLAN);
    ins.seed(".pi/prompts/build.md", PROMPT_BUILD);
    ins.seed(".pi/prompts/review.md", PROMPT_REVIEW);
    ins.seed(".pi/prompts/handoff.md", PROMPT_HANDOFF);

    // --- skills (hermetic; never overwrite existing) ---
    for (rel, content) in SKILLS {
        let target = skill_root.join(rel);
        let display = if global_skills {
            format!("~/.agents/skills/{rel}")
        } else {
            format!(".agents/skills/{rel}")
        };
        if target.exists() {
            ins.kept.push(display.clone());
            ins.say(&format!("keep: {display} exists, not overwriting"));
            continue;
        }
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&target, content) {
            Ok(()) => {
                ins.installed.push(display.clone());
                ins.say(&format!("install: {display}"));
            }
            Err(e) => ins.warn(&format!("WARN: cannot write {display}: {e}")),
        }
    }

    // --- check adapter for the stack (first-class script, else generic stub) ---
    let (text, first_class) = adapter_text(stack);
    ins.seed_executable("scripts/factory-check", &text);
    if cmd == "init" {
        if first_class {
            ins.say(&format!("check adapter: {stack}"));
        } else {
            ins.say(&format!(
                "check adapter: {stack} (generic stub — edit scripts/factory-check to wire your runner)"
            ));
        }
    }

    // --- AGENTS.md header (marker-based merge) ---
    let agents = ins.dest.join("AGENTS.md");
    match std::fs::read_to_string(&agents) {
        Ok(body) if body.contains("factory:header:start") => {
            ins.kept.push("AGENTS.md".to_string());
            ins.say("keep: AGENTS.md already has factory header");
        }
        Ok(body) => {
            let merged = format!("{AGENTS_HEADER}\n{body}");
            match std::fs::write(&agents, merged) {
                Ok(()) => {
                    ins.installed.push("AGENTS.md".to_string());
                    ins.say("merged: factory header prepended to AGENTS.md (review the join)");
                }
                Err(e) => ins.warn(&format!("WARN: cannot merge AGENTS.md: {e}")),
            }
        }
        Err(_) => ins.seed("AGENTS.md", AGENTS_HEADER),
    }

    // --- glossary + docs skeleton (only if missing) ---
    ins.seed("GLOSSARY.md", GLOSSARY);
    ins.seed("docs/README.md", DOCS_README);

    // --- issue templates (local files; gh only needed for labels) ---
    ins.seed(".github/ISSUE_TEMPLATE/spec.yml", ISSUE_SPEC);
    ins.seed(".github/ISSUE_TEMPLATE/ticket.yml", ISSUE_TICKET);

    // --- agent-role templates (herdr config dir; hc resolves them by name) ---
    seed_agent_templates(ins);

    ins.finish_dirs_and_markers();
}

/// Seed herdr-core role templates (`implementer`, `reviewer`) into the
/// herdr config dir. Runs on both init and update through
/// seed_project_local; never overwrites a customized template.
pub(crate) fn seed_agent_templates(ins: &mut Installer) {
    let dir = herdr_templates_dir();
    for (name, content) in HC_TEMPLATES {
        let target = dir.join(name);
        let display = format!("{}/{}", dir.display(), name);
        if target.exists() {
            ins.kept.push(display.clone());
            ins.say(&format!("keep: {display} exists, not overwriting"));
            continue;
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            ins.warn(&format!("WARN: cannot create {}: {e}", dir.display()));
            return;
        }
        match std::fs::write(&target, content) {
            Ok(()) => {
                ins.installed.push(display.clone());
                ins.say(&format!("install: {display}"));
            }
            Err(e) => ins.warn(&format!("WARN: cannot write {display}: {e}")),
        }
    }
}

// --- bounded guided mode (ticket #49, spec #45) ----------------------------
//
// `factory init --interactive` asks at most two numbered stdin questions
// (stack, skills location) with plain text and no new dependencies. It
// also engages automatically when detection found several stacks and
// stdin is an interactive terminal. Machine-readable mode (--json) and
// piped/non-terminal stdin never prompt and never block: the gate below
// refuses before any read, so scripts and CI cannot hang. Each question
// reads exactly one line with no retry loop; empty, invalid, or EOF
// input falls back to the default (the detection winner for stacks).

/// Stack choices in detection-precedence order plus the generic fallback.
/// Stable: tests address options by number (node is 9, generic is 11).
pub(crate) const INTERACTIVE_STACKS: &[&str] = &[
    "rust", "go", "elixir", "ruby", "java", "php", "dotnet", "swift", "node", "python", "generic",
];

/// Skills-location choices: index 0 is project-local, index 1 is global.
/// The default index follows the `--global-skills` flag.
pub(crate) const INTERACTIVE_SKILLS: &[&str] =
    &["project (.agents/skills)", "global (~/.agents/skills)"];

/// Parse one choice line into a 0-based option index. Empty, unparseable,
/// or out-of-range input falls back to `default_idx` — prompting never
/// retries, so a question is always exactly one read and one answer.
pub(crate) fn parse_choice_line(line: &str, n_options: usize, default_idx: usize) -> usize {
    let t = line.trim();
    if t.is_empty() {
        return default_idx;
    }
    match t.parse::<usize>() {
        Ok(n) if n >= 1 && n <= n_options => n - 1,
        _ => default_idx,
    }
}

/// True when stdin may be prompted: a real terminal, or the test-only
/// `FACTORY_FORCE_TTY` seam (piped-stdin tests use it to simulate a
/// terminal; the single `read_line` still returns immediately on EOF, so
/// even forced runs can never hang waiting for an answer).
pub(crate) fn stdin_is_interactive() -> bool {
    if std::env::var_os("FACTORY_FORCE_TTY").is_some() {
        return true;
    }
    std::io::IsTerminal::is_terminal(&std::io::stdin())
}

/// Ask one numbered question on stderr, reading exactly one stdin line.
/// Returns the 0-based index of the chosen option (`default_idx` on
/// empty/invalid/EOF). Prompts go to stderr so stdout stays clean for
/// automation; callers gate on `!json && stdin_is_interactive()` first.
pub(crate) fn prompt_numbered(title: &str, options: &[&str], default_idx: usize) -> usize {
    use std::io::Write;
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{title}");
    for (i, opt) in options.iter().enumerate() {
        let marker = if i == default_idx { " (default)" } else { "" };
        let _ = writeln!(err, "  {}) {opt}{marker}", i + 1);
    }
    let _ = write!(err, "Enter a number [{}]: ", default_idx + 1);
    let _ = err.flush();
    drop(err);
    let mut line = String::new();
    match std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line) {
        Ok(_) => parse_choice_line(&line, options.len(), default_idx),
        Err(_) => default_idx,
    }
}

pub fn run_init(
    json: bool,
    stack: Option<&str>,
    mut global_skills: bool,
    pin: Option<&str>,
    cmd: &str,
    interactive: bool,
) -> InitOutput {
    let dest = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // No explicit stack: detect from the project and report the evidence.
    // Explicit `--stack` (even unknown) always wins over detection.
    let (mut stack_owned, detected): (String, Option<DetectedStack>) = match stack {
        Some(s) => (s.to_string(), None),
        None => {
            let d = detect_project_stack(&dest);
            (d.stack.clone(), Some(d))
        }
    };
    // --- bounded guided mode (ticket #49): resolve at most two answers ---
    // Init only, never under --json or piped stdin (the gate refuses
    // before any read, so scripts and CI cannot hang). The stack question
    // runs when flagged, or automatically when detection found several
    // stacks — ambiguity is surfaced, never guessed silently. The skills
    // question runs only when flagged. Explicit `--stack` always wins.
    let mut asked_stack = false;
    let mut asked_skills = false;
    if cmd == "init" && !json && stdin_is_interactive() {
        let ambiguous = detected
            .as_ref()
            .map(|d| d.markers.len() > 1)
            .unwrap_or(false);
        if stack.is_none() && (interactive || ambiguous) {
            let winner = detected
                .as_ref()
                .map(|d| d.stack.as_str())
                .unwrap_or("generic");
            let default_idx = INTERACTIVE_STACKS
                .iter()
                .position(|s| *s == winner)
                .unwrap_or(INTERACTIVE_STACKS.len() - 1);
            let idx = prompt_numbered("Select a stack", INTERACTIVE_STACKS, default_idx);
            asked_stack = true;
            stack_owned = INTERACTIVE_STACKS[idx].to_string();
        }
        if interactive {
            let default_idx = if global_skills { 1 } else { 0 };
            let idx = prompt_numbered(
                "Where should skills be installed?",
                INTERACTIVE_SKILLS,
                default_idx,
            );
            asked_skills = true;
            global_skills = idx == 1;
        }
    }
    let stack: &str = &stack_owned;
    let dest = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut ins = Installer {
        dest: dest.clone(),
        installed: Vec::new(),
        kept: Vec::new(),
        warnings: Vec::new(),
        json,
    };

    // --- prerequisites (warn, don't fail) ---
    let gh_present = tool_present("gh");
    if !gh_present {
        ins.warn(
            "WARN: gh CLI not found — issue templates/labels will be skipped. Install: https://cli.github.com",
        );
    }
    if !tool_present("herdr") {
        ins.warn(
            "WARN: herdr not found — install from https://herdr.dev then run: herdr integration install pi",
        );
    }

    // --- local tree: init's own seeding path (shared with doctor --fix) ---
    let skill_root = if global_skills {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        Path::new(&home).join(".agents/skills")
    } else {
        dest.join(".agents/skills")
    };
    seed_project_local(&mut ins, stack, cmd, &skill_root, global_skills);

    // First-run state: a fresh project must answer `status` and pass the
    // doctor `state-dirs` check straight after init. An empty ledger is
    // created only when absent — an existing ledger is never touched.
    {
        let state = dispatch_state_dir();
        if std::fs::create_dir_all(&state).is_ok() {
            let ledger = ledger_path(&state);
            if !ledger.exists() && std::fs::write(&ledger, "{\"attempts\":[]}\n").is_ok() {
                ins.installed
                    .push("factory/.state/dispatch.json".to_string());
                ins.say("install: factory/.state/dispatch.json (empty dispatch ledger)");
            }
        }
    }

    // Report what detection found (explicit stacks need no explanation).
    let mut detected_from: Option<String> = None;
    if let Some(d) = detected {
        detected_from = Some(d.evidence.clone());
        if cmd == "init" {
            ins.say(&format!("detected stack: {stack} ({})", d.evidence));
            let others: Vec<&str> = d
                .markers
                .iter()
                .filter(|m| !m.starts_with(&format!("{stack} (")))
                .map(|m| m.as_str())
                .collect();
            if !others.is_empty() {
                ins.say(&format!(
                    "note: also found {}; using {stack} — pass --stack to override",
                    others.join(", ")
                ));
            }
            if d.markers.is_empty() {
                ins.warn(
                    "WARN: no stack markers found — seeded generic check adapter (edit scripts/factory-check to wire your runner)",
                );
            }
        }
    }

    // Guided answers are reported only when a question was actually asked,
    // so unflagged non-interactive output stays byte-for-byte unchanged.
    if asked_stack {
        ins.say(&format!("selected stack: {stack}"));
    }
    if asked_skills {
        ins.say(&format!(
            "skills location: {}",
            if global_skills {
                "global (~/.agents/skills)"
            } else {
                "project (.agents/skills)"
            }
        ));
    }

    // --- labels (best effort via gh) ---
    let authed = gh_present
        && std::process::Command::new("gh")
            .args(["auth", "status"])
            .current_dir(&dest)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    if gh_present && !authed {
        ins.say(
            "skip: gh not authenticated — copy .github/ISSUE_TEMPLATE manually and create labels from the factory protocol set",
        );
    } else {
        ins.ensure_labels(authed);
    }

    if let Some(tag) = pin {
        ins.say(&format!(
            "pin: {tag} acknowledged (this binary carries embedded templates; network refresh is out of scope — nothing is persisted)"
        ));
    }

    let done = cmd;
    ins.say(&format!(
        "factory {done} done ({stack}). Next: run `factory ui` to open the board, then fill GLOSSARY.md, file an epic issue, /plan."
    ));
    ins.say(
        "init is idempotent and never overwrites existing files; delete a file to force refresh.",
    );

    InitOutput {
        stack: stack.to_string(),
        detected_from,
        installed: ins.installed,
        kept: ins.kept,
        warnings: ins.warnings,
    }
}
