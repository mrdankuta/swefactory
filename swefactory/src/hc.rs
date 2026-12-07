//! herdr-core (`hc`) sidecar seam: persistent terminals, presence (OSC 7501), peeks.

use super::*;

/// Dry-run announce for the persistent-terminal experiment so the survey
/// names the execution mode it would have used.
pub(crate) fn dry_run_implement_line(
    persistent_terminal: bool,
    on_machine: Option<&str>,
    ticket: u64,
) -> String {
    if !persistent_terminal {
        return String::new();
    }
    let name = hc_terminal_name(ticket, "impl", 1);
    match on_machine {
        Some(m) => format!(" (persistent terminal on {m}: hc run --bg --on {m} --name {name})",),
        None => format!(" (persistent terminal: hc run --bg --name {name})",),
    }
}

/// Persistent-terminal name for one phase attempt (ticket #125): `hc`
/// names allow 1-32 chars of lowercase alnum, `-`, `_`.
pub(crate) fn hc_terminal_name(ticket: u64, phase: &str, attempt_no: u64) -> String {
    let raw = format!("t{ticket}-{phase}-a{attempt_no}");
    let mut name: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    name.truncate(32);
    while name.ends_with('-') {
        name.pop();
    }
    if name.is_empty() {
        name.push('t');
    }
    name
}

/// Lenient address extraction from `hc run --bg` output (text or JSON):
/// prefer a `terminal`/`address`/`id`/`name` field, else the last
/// whitespace token, else the name we launched with.
pub(crate) fn hc_extract_address(stdout: &str, fallback: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout) {
        for key in ["terminal", "address", "id", "name"] {
            if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    stdout
        .split_whitespace()
        .last()
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Recursive JSON search for a numeric `exit_code` (walking objects and
/// arrays): `hc get` shapes are versioned, so never assume a layout.
pub(crate) fn hc_find_exit_code(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Object(m) => {
            if let Some(n) = m.get("exit_code").and_then(|x| x.as_i64()) {
                return Some(n);
            }
            m.values().find_map(hc_find_exit_code)
        }
        serde_json::Value::Array(a) => a.iter().find_map(hc_find_exit_code),
        _ => None,
    }
}

/// First-message delivery from `hc get` output (ticket #126): a sent
/// launch task counts the agent as working; an unsent one (`sent: false`)
/// means the task never arrived (e.g. a trust dialog holds the screen).
/// `None` when the shape carries no delivery record — proceed leniently.
pub(crate) fn hc_first_message_sent(value: &serde_json::Value) -> Option<bool> {
    match value {
        serde_json::Value::Object(m) => {
            if let Some(sent) = m
                .get("first_message")
                .and_then(|f| f.get("sent"))
                .and_then(|s| s.as_bool())
            {
                return Some(sent);
            }
            m.values().find_map(hc_first_message_sent)
        }
        serde_json::Value::Array(a) => a.iter().find_map(hc_first_message_sent),
        _ => None,
    }
}
/// Finished is the only lifecycle word that ends a wait; agent status
/// words (idle/working/done/...) never collide with it.
/// True when any terminal record in the JSON reports `state: finished`.
/// Finished is the only lifecycle word that ends a wait; agent status
/// words (idle/working/done/...) never collide with it.
pub(crate) fn hc_terminal_finished(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(m) => {
            if m.get("state").and_then(|x| x.as_str()) == Some("finished") {
                return true;
            }
            m.values().any(hc_terminal_finished)
        }
        serde_json::Value::Array(a) => a.iter().any(hc_terminal_finished),
        _ => false,
    }
}

/// Run one phase (implement only, ticket #125) inside a persistent `hc`
/// terminal instead of a one-shot subprocess:
/// `hc run --bg --name <name> --cwd <wt> -- <program> <args...>`, then
/// `hc wait` bounded by `timeout`, then `hc read` + `hc get` for output
/// and exit code. The terminal outlives the dispatcher either way: the
/// address is logged and printed so a human can `hc attach` it.
///
/// Expiry deliberately leaves the terminal running (kill-vs-keep policy
/// is decided in #129): the attempt resumes next pass and may spawn a
/// successor, so the log always names the orphaned address for cleanup.
/// `hc` missing or unparseable is a loud Failure, never silent fallback —
/// the experiment flag must mean the experiment ran.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_phase_hc(
    program: &str,
    args: &[&str],
    cwd: &std::path::Path,
    slot: &str,
    log: &std::path::Path,
    phase: &str,
    attempt_id: u64,
    ticket: u64,
    attempt_no: u64,
    timeout: std::time::Duration,
    on_machine: Option<&str>,
    terminal_out: &mut String,
) -> PhaseResult {
    append_log_append(
        log,
        &format!("--- {phase} {slot} running in persistent terminal ---\n"),
    );
    // Terminal names stay short and ticket-readable (`t11-impl-a1`);
    // the phase label keeps its ledger spelling in log lines.
    let name_phase = if phase == "implement" { "impl" } else { phase };
    let name = hc_terminal_name(ticket, name_phase, attempt_no);
    let hc = hc_bin();
    // Remote preflight (ticket #128): the machine must be known to the
    // core before anything spawns there. Lenient shape check — the
    // machine name must appear in `hc machine ls` output.
    if let Some(m) = on_machine {
        let ls = Command::new(&hc).args(["machine", "ls"]).output();
        let known = ls
            .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains(m))
            .unwrap_or(false);
        if !known {
            let msg = format!(
                "--- {phase} unknown machine {m}: add it first with: hc machine add <target> --name {m} ---\n"
            );
            append_log_append(log, &msg);
            log_event(log, attempt_id, ticket, phase, 1);
            return PhaseResult::Failure(msg);
        }
    }
    let mut run_argv = vec![
        "run".to_string(),
        "--bg".to_string(),
        "--json".to_string(),
        "--name".to_string(),
        name.clone(),
    ];
    if let Some(m) = on_machine {
        run_argv.push("--on".to_string());
        run_argv.push(m.to_string());
    }
    run_argv.extend([
        "--cwd".to_string(),
        cwd.to_string_lossy().into_owned(),
        "--".to_string(),
        program.to_string(),
    ]);
    run_argv.extend(args.iter().map(|s| s.to_string()));
    let run_out = match Command::new(&hc).args(&run_argv).output() {
        Ok(o) => o,
        Err(e) => {
            let msg = format!(
                "--- {phase} failed to spawn {hc}: {e} (persistent terminal unavailable) ---\n"
            );
            append_log_append(log, &msg);
            log_event(log, attempt_id, ticket, phase, 1);
            return PhaseResult::Failure(msg);
        }
    };
    if !run_out.status.success() {
        let err = String::from_utf8_lossy(&run_out.stderr).trim().to_string();
        let msg = format!(
            "--- {phase} {hc} run refused (exit {}): {err} ---\n",
            run_out.status.code().unwrap_or(1)
        );
        append_log_append(log, &msg);
        log_event(log, attempt_id, ticket, phase, 1);
        return PhaseResult::Failure(msg);
    }
    let addr = hc_extract_address(String::from_utf8_lossy(&run_out.stdout).trim(), &name);
    let addr_line = format!("persistent terminal {addr} (hc attach {addr} to take over)\n");
    append_log_append(log, &addr_line);
    println!("  implement: {}", addr_line.trim_end());
    terminal_out.push_str(&addr);
    let secs = timeout.as_secs();
    // Readiness gate (ticket #126): the launch carries the task as the
    // first message. `sent: false` means it never arrived (trust dialog,
    // slow startup) — never blindly resend; fail loudly naming the
    // terminal so a human attaches and resolves readiness. Unknown shapes
    // proceed leniently: absence of a delivery record is not evidence.
    let get_once = || {
        Command::new(&hc)
            .args(["get", "--json", &addr])
            .output()
            .ok()
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
    };
    if get_once().as_ref().and_then(hc_first_message_sent) == Some(false) {
        let read_out = Command::new(&hc)
            .args(["read", "--lines", "0", &addr])
            .output();
        let screen = read_out
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if !screen.is_empty() {
            append_log_append(log, &screen);
        }
        let msg = format!(
            "--- {phase} {slot} task not delivered to terminal {addr} (first message unsent — resolve readiness, e.g. a trust dialog, with: hc attach {addr}) ---\n"
        );
        append_log_append(log, &msg);
        log_event(log, attempt_id, ticket, phase, 1);
        return PhaseResult::Failure(msg);
    }
    // Wait loop (ticket #126): a wait can return early as a check-in
    // without the terminal finishing, so re-wait until the terminal
    // reports finished or the total bound expires. Each check-in is
    // logged with elapsed time so the watch pane shows movement.
    // No sleep-poll: `hc wait` blocks; the pause below only spaces
    // iterations when a wait returns instantly (unavailable core).
    let deadline = std::time::Instant::now() + timeout;
    let mut checkins = 0u32;
    let finished = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break false;
        }
        let leg = remaining.min(std::time::Duration::from_secs(180)).as_secs();
        let leg_start = std::time::Instant::now();
        let _ = Command::new(&hc)
            .args(["wait", "--json", &addr, "--timeout", &leg.to_string()])
            .output();
        if get_once().as_ref().is_some_and(hc_terminal_finished) {
            break true;
        }
        if deadline
            .saturating_duration_since(std::time::Instant::now())
            .is_zero()
        {
            break false;
        }
        checkins += 1;
        let elapsed = timeout.as_secs().saturating_sub(remaining.as_secs());
        append_log_append(
            log,
            &format!("--- {phase} {slot} terminal {addr} still running ({elapsed}s elapsed, check-in {checkins}) ---\n"),
        );
        if leg_start.elapsed() < std::time::Duration::from_secs(1) {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    };
    // State comes from `hc get`, never inferred: finished carries the
    // exit code, a still-live terminal means the bound expired.
    let get_json = get_once();
    let read_out = Command::new(&hc)
        .args(["read", "--lines", "0", &addr])
        .output();
    let screen = read_out
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if !screen.is_empty() {
        append_log_append(log, &screen);
        if !screen.ends_with('\n') {
            append_log_append(log, "\n");
        }
    }
    if finished {
        let code = get_json.as_ref().and_then(hc_find_exit_code).unwrap_or(1);
        append_log_append(
            log,
            &format!("--- {phase} {slot} terminal {addr} finished (exit {code}) ---\n"),
        );
        log_event(log, attempt_id, ticket, phase, code as i32);
        if code == 0 {
            PhaseResult::Success(screen)
        } else {
            PhaseResult::Failure(screen)
        }
    } else {
        append_log_append(
                log,
                &format!("--- {phase} {slot} timed out after {secs}s — terminal {addr} left running, resumable ---\n"),
            );
        log_event(log, attempt_id, ticket, phase, 124);
        PhaseResult::TimedOut(screen)
    }
}

/// Live tail of a persistent terminal for `factory log` (ticket #127):
/// `hc read --lines <tail> <addr>`. `None` when `hc` is missing, the
/// terminal is gone, or the read fails — the ledger transcript stays
/// authoritative and callers render a calm note instead of erroring.
pub(crate) fn live_terminal_tail(addr: &str, tail: usize) -> Option<String> {
    let out = Command::new(hc_bin())
        .args(["read", "--lines", &tail.to_string(), addr])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return None;
    }
    Some(text)
}

/// True while an attempt may still be producing output (ticket #127):
/// only then can a recorded terminal have a live tail worth showing.
pub(crate) fn attempt_may_be_live(status: &str) -> bool {
    status.ends_with("_running")
}

// --- agents presence + peek (ticket #136) -------------------------------
// Backend seam for the Herdr-like desktop client: the Tauri shell lists
// terminals, subscribes to events, and snapshots status over the `hc`
// sidecar seam (`hc_bin`, like the existing `pi`/`gh` seams). Presence is
// Program Status Protocol only (OSC 7501 sequences in the terminal
// screen) and is never inferred from exit codes, log text, or liveness.
//
// Window lifecycle: closing the window only detaches peek sessions —
// terminals keep running in the core. Reopening resyncs via snapshot
// (list) + replay (presence re-read per terminal screen).

/// Agent presence from the Program Status Protocol (OSC 7501), and only
/// from there: no other signal may construct this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentPresence {
    Working,
    Blocked,
    Done,
}

/// Parse the latest OSC 7501 status in terminal screen text:
/// `ESC ] 7501 ; status=<working|blocked|done>` terminated by BEL or ST.
/// Returns `None` when no well-formed sequence is present — callers show
/// "unknown", never a guess. Matching is case-insensitive on the value;
/// unknown values are ignored (a later well-formed one still wins).
pub fn parse_osc7501_status(screen: &str) -> Option<AgentPresence> {
    let bytes = screen.as_bytes();
    let mut found: Option<AgentPresence> = None;
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b']' {
            let mut j = i + 2;
            while j < bytes.len()
                && bytes[j] != 0x07
                && !(bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\')
            {
                j += 1;
            }
            if j < bytes.len() {
                let end = j;
                let body = &screen[i + 2..end.min(screen.len())];
                if let Some(status) = parse_osc7501_body(body) {
                    found = Some(status);
                }
                i = end;
            } else {
                // Unterminated trailing sequence: still try the tail.
                let body = &screen[i + 2..];
                if let Some(status) = parse_osc7501_body(body) {
                    found = Some(status);
                }
                break;
            }
        }
        i += 1;
    }
    found
}

/// One `7501;...` parameter body: accept `status=<value>` among
/// semicolon-separated params, case-insensitive on the value.
pub(crate) fn parse_osc7501_body(body: &str) -> Option<AgentPresence> {
    let (code, rest) = body.split_once(';')?;
    if code.trim() != "7501" {
        return None;
    }
    for param in rest.split(';') {
        let (k, v) = param.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("status") {
            return match v.trim().to_ascii_lowercase().as_str() {
                "working" => Some(AgentPresence::Working),
                "blocked" => Some(AgentPresence::Blocked),
                "done" => Some(AgentPresence::Done),
                _ => None,
            };
        }
    }
    None
}

/// One live terminal as the agents sidebar shows it. `presence` is
/// `None` until an OSC 7501 sequence has been observed on its screen.
/// `seen_done` records that a Done badge was shown and acknowledged, so
/// it clears; `attached` is whether a peek session streams this terminal.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentTerminal {
    pub address: String,
    pub name: String,
    pub presence: Option<AgentPresence>,
    pub seen_done: bool,
    pub attached: bool,
}

impl AgentTerminal {
    pub fn new(address: &str, name: &str) -> Self {
        AgentTerminal {
            address: address.to_string(),
            name: name.to_string(),
            presence: None,
            seen_done: false,
            attached: false,
        }
    }

    /// A Done badge shows at most once: after `mark_done_seen` the row
    /// reads as cleared (presence stays recorded, display drops it).
    pub fn mark_done_seen(&mut self) {
        if self.presence == Some(AgentPresence::Done) {
            self.seen_done = true;
        }
    }

    /// Display presence: seen-Done clears to unknown.
    pub fn display_presence(&self) -> Option<AgentPresence> {
        match self.presence {
            Some(AgentPresence::Done) if self.seen_done => None,
            other => other,
        }
    }

    /// Blocked rows stand out: they sort first in the sidebar.
    pub fn is_blocked(&self) -> bool {
        self.display_presence() == Some(AgentPresence::Blocked)
    }
}

/// Lenient terminal-list parse (snapshot half of resync): accepts an
/// array of address strings or objects with a `terminal`/`address`/
/// `name`/`id` field, or an object holding such an array under
/// `terminals`/`items`/`data`. Unparseable input reads as no terminals,
/// never an error — the sidebar renders empty, not broken.
pub fn parse_hc_terminal_list(stdout: &str) -> Vec<(String, String)> {
    let value: serde_json::Value = match serde_json::from_str(stdout) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let items: Vec<&serde_json::Value> = match &value {
        serde_json::Value::Array(a) => a.iter().collect(),
        serde_json::Value::Object(m) => m
            .get("terminals")
            .or_else(|| m.get("items"))
            .or_else(|| m.get("data"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            serde_json::Value::String(s) if !s.is_empty() => Some((s.clone(), s.clone())),
            serde_json::Value::Object(m) => {
                let addr = ["terminal", "address", "id"]
                    .iter()
                    .find_map(|k| m.get(*k))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())?;
                let name = m
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(addr);
                Some((addr.to_string(), name.to_string()))
            }
            _ => None,
        })
        .collect()
}

/// Snapshot (list) + replay (presence per terminal screen): the whole
/// reopen path. `screens` maps terminal address to its current screen
/// text (`hc read` output); presence is parsed from OSC 7501 only.
/// Previously seen-Done rows stay cleared across resyncs.
pub fn agents_resync(
    list_json: &str,
    screens: &std::collections::HashMap<String, String>,
    previously_seen_done: &std::collections::HashSet<String>,
) -> Vec<AgentTerminal> {
    let mut terms: Vec<AgentTerminal> = parse_hc_terminal_list(list_json)
        .into_iter()
        .map(|(address, name)| {
            let mut t = AgentTerminal::new(&address, &name);
            if let Some(screen) = screens.get(&address) {
                t.presence = parse_osc7501_status(screen);
            }
            if previously_seen_done.contains(&address) && t.presence == Some(AgentPresence::Done) {
                t.seen_done = true;
            }
            t
        })
        .collect();
    sort_agents_sidebar(&mut terms);
    terms
}

/// Sidebar order: blocked stands out first, then working, then done
/// (uncleared), then unknown — stable within each band.
pub fn sort_agents_sidebar(terms: &mut [AgentTerminal]) {
    terms.sort_by_key(|t| match t.display_presence() {
        Some(AgentPresence::Blocked) => 0,
        Some(AgentPresence::Working) => 1,
        Some(AgentPresence::Done) => 2,
        None => 3,
    });
}

/// Click-to-peek attach: streams the live terminal inline. Attaching
/// twice is a clean no-op.
pub fn peek_attach(term: &mut AgentTerminal) {
    term.attached = true;
}

/// Detach a peek session: stops streaming, terminal keeps running.
/// Detaching a non-attached row is a clean no-op.
pub fn peek_detach(term: &mut AgentTerminal) {
    term.attached = false;
}

/// Close-the-window path: detach every peek session. Terminals keep
/// running in the core — this function never kills anything; it only
/// flips stream flags so reopen can resync from a clean slate.
pub fn detach_all_peeks(terms: &mut [AgentTerminal]) {
    for t in terms {
        t.attached = false;
    }
}

/// Live screen for one peeked terminal (`hc read --lines 0 <addr>`).
/// `None` when the read fails or is empty — the peek pane renders a
/// calm note instead of erroring; the ledger stays authoritative.
pub fn peek_read(addr: &str) -> Option<String> {
    let out = Command::new(hc_bin())
        .args(["read", "--lines", "0", addr])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if text.trim().is_empty() {
        return None;
    }
    Some(text)
}

/// Raw `hc ls` output for the shell's agents sidebar (ticket #156).
/// `None` when the core is unreachable — the sidebar renders every
/// known terminal without presence rather than erroring. Overridable
/// via FACTORY_HC_BIN for hermetic tests.
pub fn hc_terminal_list_json() -> Option<String> {
    let out = Command::new(hc_bin()).args(["ls"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}
