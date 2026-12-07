//! Outcome figures, reconcile metrics, and the shared time/date helpers.

use super::*;

// ---------------------------------------------------------------------------
// OUTCOME FIGURES (ticket #57, spec #56)
//
// One pure computation seam: assembled loop history in, per-ticket figures
// out. All fetching stays behind the read paths the reconcile view already
// uses; this section performs no network, filesystem, or tracker calls —
// it observes only its argument. Cycle time is issue creation (signal) to
// the landing merge; attempt minutes are per-attempt finish-minus-start.
// Tickets not yet landed yield blanks (None) for landed figures, never
// guesses; attempts with missing timestamps yield blanks for minutes.
// Cost is explicitly absent: `OUTCOME_COST_TEXT` states it plainly, never
// zero-filled, until the session-id join lands as separate instrumentation.
// ---------------------------------------------------------------------------

/// Caveat that ships in the output copy with every autonomy verdict:
/// manual work outside the loop is invisible to the rule.
/// Single source: the rule and its caveat change together or not at all.
pub const OUTCOME_AUTONOMY_CAVEAT: &str = "manual work outside the loop is invisible to the rule";

/// Plain statement carried where a cost figure would go. Spend tracking
/// needs the session-id join (separate, later instrumentation decision),
/// so cost is reported as not-yet-wired, never zero.
pub const OUTCOME_COST_TEXT: &str = "spend tracking not yet wired";

/// A timeline signal reduced to what the autonomy rule observes.
/// Assembled by the caller from issue timeline events; the computation
/// never fetches them itself.
#[derive(Debug, Clone, PartialEq)]
pub enum OutcomeSignal {
    Clarification,
    Blocked,
    Other,
}

/// One dispatch attempt row, assembled by the caller from the ledger.
/// `None` timestamps mean the log has rotated or was never written:
/// minutes read as blank, never interpolated.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeAttemptInput {
    pub attempt_no: u64,
    pub started_epoch_secs: Option<i64>,
    pub finished_epoch_secs: Option<i64>,
    /// First-review accept for this attempt, sourced from the persisted
    /// logs and issue-posted reports (never ephemeral temp files).
    pub review_accepted: bool,
}

/// Assembled loop history for one ticket: attempt rows, timeline signals,
/// and merge dates. Plain data in, figures out — no I/O inside.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeHistoryInput {
    pub ticket: u64,
    /// Issue creation: the signal end of the signal-to-production span.
    pub signal_epoch_secs: i64,
    /// Landing merge: `None` while the ticket has not landed yet.
    pub landed_epoch_secs: Option<i64>,
    pub attempts: Vec<OutcomeAttemptInput>,
    /// Timeline events reduced to rule-observed signals.
    pub signals: Vec<OutcomeSignal>,
}

/// Per-attempt machine minutes. `None` means the attempt's logs are
/// missing — a gap, not a zero.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutcomeAttemptMinutes {
    pub attempt_no: u64,
    pub minutes: Option<f64>,
}

/// Per-ticket outcome figures. `None` fields are blanks for unlanded or
/// unlogged history, never guesses.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutcomeFigures {
    pub ticket: u64,
    /// Signal-to-production cycle time in days. Blank until landed.
    pub cycle_days: Option<f64>,
    pub attempt_minutes: Vec<OutcomeAttemptMinutes>,
    /// Sum of per-attempt minutes. Blank when any attempt's logs are
    /// missing — a partial sum would read as a confident total.
    pub total_attempt_minutes: Option<f64>,
    pub autonomous: bool,
    pub autonomy_verdict: &'static str,
    pub autonomy_caveat: &'static str,
    pub cost_text: &'static str,
}

/// The single named autonomy predicate (spec #56): one attempt,
/// first-review accept, no clarification or blocked signals. Landing is
/// deliberately not part of the rule: unlanded tickets blank their landed
/// figures while the verdict still follows this predicate exactly.
/// Pure over its argument: no network, filesystem, or tracker calls.
pub fn is_autonomous(history: &OutcomeHistoryInput) -> bool {
    if history.attempts.len() != 1 {
        return false;
    }
    if !history.attempts[0].review_accepted {
        return false;
    }
    !history
        .signals
        .iter()
        .any(|s| matches!(s, OutcomeSignal::Clarification | OutcomeSignal::Blocked))
}

/// Turn assembled loop history into per-ticket outcome figures.
/// Pure over its argument: no network, filesystem, or tracker calls.
pub fn outcome_figures(history: &OutcomeHistoryInput) -> OutcomeFigures {
    let cycle_days = match history.landed_epoch_secs {
        Some(landed) if landed >= history.signal_epoch_secs => {
            Some((landed - history.signal_epoch_secs) as f64 / 86_400.0)
        }
        _ => None,
    };
    let attempt_minutes: Vec<OutcomeAttemptMinutes> = history
        .attempts
        .iter()
        .map(|a| {
            let minutes = match (a.started_epoch_secs, a.finished_epoch_secs) {
                (Some(started), Some(finished)) if finished >= started => {
                    Some((finished - started) as f64 / 60.0)
                }
                _ => None,
            };
            OutcomeAttemptMinutes {
                attempt_no: a.attempt_no,
                minutes,
            }
        })
        .collect();
    let total_attempt_minutes =
        if attempt_minutes.is_empty() || attempt_minutes.iter().any(|m| m.minutes.is_none()) {
            None
        } else {
            Some(
                attempt_minutes
                    .iter()
                    .map(|m| m.minutes.unwrap_or(0.0))
                    .sum(),
            )
        };
    let autonomous = is_autonomous(history);
    OutcomeFigures {
        ticket: history.ticket,
        cycle_days,
        attempt_minutes,
        total_attempt_minutes,
        autonomous,
        autonomy_verdict: if autonomous {
            "autonomous"
        } else {
            "not autonomous"
        },
        autonomy_caveat: OUTCOME_AUTONOMY_CAVEAT,
        cost_text: OUTCOME_COST_TEXT,
    }
}

/// One human-readable line carrying the figures, the verdict, its caveat,
/// and the cost statement together — the copy a future view renders.
/// Pure over its argument.
pub fn outcome_human_line(figures: &OutcomeFigures) -> String {
    let cycle = figures
        .cycle_days
        .map(|d| format!("{d:.1} days"))
        .unwrap_or_else(|| "not yet landed".to_string());
    let minutes = figures
        .total_attempt_minutes
        .map(|m| format!("{m:.1} minutes"))
        .unwrap_or_else(|| "logs missing".to_string());
    format!(
        "Ticket #{}: signal-to-production cycle {}, attempt machine minutes {}. Autonomy: {} ({}). Cost: {}.",
        figures.ticket, cycle, minutes, figures.autonomy_verdict, figures.autonomy_caveat,
        figures.cost_text,
    )
}

// ---------------------------------------------------------------------------
// RECONCILE METRICS SECTION (ticket #58, spec #56)
//
// The reconcile view extended with per-ticket outcome figures, computed
// through #57's pure `outcome_figures` seam. Assembly below is the only
// impure part: it reads the live stores behind the read paths reconcile
// already uses — the dispatch ledger (attempt rows + persisted
// transcripts for first-review accept), the issue timeline (`gh issue
// view`: signal date + clarification/blocked markers), and merge history
// (landing date via the drift grep seam). Every fetch failure degrades to
// a gap, never an error; cost stays not-yet-wired, never zero.
// ---------------------------------------------------------------------------

/// Days since the Unix epoch for a civil date (Hinnant's algorithm).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `+HH:MM` / `-HHMM` style zone suffix to seconds east of UTC.
pub(crate) fn parse_tz_offset(s: &str) -> Option<i64> {
    let sign = match s.as_bytes().first() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return None,
    };
    let digits: String = s[1..].chars().filter(|c| *c != ':').collect();
    if digits.len() != 2 && digits.len() != 4 {
        return None;
    }
    let hh: i64 = digits[..2].parse().ok()?;
    let mm: i64 = if digits.len() == 4 {
        digits[2..].parse().ok()?
    } else {
        0
    };
    if hh > 23 || mm > 59 {
        return None;
    }
    Some(sign * (hh * 3_600 + mm * 60))
}

/// Strict ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac][Z|±offset]`)
/// to epoch seconds. A missing zone reads as a gap (`None`): assuming
/// UTC would print a confident span from an imprecise record.
pub(crate) fn parse_iso8601_epoch(s: &str) -> Option<i64> {
    let (date_part, time_part) = s.split_once('T').or_else(|| s.split_once('t'))?;
    let mut d = date_part.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() {
        return None;
    }
    let (clock, offset_secs) = if let Some(t) = time_part
        .strip_suffix('Z')
        .or_else(|| time_part.strip_suffix('z'))
    {
        (t, 0)
    } else {
        let i = time_part.find(['+', '-'])?;
        let (c, z) = time_part.split_at(i);
        (c, parse_tz_offset(z)?)
    };
    let mut c = clock.split(':');
    let hh: i64 = c.next()?.parse().ok()?;
    let mm: i64 = c.next()?.parse().ok()?;
    let ss: i64 = c.next()?.split('.').next()?.parse().ok()?;
    if c.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    Some(days_from_civil(y, m, day) * 86_400 + hh * 3_600 + mm * 60 + ss - offset_secs)
}

/// Epoch seconds from the shapes the loop's own stores emit: bare
/// integers (ledger `started_at`/`finished_at`) and the ISO-8601
/// `createdAt` shape `gh issue view` returns. Anything else is a gap
/// (`None`), never an error.
pub(crate) fn parse_epoch_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    parse_iso8601_epoch(s)
}

/// Inverse of `days_from_civil` (Hinnant's civil-from-days): days since
/// the Unix epoch to (year, month, day). Pure date math, no timezone
/// database: the loop renders UTC everywhere (see `format_stamp_human`).
pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    (y, m, d)
}

/// One human rule for every timestamp the loop shows (ticket #96): epoch
/// seconds (what `now_stamp` writes post-cutover) render as UTC civil
/// `YYYY-MM-DD HH:MM:SS` — the exact shape the bash dispatcher wrote via
/// SQLite `datetime('now')` (also UTC), so both eras read identically.
/// Already-shaped strings pass through untouched; anything else passes
/// through raw (a gap reads as the stored value, never an error).
/// Machine output (`--json`) keeps the raw ledger strings untouched:
/// every machine timestamp *field* stays byte-identical, only human
/// prose (including the prose inside `watch --json` transitions) is
/// formatted.
pub(crate) fn format_stamp_human(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    match s.parse::<i64>() {
        Ok(epoch) => {
            let days = epoch.div_euclid(86_400);
            let clock = epoch.rem_euclid(86_400);
            let (y, m, d) = civil_from_days(days);
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                y,
                m,
                d,
                clock / 3_600,
                (clock % 3_600) / 60,
                clock % 60
            )
        }
        Err(_) => s.to_string(),
    }
}

/// Reduce one `gh issue view --json number,createdAt,labels,comments`
/// document to the signals the autonomy rule observes. Labels reuse the
/// board's existing vocabulary (`blocked`, `needs-info`/`needs-you`);
/// comments match the uppercase signal tokens the loop itself posts to the
/// timeline (`NEEDS_CLARIFICATION`, `BLOCKED`, as in the `FACTORY:`
/// handoff markers). Anything unparseable yields no signals — a gap.
pub(crate) fn outcome_signals_from_view(view: &serde_json::Value) -> Vec<OutcomeSignal> {
    let mut clarification = false;
    let mut blocked = false;
    if let Some(labels) = view.get("labels").and_then(|v| v.as_array()) {
        for label in labels {
            let name = if let Some(s) = label.as_str() {
                s.to_string()
            } else {
                label
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string()
            };
            match name.to_lowercase().as_str() {
                "blocked" => blocked = true,
                "needs-info" | "needs-you" | "clarification" => clarification = true,
                _ => {}
            }
        }
    }
    if let Some(comments) = view.get("comments").and_then(|v| v.as_array()) {
        for comment in comments {
            let body = comment.get("body").and_then(|b| b.as_str()).unwrap_or("");
            if body.contains("NEEDS_CLARIFICATION") {
                clarification = true;
            }
            if body.contains("BLOCKED") {
                blocked = true;
            }
        }
    }
    let mut out = Vec::new();
    if clarification {
        out.push(OutcomeSignal::Clarification);
    }
    if blocked {
        out.push(OutcomeSignal::Blocked);
    }
    out
}

/// Newest commit timestamp on `base` mentioning `#<ticket>` (the same grep
/// seam the drift check uses). No match — or any git failure — reads as
/// unlanded (`None`), never an error.
pub(crate) fn reconcile_landed_epoch(ticket: u64, base: &str) -> Option<i64> {
    let pattern = format!("#{ticket}");
    let out = run_git(&["log", base, "--format=%ct", "--grep", &pattern], None).ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .parse::<i64>()
        .ok()
}

/// Assemble one ticket's loop history from the live stores. First-review
/// accept comes from the persisted transcripts (ledger log plus its
/// sibling review log — never ephemeral temp files), matching the
/// codebase's existing `VERDICT:` read paths. A missing signal date
/// blanks the landing side too: without the signal end, no span is honest.
pub(crate) fn reconcile_history_for(ticket: u64, base: &str) -> OutcomeHistoryInput {
    let state = dispatch_state_dir();
    let ledger = load_ledger(&state);
    let view: Option<serde_json::Value> = run_gh_output(&[
        "issue",
        "view",
        &ticket.to_string(),
        "--json",
        "number,createdAt,labels,comments",
    ])
    .ok()
    .filter(|out| out.status.success())
    .and_then(|out| serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).ok());
    let signal = view
        .as_ref()
        .and_then(|v| v.get("createdAt"))
        .and_then(|c| c.as_str())
        .and_then(parse_epoch_secs);
    let signals = view
        .as_ref()
        .map(outcome_signals_from_view)
        .unwrap_or_default();
    let mut attempts: Vec<OutcomeAttemptInput> = ledger
        .attempts
        .iter()
        .filter(|a| a.ticket == ticket)
        .map(|a| OutcomeAttemptInput {
            attempt_no: a.attempt_no,
            started_epoch_secs: parse_epoch_secs(&a.started_at),
            finished_epoch_secs: parse_epoch_secs(&a.finished_at),
            review_accepted: verdict_of_transcript(&log_read_transcript(&state, a)).as_deref()
                == Some("accept"),
        })
        .collect();
    attempts.sort_by_key(|a| a.attempt_no);
    let landed = match signal {
        Some(_) => reconcile_landed_epoch(ticket, base),
        None => None,
    };
    OutcomeHistoryInput {
        ticket,
        signal_epoch_secs: signal.unwrap_or(0),
        landed_epoch_secs: landed,
        attempts,
        signals,
    }
}

/// Slugify a ticket title into a branch-safe slug (parity with bash `start`).
pub(crate) fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true; // collapse runs + trim leading dashes
    for c in title.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug.chars()
        .take(30)
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}
