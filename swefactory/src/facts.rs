//! Revision-guarded cross-attempt facts: document, history, subscriptions, `factory facts`.

use super::*;

// ---------------------------------------------------------------------------
// REVISION-GUARDED FACTS, slice 1: the document + reads (ticket #77,
// spec #64)
//
// One JSON facts document lives in the existing state directory beside
// the dispatch ledger (`facts.json` next to `dispatch.json`):
// `{"revision": N, "facts": {...}}`. The ledger still owns attempt
// lifecycle, logs still own transcripts; facts own cross-attempt figures
// and nothing else moves stores. No migration: an absent document reads
// as empty at revision zero, and reading never creates files, so
// adoption touches no ledger, log, or worktree behavior.
//
// Reads address the whole document (`factory facts show`) or one
// slash-separated path (`factory facts show costs/total`), human-readable
// by default and machine-readable with the global --json flag carrying
// the same value-plus-revision facts. A missing path is a plain sentence
// with exit 0 — never zero-filled, never error-shaped. Path-syntax
// validation, guarded writes, counters, and size bounds arrive in later
// tickets and reuse these same load/traverse seams.
// ---------------------------------------------------------------------------

/// Facts document filename inside the state directory (beside the
/// dispatch ledger, the logs dir, and the train file).
pub(crate) const FACTS_FILENAME: &str = "facts.json";

/// Document-size cap in bytes (ticket #79, spec #64): the serialized
/// facts document (`{"revision": N, "facts": {...}}`, pretty-printed,
/// exactly as written to disk) must fit in 65536 bytes (64 KiB).
/// Writes that would exceed it are refused with the cap stated — never
/// silently truncated. Deletes only shrink, so they skip the check.
pub(crate) const FACTS_MAX_DOCUMENT_BYTES: usize = 65536;

/// Accepted facts-path shape (ticket #79): slash-separated names like
/// `costs/total`, each segment 1-64 chars of letters, digits, `_` or
/// `-`, 1-16 segments. Shown verbatim on every path rejection so a
/// typo never writes to a surprise location.
pub(crate) const FACTS_PATH_SHAPE: &str =
    "paths look like costs/total (slash-separated names of letters, digits, _ or -, e.g. costs/total)";

/// Human footer on every facts read: the per-machine blind spot from
/// spec #64 stays in user-facing copy wherever facts are shown, so Bea
/// never mistakes local figures for shared ones. Machine output keeps
/// exactly the value-plus-revision facts (no tone, same shape).
pub(crate) const FACTS_LOCALITY_LINE: &str =
    "Per-machine local state: a ticket built on two machines sees two documents.";

pub(crate) fn facts_doc_path(state: &std::path::Path) -> PathBuf {
    state.join(FACTS_FILENAME)
}

/// One loaded facts document: the monotonic revision plus the whole
/// value tree. Reads-only shape; writers advance the revision.
pub(crate) struct FactsDocument {
    pub(crate) revision: u64,
    pub(crate) facts: serde_json::Value,
}

/// Read-only facts load. Absent file (or absent state dir) reads as
/// empty at revision zero with nothing created; unreadable or corrupt
/// files error naming the facts document, mirroring the ledger seam.
pub(crate) fn load_facts_document(state: &std::path::Path) -> Result<FactsDocument, String> {
    let path = facts_doc_path(state);
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FactsDocument {
                revision: 0,
                facts: serde_json::json!({}),
            });
        }
        Err(e) => {
            return Err(format!("facts: cannot read {}: {e}", path.display()));
        }
        Ok(t) => t,
    };
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("facts: cannot parse {}: {e}", path.display()))?;
    let obj = parsed.as_object().ok_or_else(|| {
        format!(
            "facts: cannot parse {}: expected an object with revision + facts",
            path.display()
        )
    })?;
    Ok(FactsDocument {
        revision: obj.get("revision").and_then(|r| r.as_u64()).unwrap_or(0),
        facts: obj
            .get("facts")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
    })
}

/// Strict facts-path validation (ticket #79): a raw path is accepted
/// only when it already has the documented shape; nothing is
/// normalized away, so a typo never writes to a surprise location.
/// Returns the canonical path on success.
pub(crate) fn validate_facts_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err(format!(
            "facts: invalid path '{raw}': {FACTS_PATH_SHAPE}; nothing changed."
        ));
    }
    let segments: Vec<&str> = raw.split('/').collect();
    if segments.len() > 16
        || segments.iter().any(|seg| {
            seg.is_empty()
                || seg.len() > 64
                || !seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
    {
        return Err(format!(
            "facts: invalid path '{raw}': {FACTS_PATH_SHAPE}; nothing changed."
        ));
    }
    Ok(raw.to_string())
}

/// Traverse the facts tree along a validated path. `None` is a missing
/// fact (plain sentence, exit 0) — never synthesized, never zero-filled.
pub(crate) fn facts_lookup<'a>(
    facts: &'a serde_json::Value,
    path: &str,
) -> Option<&'a serde_json::Value> {
    let mut current = facts;
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        current = current.get(seg)?;
    }
    Some(current)
}

/// Pretty value for human output (mirrors the JSON mode value exactly).
pub(crate) fn facts_pretty(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

/// Store `value` at `path` (normalized, non-empty), creating any
/// missing intermediate objects. Errors (nothing changed) when an
/// intermediate segment exists as a non-object or the document root is
/// not an object.
pub(crate) fn facts_set_value(
    facts: &mut serde_json::Value,
    path: &str,
    value: serde_json::Value,
) -> Result<(), String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (last, parents) = segments.split_last().expect("non-empty facts path");
    if !facts.is_object() {
        return Err(format!(
            "facts: cannot write {path}: the facts document root is not an object; nothing changed."
        ));
    }
    let mut current = facts;
    for seg in parents {
        if current.get(seg).is_none() {
            current
                .as_object_mut()
                .expect("facts cursor stays an object")
                .insert((*seg).to_string(), serde_json::json!({}));
        }
        current = current
            .get_mut(seg)
            .expect("just-inserted facts segment present");
        if !current.is_object() {
            return Err(format!(
                "facts: cannot write {path}: '{seg}' is not an object; nothing changed."
            ));
        }
    }
    current
        .as_object_mut()
        .expect("facts parent stays an object")
        .insert((*last).to_string(), value);
    Ok(())
}

/// Remove the value at `path` (normalized, non-empty). `Ok(true)` is a
/// removal; `Ok(false)` is a missing path (nothing changed, refused by
/// the caller). Errors when the document root is not an object.
pub(crate) fn facts_delete_value(
    facts: &mut serde_json::Value,
    path: &str,
) -> Result<bool, String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (last, parents) = segments.split_last().expect("non-empty facts path");
    if !facts.is_object() {
        return Err(format!(
            "facts: cannot delete {path}: the facts document root is not an object; nothing changed."
        ));
    }
    let mut current = facts;
    for seg in parents {
        match current.get_mut(seg) {
            Some(next) if next.is_object() => current = next,
            _ => return Ok(false),
        }
    }
    Ok(current
        .as_object_mut()
        .expect("facts parent stays an object")
        .remove(*last)
        .is_some())
}

/// Atomic facts-document write (temp file + rename, the same durability
/// guarantee as the ledger): a crash between the two leaves the previous
/// document on disk, never a torn one. The FACTORY_FACTS_CRASH seam
/// exists only to pin that guarantee in tests: with it set to `1`, this
/// writes tmp and the process exits before the rename, exactly like a
/// kill -9 at that instant (orphaned tmp, previous document intact).
pub(crate) fn save_facts_document(
    state: &std::path::Path,
    doc: &FactsDocument,
) -> Result<(), String> {
    std::fs::create_dir_all(state)
        .map_err(|e| format!("facts: cannot create {}: {e}", state.display()))?;
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "revision": doc.revision,
        "facts": doc.facts,
    }))
    .map_err(|e| format!("facts: cannot serialize facts document: {e}"))?;
    let tmp = facts_doc_path(state).with_extension("json.tmp");
    std::fs::write(&tmp, &text)
        .map_err(|e| format!("facts: cannot stage {}: {e}", tmp.display()))?;
    // Test-only kill seam: behave exactly like a crash after the tmp
    // write but before the rename.
    if std::env::var("FACTORY_FACTS_CRASH").as_deref() == Ok("1") {
        std::process::exit(1);
    }
    std::fs::rename(&tmp, facts_doc_path(state)).map_err(|e| {
        format!(
            "facts: cannot replace {}: {e}",
            facts_doc_path(state).display()
        )
    })?;
    Ok(())
}

/// History-file name beside the facts document (ticket #71, spec
/// #64): one small entry per accepted write, appended after the live
/// document commits. No retention eviction in v1 (growth is one entry
/// per write; reads stay bounded by --limit instead).
pub(crate) const FACTS_HISTORY_FILENAME: &str = "facts.history.json";

/// Bound on one history read (ticket #71): at most 50 entries per
/// invocation, mirroring the log transcript tail scale. Stated in
/// every history-bound refusal; there is no unbounded history dump.
pub(crate) const FACTS_HISTORY_MAX_ENTRIES: u64 = 50;

pub(crate) fn facts_history_path(state: &std::path::Path) -> PathBuf {
    state.join(FACTS_HISTORY_FILENAME)
}

/// One recorded write, as stored: the revision it committed plus the
/// path and its stored value (or the deletion marker). Kept as plain
/// JSON values (no struct) so a corrupt entry fails the load loudly
/// instead of half-deserializing.
pub(crate) fn facts_history_entry(
    revision: u64,
    path: &str,
    stored: Option<&serde_json::Value>,
) -> serde_json::Value {
    match stored {
        Some(value) => serde_json::json!({
            "revision": revision,
            "path": path,
            "value": value,
        }),
        None => serde_json::json!({
            "revision": revision,
            "path": path,
            "deleted": true,
        }),
    }
}

/// Read-only history load. An absent file (or absent state dir) reads
/// as empty history with nothing created — no migration, mirroring the
/// facts document. Unreadable or corrupt files error naming the facts
/// history document.
pub(crate) fn load_facts_history(
    state: &std::path::Path,
) -> Result<Vec<serde_json::Value>, String> {
    let path = facts_history_path(state);
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("facts: cannot read {}: {e}", path.display())),
        Ok(t) => t,
    };
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("facts: cannot parse {}: {e}", path.display()))?;
    let entries = parsed
        .get("entries")
        .and_then(|e| e.as_array())
        .ok_or_else(|| {
            format!(
                "facts: cannot parse {}: expected an object with entries",
                path.display()
            )
        })?;
    for e in entries {
        let shape_ok = e.as_object().is_some()
            && e.get("revision").and_then(|r| r.as_u64()).is_some()
            && e.get("path").and_then(|p| p.as_str()).is_some();
        if !shape_ok {
            return Err(format!(
                "facts: cannot parse {}: every entry needs a revision and a path",
                path.display()
            ));
        }
    }
    Ok(entries.clone())
}

/// Atomic history append (temp file + rename, like the facts
/// document): readers see whole histories, never torn ones.
pub(crate) fn save_facts_history(
    state: &std::path::Path,
    entries: &[serde_json::Value],
) -> Result<(), String> {
    std::fs::create_dir_all(state)
        .map_err(|e| format!("facts: cannot create {}: {e}", state.display()))?;
    let text = serde_json::to_string_pretty(&serde_json::json!({ "entries": entries }))
        .map_err(|e| format!("facts: cannot serialize facts history: {e}"))?;
    let tmp = facts_history_path(state).with_extension("json.hist.tmp");
    std::fs::write(&tmp, &text)
        .map_err(|e| format!("facts: cannot stage {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, facts_history_path(state)).map_err(|e| {
        format!(
            "facts: cannot replace {}: {e}",
            facts_history_path(state).display()
        )
    })?;
    Ok(())
}

/// Rebuild the facts tree as of `revision` from recorded entries:
/// entries apply in file (revision) order, each at most once, so a
/// path reads the newest value at or before the requested revision.
/// Revisions that predate recording (no migration, per spec #64) or
/// a deleted path replay to missing — stated plainly, never an error.
/// Unparseable entries are skipped so one bad row cannot hide the rest.
pub(crate) fn replay_facts_at(entries: &[serde_json::Value], revision: u64) -> serde_json::Value {
    let mut facts = serde_json::json!({});
    for e in entries {
        let entry_rev = match e.get("revision").and_then(|r| r.as_u64()) {
            Some(r) => r,
            None => continue,
        };
        if entry_rev > revision {
            continue;
        }
        let path = match e.get("path").and_then(|p| p.as_str()) {
            Some(p) => p,
            None => continue,
        };
        if e.get("deleted").and_then(|d| d.as_bool()).unwrap_or(false) {
            let _ = facts_delete_value(&mut facts, path);
        } else if let Some(v) = e.get("value") {
            let _ = facts_set_value(&mut facts, path, v.clone());
        }
    }
    facts
}
/// Integers that fit stay integers; anything else goes float. Errors
/// (nothing changed) on overflow or a non-finite result.
pub(crate) fn facts_add_delta(
    current: &serde_json::Value,
    delta: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    match (current.as_i64(), delta.as_i64()) {
        (Some(a), Some(b)) => a
            .checked_add(b)
            .map(serde_json::Value::from)
            .ok_or_else(|| {
                "facts: cannot increment: the total would overflow; nothing changed.".to_string()
            }),
        _ => {
            let a = current.as_f64().expect("caller checks numeric");
            let b = delta.as_f64().expect("caller checks numeric");
            let sum = a + b;
            if !sum.is_finite() {
                return Err(
                    "facts: cannot increment: the total would overflow; nothing changed."
                        .to_string(),
                );
            }
            serde_json::Number::from_f64(sum)
                .map(serde_json::Value::Number)
                .ok_or_else(|| {
                    "facts: cannot increment: the total would overflow; nothing changed."
                        .to_string()
                })
        }
    }
}

/// Refuse (exit 1, nothing written) when the prospective document would
/// exceed [`FACTS_MAX_DOCUMENT_BYTES`]. The cap is stated in every
/// refusal, human and machine alike; values are never truncated.
/// Returns the refusal exit code, or `None` when the document fits.
pub(crate) fn refuse_when_oversized(
    json: bool,
    op: &str,
    path: &str,
    doc: &FactsDocument,
) -> Option<i32> {
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "revision": doc.revision,
        "facts": doc.facts,
    }))
    .unwrap_or_default();
    if text.len() <= FACTS_MAX_DOCUMENT_BYTES {
        return None;
    }
    eprintln!(
        "facts: cannot {op} {path}: document would be {} bytes, over the {FACTS_MAX_DOCUMENT_BYTES} byte cap (64 KiB); nothing changed.",
        text.len()
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "path": path,
                "cap": FACTS_MAX_DOCUMENT_BYTES,
                "proposed": text.len(),
                "oversized": true,
            })
        );
    }
    Some(1)
}

/// Calm conflict refusal (ticket #79, Bea's story): human output reads
/// as contention, never breakage. Machine output keeps the exact
/// revisions so scripts can retry. Always exit 1 with nothing changed.
pub(crate) fn refuse_conflict(json: bool, path: &str, presented: u64, current: u64) -> i32 {
    eprintln!(
        "facts: someone else saved {path} first — you presented revision {presented}, current revision is {current}. Reread the path and retry; nothing changed."
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "path": path,
                "presented": presented,
                "current": current,
                "conflict": true,
            })
        );
    }
    1
}

/// Malformed-path refusal shared by every facts entry point: shows the
/// accepted shape, changes nothing. Machine mode adds the same shape
/// as JSON so scripts see it structurally.
pub(crate) fn refuse_bad_path(json: bool, raw: &str, err: &str) -> i32 {
    eprintln!("{err}");
    if json {
        println!(
            "{}",
            serde_json::json!({
                "path": raw,
                "expected": FACTS_PATH_SHAPE,
                "invalid": true,
            })
        );
    }
    1
}

/// One guarded facts write: the shared path for create (refuses when the
/// path exists), set (upserts), increment (numbers only), and delete.
/// `value_raw` is `Some` for create/set (parsed as JSON), the delta for
/// increment, and `None` for delete.
pub(crate) fn cmd_facts_write(
    json: bool,
    op: &str,
    path_raw: &str,
    revision: u64,
    value_raw: Option<&str>,
) -> i32 {
    let state = dispatch_state_dir();
    let doc = match load_facts_document(&state) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let path = match validate_facts_path(path_raw) {
        Ok(p) => p,
        Err(e) => return refuse_bad_path(json, path_raw, &e),
    };
    if revision != doc.revision {
        return refuse_conflict(json, &path, revision, doc.revision);
    }
    let mut facts = doc.facts;
    let stored: Option<serde_json::Value> = match op {
        "create" | "set" | "increment" => {
            let raw = value_raw.unwrap_or("null");
            let value: serde_json::Value = match serde_json::from_str(raw) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("facts: cannot {op} {path}: --value is not valid JSON: {e}");
                    return 1;
                }
            };
            if op == "increment" {
                if !value.is_number() {
                    eprintln!(
                        "facts: cannot increment {path}: --by must be a JSON number; nothing changed."
                    );
                    return 1;
                }
                let current = facts_lookup(&facts, &path)
                    .cloned()
                    .unwrap_or(serde_json::Value::from(0));
                if !current.is_number() {
                    eprintln!(
                        "facts: cannot increment {path}: current value is not a number at revision {}; nothing changed.",
                        doc.revision
                    );
                    return 1;
                }
                let total = match facts_add_delta(&current, &value) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("{e}");
                        return 1;
                    }
                };
                if let Err(e) = facts_set_value(&mut facts, &path, total.clone()) {
                    eprintln!("{e}");
                    return 1;
                }
                Some(total)
            } else {
                if op == "create" && facts_lookup(&facts, &path).is_some() {
                    eprintln!(
                        "facts: cannot create {path}: path already exists at revision {}; nothing changed.",
                        doc.revision
                    );
                    return 1;
                }
                if let Err(e) = facts_set_value(&mut facts, &path, value.clone()) {
                    eprintln!("{e}");
                    return 1;
                }
                Some(value)
            }
        }
        _ => match facts_delete_value(&mut facts, &path) {
            Ok(true) => None,
            Ok(false) => {
                eprintln!(
                    "facts: cannot delete {path}: no value set at revision {}; nothing changed.",
                    doc.revision
                );
                return 1;
            }
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        },
    };
    let new_revision = doc.revision + 1;
    let new_doc = FactsDocument {
        revision: new_revision,
        facts,
    };
    if op != "delete" {
        if let Some(code) = refuse_when_oversized(json, op, &path, &new_doc) {
            return code;
        }
    }
    // Read the history before committing: a corrupt history refuses
    // the whole write (nothing changed) instead of committing facts
    // the history can no longer describe.
    let mut history = match load_facts_history(&state) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if let Err(e) = save_facts_document(&state, &new_doc) {
        eprintln!("{e}");
        return 1;
    }
    // History appends after the live document commits (conservative
    // gap on crash: an as-of read never shows an uncommitted value).
    // A failed append is reported but the committed write stands.
    history.push(facts_history_entry(new_revision, &path, stored.as_ref()));
    if let Err(e) = save_facts_history(&state, &history) {
        eprintln!("{e}");
        return 1;
    }
    // Journal the committed write for `facts watch` (ticket #72): the
    // document side of the later streams work. Appended only after the
    // rename above, so the journal reflects committed state and refused
    // writes append nothing. A failed append is loud (exit 1 naming
    // both facts) rather than a silent gap in future deliveries.
    if let Err(e) = append_facts_event(
        &state,
        new_revision,
        &path,
        op,
        &stored.clone().unwrap_or(serde_json::Value::Null),
    ) {
        eprintln!(
            "facts: {path} saved at revision {new_revision}, but the watch journal was not appended: {e}; watchers may miss this delivery."
        );
        return 1;
    }
    match stored {
        Some(value) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "revision": new_revision,
                        "path": path,
                        "value": value,
                    })
                );
                return 0;
            }
            println!("facts {path} at revision {new_revision}:");
            println!("{}", facts_pretty(&value));
            println!("{FACTS_LOCALITY_LINE}");
            0
        }
        None => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "revision": new_revision,
                        "path": path,
                        "deleted": true,
                    })
                );
                return 0;
            }
            println!("facts {path} at revision {new_revision}: deleted.");
            println!("{FACTS_LOCALITY_LINE}");
            0
        }
    }
}

/// Create one facts path with the revision the reader observed.
/// Refuses when the path already exists or the revision is stale, with
/// the cause named; refusals change nothing.
pub fn cmd_facts_create(json: bool, path: &str, revision: u64, value: &str) -> i32 {
    cmd_facts_write(json, "create", path, revision, Some(value))
}

/// Set (upsert) one facts path with the revision the reader observed.
/// Refuses on a stale revision, with presented and current revisions
/// named; refusals change nothing.
pub fn cmd_facts_set(json: bool, path: &str, revision: u64, value: &str) -> i32 {
    cmd_facts_write(json, "set", path, revision, Some(value))
}

/// Delete one facts path with the revision the reader observed.
/// Refuses when the path has no value or the revision is stale, with
/// the cause named; refusals change nothing.
pub fn cmd_facts_delete(json: bool, path: &str, revision: u64) -> i32 {
    cmd_facts_write(json, "delete", path, revision, None)
}

/// Atomically add `by` (a JSON number) to the number at one facts
/// path with the revision the reader observed. A missing path starts
/// from zero; a present non-number is refused with nothing changed.
/// Refusals change nothing.
pub fn cmd_facts_increment(json: bool, path: &str, revision: u64, by: &str) -> i32 {
    cmd_facts_write(json, "increment", path, revision, Some(by))
}
/// Attach block for one facts path (ticket #72): the current value plus
/// revision rendered exactly like `facts show <path>` minus the locality
/// footer, so `show` and `watch` attach with identical facts. Callers add
/// the footer (show: immediately; watch: after the deliveries).
pub(crate) fn print_facts_path_attach(json: bool, doc: &FactsDocument, path: &str) {
    match facts_lookup(&doc.facts, path) {
        Some(value) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "revision": doc.revision,
                        "path": path,
                        "value": value,
                    })
                );
                return;
            }
            println!("facts {path} at revision {}:", doc.revision);
            println!("{}", facts_pretty(value));
        }
        None => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "revision": doc.revision,
                        "path": path,
                        "value": serde_json::Value::Null,
                        "missing": true,
                    })
                );
                return;
            }
            println!("facts {path} at revision {}: no value set.", doc.revision);
        }
    }
}

/// Read the facts document: whole or one path, human or machine.
/// Read-only like `status`/`log`: observing changes nothing.
/// With `at`, the value as of that revision (time travel, ticket
/// #71); without it, the latest revision (the default read).
/// An as-of read of the current revision serves the live document,
/// so it is exactly the latest read.
pub fn cmd_facts_show(json: bool, path_raw: Option<&str>, at_raw: Option<u64>) -> i32 {
    let state = dispatch_state_dir();
    let doc = match load_facts_document(&state) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let path = match path_raw {
        None => None,
        Some(raw) => match validate_facts_path(raw) {
            Ok(p) => Some(p),
            Err(e) => return refuse_bad_path(json, raw, &e),
        },
    };
    if let Some(r) = at_raw {
        if r > doc.revision {
            let label = path.clone().unwrap_or_else(|| "document".to_string());
            return refuse_future_revision(json, &label, r, doc.revision);
        }
    }
    // Latest and as-of-current serve the live document; older
    // revisions replay the recorded entries. One render below (the
    // attach block shared with `facts watch`), so both modes carry
    // identical facts at every revision.
    let view: FactsDocument = match at_raw {
        Some(r) if r < doc.revision => {
            let entries = match load_facts_history(&state) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            };
            FactsDocument {
                revision: r,
                facts: replay_facts_at(&entries, r),
            }
        }
        _ => doc,
    };

    match path {
        None => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"revision": view.revision, "facts": view.facts})
                );
                return 0;
            }
            if view.facts == serde_json::json!({}) {
                println!(
                    "facts at revision {}: empty (no values set).",
                    view.revision
                );
            } else {
                println!("facts at revision {}:", view.revision);
                println!("{}", facts_pretty(&view.facts));
            }
            println!("{FACTS_LOCALITY_LINE}");
            0
        }
        Some(p) => {
            print_facts_path_attach(json, &view, &p);
            if !json {
                println!("{FACTS_LOCALITY_LINE}");
            }
            0
        }
    }
}
/// Future-revision refusal shared by as-of reads: names the presented
/// and current revisions, changes nothing. Machine output keeps both
/// revisions structurally so scripts can reread latest and retry.
pub(crate) fn refuse_future_revision(json: bool, label: &str, presented: u64, current: u64) -> i32 {
    eprintln!(
        "facts: cannot show {label} at revision {presented}: current revision is {current}; nothing changed."
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "path": label,
                "presented": presented,
                "current": current,
                "unavailable": true,
            })
        );
    }
    1
}

/// Missing --limit refusal for history reads: states the bound so the
/// retry is explicit. Machine output keeps the bound structurally.
pub(crate) fn refuse_history_limit_required(json: bool, path: &str) -> i32 {
    eprintln!(
        "facts: history needs an explicit --limit (1 to {FACTS_HISTORY_MAX_ENTRIES} entries per read); nothing dumped."
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "path": path,
                "max": FACTS_HISTORY_MAX_ENTRIES,
                "limit_required": true,
            })
        );
    }
    1
}

/// Zero or over-cap --limit refusal: states the bound, dumps nothing.
pub(crate) fn refuse_history_limit_invalid(json: bool, path: &str, limit: u64) -> i32 {
    eprintln!(
        "facts: history --limit must be 1 to {FACTS_HISTORY_MAX_ENTRIES} (got {limit}); nothing dumped."
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "path": path,
                "max": FACTS_HISTORY_MAX_ENTRIES,
                "invalid_limit": true,
            })
        );
    }
    1
}
/// Bounded history for one facts path: the last `limit` recorded
/// values oldest-first, human or machine. Read-only like
/// `status`/`log`: observing changes nothing.
pub fn cmd_facts_history(json: bool, path_raw: &str, limit_raw: Option<u64>) -> i32 {
    let state = dispatch_state_dir();
    let path = match validate_facts_path(path_raw) {
        Ok(p) => p,
        Err(e) => return refuse_bad_path(json, path_raw, &e),
    };
    let limit = match limit_raw {
        None => return refuse_history_limit_required(json, &path),
        Some(n) if n == 0 || n > FACTS_HISTORY_MAX_ENTRIES => {
            return refuse_history_limit_invalid(json, &path, n);
        }
        Some(n) => n as usize,
    };
    let doc = match load_facts_document(&state) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let entries = match load_facts_history(&state) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let for_path: Vec<&serde_json::Value> = entries
        .iter()
        .filter(|e| e.get("path").and_then(|p| p.as_str()) == Some(path.as_str()))
        .collect();
    let total = for_path.len();
    let shown: Vec<&&serde_json::Value> =
        for_path.iter().skip(total.saturating_sub(limit)).collect();
    if json {
        let out: Vec<serde_json::Value> = shown
            .iter()
            .map(|e| {
                if e.get("deleted").and_then(|d| d.as_bool()).unwrap_or(false) {
                    serde_json::json!({
                        "revision": e.get("revision"),
                        "deleted": true,
                    })
                } else {
                    serde_json::json!({
                        "revision": e.get("revision"),
                        "value": e.get("value").cloned().unwrap_or(serde_json::Value::Null),
                    })
                }
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "path": path,
                "revision": doc.revision,
                "limit": limit as u64,
                "entries": out,
            })
        );
        return 0;
    }
    if shown.is_empty() {
        println!(
            "facts {path} history at revision {}: no entries.",
            doc.revision
        );
        println!("{FACTS_LOCALITY_LINE}");
        return 0;
    }
    println!(
        "facts {path} history at revision {} (showing last {} of {total}):",
        doc.revision,
        shown.len(),
    );
    for e in &shown {
        let rev = e.get("revision").and_then(|r| r.as_u64()).unwrap_or(0);
        if e.get("deleted").and_then(|d| d.as_bool()).unwrap_or(false) {
            println!("revision {rev}: deleted.");
        } else {
            let value = e.get("value").cloned().unwrap_or(serde_json::Value::Null);
            println!("revision {rev}:");
            println!("{}", facts_pretty(&value));
        }
    }
    println!("{FACTS_LOCALITY_LINE}");
    0
}

// ---------------------------------------------------------------------------
// DOCUMENT SUBSCRIPTIONS (ticket #72, spec #64 follow-up)
//
// Facts that push, at CLI fidelity: `factory facts watch <path>` attaches
// to one facts path (current value plus revision, exactly as
// `facts show <path>` renders) then replays one delivery per accepted
// write touching the path since the cursor. This is the document side of
// the later streams work: the streams layer can poll this command per
// scope, but no socket, daemon, or second store appears here.
//
// The replay source is an append-only journal beside the document
// (`facts-events.jsonl`: one JSON object per accepted write with its
// revision, path, op, and stored value), appended only after the write
// commits, so refused writes leave no trace and concurrent writers never
// lose each other's entries. A fresh attach (no --since) is a snapshot
// only, never a replay — like streams reconnects, the middle is simply
// missed and the next attach lands current. A cursor past the delivery
// bound is refused with a re-attach instruction naming the current
// revision as the way back, instead of buffering forever. Watching is
// read-only: only fs::read on this path, and an absent document or
// journal reads as empty with nothing created.
// ---------------------------------------------------------------------------

/// Journal filename for accepted facts writes (beside `facts.json`).
pub(crate) const FACTS_EVENTS_FILENAME: &str = "facts-events.jsonl";

/// Delivery bound for one watch replay: the most deliveries a single
/// invocation prints. Past it the watcher is told to re-attach instead
/// of buffered forever — every delivery already carries its revision, so
/// the next attach lands current anyway. Mirrors STREAM_BUFFER_BOUND.
pub(crate) const FACTS_WATCH_BUFFER_BOUND: usize = 16;

pub(crate) fn facts_events_path(state: &std::path::Path) -> PathBuf {
    state.join(FACTS_EVENTS_FILENAME)
}

/// One journaled accepted write: the revision it committed at, the path
/// it touched, the op, and the stored value (null for delete, whose
/// delivery renders as deleted).
pub(crate) struct FactsDelivery {
    pub(crate) revision: u64,
    pub(crate) path: String,
    pub(crate) op: String,
    pub(crate) value: serde_json::Value,
}

/// Append one journal line after a committed write. Append-only (never
/// read-modify-write) so concurrent writers cannot lose entries.
pub(crate) fn append_facts_event(
    state: &std::path::Path,
    revision: u64,
    path: &str,
    op: &str,
    value: &serde_json::Value,
) -> Result<(), String> {
    let line = serde_json::to_string(&serde_json::json!({
        "revision": revision,
        "path": path,
        "op": op,
        "value": value,
    }))
    .map_err(|e| format!("facts: cannot serialize watch journal entry: {e}"))?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(facts_events_path(state))
        .map_err(|e| {
            format!(
                "facts: cannot append {}: {e}",
                facts_events_path(state).display()
            )
        })?;
    use std::io::Write as _;
    writeln!(file, "{line}").map_err(|e| {
        format!(
            "facts: cannot append {}: {e}",
            facts_events_path(state).display()
        )
    })?;
    Ok(())
}

/// Read-only journal load. An absent journal (or absent state dir) reads
/// as zero entries with nothing created; an unreadable or corrupt file
/// errors naming the journal — never silently skipped, which could hide
/// missed deliveries.
pub(crate) fn load_facts_events(state: &std::path::Path) -> Result<Vec<FactsDelivery>, String> {
    let path = facts_events_path(state);
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("facts: cannot read {}: {e}", path.display())),
        Ok(t) => t,
    };
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let entry: serde_json::Value = serde_json::from_str(line).map_err(|e| {
            format!(
                "facts: cannot parse {} (line {}): {e}",
                path.display(),
                index + 1
            )
        })?;
        let revision = entry
            .get("revision")
            .and_then(|r| r.as_u64())
            .ok_or_else(|| {
                format!(
                    "facts: cannot parse {} (line {}): entry has no revision",
                    path.display(),
                    index + 1
                )
            })?;
        let event_path = entry.get("path").and_then(|p| p.as_str()).ok_or_else(|| {
            format!(
                "facts: cannot parse {} (line {}): entry has no path",
                path.display(),
                index + 1
            )
        })?;
        let op = entry.get("op").and_then(|o| o.as_str()).ok_or_else(|| {
            format!(
                "facts: cannot parse {} (line {}): entry has no op",
                path.display(),
                index + 1
            )
        })?;
        out.push(FactsDelivery {
            revision,
            path: event_path.to_string(),
            op: op.to_string(),
            value: entry
                .get("value")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        });
    }
    Ok(out)
}

/// Machine envelope for one watch replay: the attach facts plus the
/// cursor, the deliveries, and (on refusal) the re-attach instruction.
pub(crate) fn facts_watch_json(
    doc: &FactsDocument,
    path: &str,
    since: u64,
    pending: &[&FactsDelivery],
    reattach: bool,
) -> serde_json::Value {
    let mut attach = match facts_lookup(&doc.facts, path) {
        Some(value) => serde_json::json!({
            "revision": doc.revision,
            "path": path,
            "value": value,
        }),
        None => serde_json::json!({
            "revision": doc.revision,
            "path": path,
            "value": serde_json::Value::Null,
            "missing": true,
        }),
    };
    let deliveries: Vec<serde_json::Value> = pending
        .iter()
        .map(|d| {
            if d.op == "delete" {
                serde_json::json!({
                    "revision": d.revision,
                    "op": d.op,
                    "deleted": true,
                })
            } else {
                serde_json::json!({
                    "revision": d.revision,
                    "op": d.op,
                    "value": d.value,
                })
            }
        })
        .collect();
    let obj = attach.as_object_mut().expect("watch attach is an object");
    obj.insert("since".to_string(), serde_json::Value::from(since));
    obj.insert(
        "deliveries".to_string(),
        serde_json::Value::from(deliveries),
    );
    obj.insert("reattach".to_string(), serde_json::Value::from(reattach));
    if reattach {
        obj.insert(
            "reason".to_string(),
            serde_json::Value::from(format!(
                "watch on {path} fell behind ({} deliveries past revision {since} over the {bound}-delivery bound) — re-attach with `factory facts watch {path} --since {current}` to see current state",
                pending.len(),
                bound = FACTS_WATCH_BUFFER_BOUND,
                current = doc.revision,
            )),
        );
        obj.insert(
            "bound".to_string(),
            serde_json::Value::from(FACTS_WATCH_BUFFER_BOUND),
        );
        obj.insert(
            "pending".to_string(),
            serde_json::Value::from(pending.len()),
        );
    }
    attach
}

/// Attach to one facts path with the current value plus revision first,
/// then one delivery per accepted write touching the path since the
/// cursor (--since, defaulting to the current revision: a fresh attach
/// is a snapshot, never a replay). Read-only: watching changes nothing.
pub fn cmd_facts_watch(json: bool, path_raw: &str, since_raw: Option<u64>) -> i32 {
    let state = dispatch_state_dir();
    let doc = match load_facts_document(&state) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let path = match validate_facts_path(path_raw) {
        Ok(p) => p,
        Err(e) => return refuse_bad_path(json, path_raw, &e),
    };
    let since = since_raw.unwrap_or(doc.revision);
    if since > doc.revision {
        eprintln!(
            "facts: cannot watch {path} since revision {since}: current revision is {}. Reread the path and retry; nothing changed.",
            doc.revision
        );
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "path": path,
                    "since": since,
                    "current": doc.revision,
                    "invalid": true,
                })
            );
        }
        return 1;
    }
    let events = match load_facts_events(&state) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let pending: Vec<&FactsDelivery> = events
        .iter()
        .filter(|e| e.path == path && e.revision > since)
        .collect();
    if pending.len() > FACTS_WATCH_BUFFER_BOUND {
        // Slow watcher: the attach still lands current, then the
        // re-attach instruction instead of the backlog — the server is
        // never buffered without bound.
        if json {
            println!("{}", facts_watch_json(&doc, &path, since, &pending, true));
            return 1;
        }
        print_facts_path_attach(false, &doc, &path);
        eprintln!(
            "facts: watch on {path} fell behind ({} deliveries past revision {since} over the {}-delivery bound) — re-attach with `factory facts watch {path} --since {}` to see current state; nothing changed.",
            pending.len(),
            FACTS_WATCH_BUFFER_BOUND,
            doc.revision
        );
        println!("{FACTS_LOCALITY_LINE}");
        return 1;
    }
    if json {
        println!("{}", facts_watch_json(&doc, &path, since, &pending, false));
        return 0;
    }
    print_facts_path_attach(false, &doc, &path);
    for delivery in &pending {
        if delivery.op == "delete" {
            println!(
                "facts {path} delivery at revision {} (delete): deleted.",
                delivery.revision
            );
        } else {
            println!(
                "facts {path} delivery at revision {} ({}):",
                delivery.revision, delivery.op
            );
            println!("{}", facts_pretty(&delivery.value));
        }
    }
    println!("{FACTS_LOCALITY_LINE}");
    0
}
