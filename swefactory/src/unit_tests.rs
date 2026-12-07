//! Unit tests that reach into crate internals (integration tests live in `tests/`).

use super::*;

/// Unit tests (ticket #136): presence parsing, sidebar order,
/// seen-Done clearing, peek attach/detach, and snapshot+replay resync
/// are pure, so they pin without windows, terminals, or `hc`.
#[cfg(test)]
mod agents_presence_tests {
    use super::{
        agents_resync, detach_all_peeks, parse_hc_terminal_list, parse_osc7501_status, peek_attach,
        peek_detach, sort_agents_sidebar, AgentPresence, AgentTerminal,
    };
    use std::collections::{HashMap, HashSet};

    #[test]
    fn status_parses_all_three_presence_words() {
        assert_eq!(
            parse_osc7501_status("\x1b]7501;status=working\x07"),
            Some(AgentPresence::Working)
        );
        assert_eq!(
            parse_osc7501_status("\x1b]7501;status=blocked\x07"),
            Some(AgentPresence::Blocked)
        );
        assert_eq!(
            parse_osc7501_status("\x1b]7501;status=done\x07"),
            Some(AgentPresence::Done)
        );
    }

    #[test]
    fn status_accepts_st_terminator_and_case_variants() {
        assert_eq!(
            parse_osc7501_status("\x1b]7501;status=Blocked\x1b\\"),
            Some(AgentPresence::Blocked)
        );
        assert_eq!(
            parse_osc7501_status("noise\x1b]7501;STATUS=Done\x07trailing"),
            Some(AgentPresence::Done)
        );
    }

    #[test]
    fn status_is_never_inferred() {
        // Exit codes, prose, other OSC codes, and unknown values read as unknown.
        assert_eq!(parse_osc7501_status("exit_code 0\nall tests pass"), None);
        assert_eq!(parse_osc7501_status("\x1b]7499;status=working\x07"), None);
        assert_eq!(parse_osc7501_status("\x1b]7501;status=napping\x07"), None);
        assert_eq!(parse_osc7501_status(""), None);
        // Unknown values do not poison a later well-formed sequence.
        assert_eq!(
            parse_osc7501_status("\x1b]7501;status=napping\x07more\x1b]7501;status=done\x07"),
            Some(AgentPresence::Done)
        );
    }

    #[test]
    fn status_last_sequence_wins() {
        let screen = "\x1b]7501;status=working\x07doing things\x1b]7501;status=blocked\x07";
        assert_eq!(parse_osc7501_status(screen), Some(AgentPresence::Blocked));
    }

    #[test]
    fn blocked_sorts_first_and_seen_done_clears() {
        let mut terms = vec![
            AgentTerminal::new("a", "a"),
            AgentTerminal::new("b", "b"),
            AgentTerminal::new("c", "c"),
            AgentTerminal::new("d", "d"),
        ];
        terms[0].presence = Some(AgentPresence::Done);
        terms[1].presence = Some(AgentPresence::Working);
        terms[2].presence = Some(AgentPresence::Blocked);
        // d stays unknown.
        sort_agents_sidebar(&mut terms);
        assert!(terms[0].is_blocked());
        assert_eq!(terms[0].address, "c");
        assert_eq!(terms[1].display_presence(), Some(AgentPresence::Working));
        assert_eq!(terms[2].display_presence(), Some(AgentPresence::Done));
        assert_eq!(terms[3].display_presence(), None);
        // Done clears once seen: drops out of the Done band to unknown.
        terms[2].mark_done_seen();
        assert_eq!(terms[2].display_presence(), None);
        assert!(!terms[2].is_blocked());
        // Seeing a non-Done row is a no-op.
        terms[0].mark_done_seen();
        assert!(terms[0].is_blocked());
    }

    #[test]
    fn peek_attach_detach_is_clean() {
        let mut t = AgentTerminal::new("m/box", "worker");
        assert!(!t.attached);
        peek_attach(&mut t);
        assert!(t.attached);
        // Re-attach is a no-op.
        peek_attach(&mut t);
        assert!(t.attached);
        peek_detach(&mut t);
        assert!(!t.attached);
        // Detaching twice stays clean.
        peek_detach(&mut t);
        assert!(!t.attached);
    }

    #[test]
    fn close_detaches_peeks_without_killing() {
        let mut terms = vec![AgentTerminal::new("a", "a"), AgentTerminal::new("b", "b")];
        for t in &mut terms {
            peek_attach(t);
        }
        detach_all_peeks(&mut terms);
        assert!(terms.iter().all(|t| !t.attached));
        // Rows (and by construction their core terminals) survive.
        assert_eq!(terms.len(), 2);
    }

    #[test]
    fn terminal_list_parse_accepts_observed_shapes() {
        let arr = r#"[{"terminal":"m/t1","name":"w1"},"m/t2"]"#;
        assert_eq!(
            parse_hc_terminal_list(arr),
            vec![
                ("m/t1".to_string(), "w1".to_string()),
                ("m/t2".to_string(), "m/t2".to_string()),
            ]
        );
        let wrapped = r#"{"terminals":[{"address":"m/t3"}]}"#;
        assert_eq!(
            parse_hc_terminal_list(wrapped),
            vec![("m/t3".to_string(), "m/t3".to_string())]
        );
        assert!(parse_hc_terminal_list("not json").is_empty());
        assert!(parse_hc_terminal_list("{}").is_empty());
    }

    #[test]
    fn resync_snapshots_lists_and_replays_presence() {
        let list = r#"[{"terminal":"m/a","name":"impl"},{"terminal":"m/b","name":"review"}]"#;
        let mut screens = HashMap::new();
        screens.insert(
            "m/a".to_string(),
            "\x1b]7501;status=blocked\x07".to_string(),
        );
        screens.insert("m/b".to_string(), "plain output, no protocol".to_string());
        let terms = agents_resync(list, &screens, &HashSet::new());
        assert_eq!(terms.len(), 2);
        // Blocked stands out first after resync.
        assert_eq!(terms[0].address, "m/a");
        assert!(terms[0].is_blocked());
        // No OSC 7501 on b: unknown, never inferred from liveness.
        assert_eq!(terms[1].display_presence(), None);
        // Peek sessions never survive a close: resynced rows start detached.
        assert!(terms.iter().all(|t| !t.attached));
    }

    #[test]
    fn resync_keeps_seen_done_cleared() {
        let list = r#"["m/a"]"#;
        let mut screens = HashMap::new();
        screens.insert("m/a".to_string(), "\x1b]7501;status=done\x07".to_string());
        let mut seen = HashSet::new();
        seen.insert("m/a".to_string());
        let terms = agents_resync(list, &screens, &seen);
        assert_eq!(terms[0].presence, Some(AgentPresence::Done));
        assert_eq!(terms[0].display_presence(), None);
    }
}

/// Unit tests (ticket #125): the persistent-terminal naming and output
/// parsing are pure, so they pin without processes or the `hc` binary.
#[cfg(test)]
mod hc_spike_tests {
    use super::{
        hc_extract_address, hc_find_exit_code, hc_first_message_sent, hc_terminal_finished,
        hc_terminal_name,
    };

    #[test]
    fn terminal_name_is_ticket_readable_and_bounded() {
        assert_eq!(hc_terminal_name(11, "impl", 1), "t11-impl-a1");
        let long = hc_terminal_name(123456789, "implement", 88888);
        assert!(long.len() <= 32, "name must fit hc limits: {long}");
        assert!(
            long.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'),
            "name must be hc-legal: {long}"
        );
    }

    #[test]
    fn address_prefers_json_terminal_then_last_token_then_fallback() {
        assert_eq!(
            hc_extract_address(r#"{"terminal":"box/t7"}"#, "t11-impl-a1"),
            "box/t7"
        );
        assert_eq!(
            hc_extract_address(r#"{"address":"t9"}"#, "t11-impl-a1"),
            "t9"
        );
        assert_eq!(
            hc_extract_address("started t11-impl-a1\n", "fallback"),
            "t11-impl-a1"
        );
        assert_eq!(hc_extract_address("", "fallback"), "fallback");
    }

    #[test]
    fn exit_code_search_ignores_layout() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"terminal":{"record":{"exit_code":3}}}"#).unwrap();
        assert_eq!(hc_find_exit_code(&v), Some(3));
        let v: serde_json::Value = serde_json::from_str(r#"{"state":"live"}"#).unwrap();
        assert_eq!(hc_find_exit_code(&v), None);
    }

    #[test]
    fn finished_detection_ignores_agent_status_words() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"state":"live","status":{"words":["working"]}}"#).unwrap();
        assert!(!hc_terminal_finished(&v));
        let v: serde_json::Value =
            serde_json::from_str(r#"{"terminal":{"state":"finished","exit_code":0}}"#).unwrap();
        assert!(hc_terminal_finished(&v));
    }

    #[test]
    fn undelivered_first_message_blocks_launch() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"terminal":{"first_message":{"sent":false}}}"#).unwrap();
        assert_eq!(hc_first_message_sent(&v), Some(false));
        let v: serde_json::Value =
            serde_json::from_str(r#"{"terminal":{"first_message":{"sent":true}}}"#).unwrap();
        assert_eq!(hc_first_message_sent(&v), Some(true));
        let v: serde_json::Value = serde_json::from_str(r#"{"state":"live"}"#).unwrap();
        assert_eq!(hc_first_message_sent(&v), None);
    }
}

// --- cutover selection, TDD red (ticket #88) --------------------------------
// Release rows that are not the live open train never reach the Rust
// store: closed releases are terminal history (preserved in the
// byte-identical archive), and the newest open release wins, mirroring
// the bash reader (`ORDER BY id DESC LIMIT 1`).
#[cfg(test)]
mod backend_tests {
    use super::{default_backend_name, HermeticBuild, HostBackend};

    #[test]
    fn host_is_the_default_backend() {
        assert_eq!(default_backend_name(), "host");
        assert_eq!(HostBackend.backend_name(), "host");
    }

    #[test]
    fn pre_backend_ledgers_read_as_host() {
        let attempt: super::DispatchAttempt =
            serde_json::from_str(r#"{"id":1,"ticket":2,"attempt_no":1,"base_commit":"b","branch":"br","worktree":"w","status":"impl_done","log_path":"l","started_at":"s","finished_at":"f"}"#)
                .unwrap();
        assert_eq!(attempt.backend, "host");
    }
}

#[cfg(test)]
mod cutover_tests {
    use super::{cutover_attempt, cutover_open_train};
    use crate::sqlite::{Row, Value};

    fn row(pairs: Vec<(&str, Value)>) -> Row {
        Row {
            columns: pairs.iter().map(|(c, _)| c.to_string()).collect(),
            values: pairs.into_iter().map(|(_, v)| v).collect(),
        }
    }

    fn release(id: i64, branch: &str, status: &str) -> Row {
        row(vec![
            ("id", Value::Int(id)),
            ("branch", Value::Text(branch.to_string())),
            ("base_commit", Value::Text("abc".to_string())),
            ("status", Value::Text(status.to_string())),
            ("created_at", Value::Text("2026-09-01 09:00:00".to_string())),
        ])
    }

    #[test]
    fn closed_releases_are_counted_never_carried() {
        let rows = vec![
            release(1, "integration/20260901-old", "closed"),
            release(2, "integration/20260901-train", "open"),
        ];
        let (train, closed) = cutover_open_train(&rows).unwrap();
        assert_eq!(train.unwrap().branch, "integration/20260901-train");
        assert_eq!(closed, 1);
    }

    #[test]
    fn newest_open_release_wins_like_the_bash_reader() {
        let rows = vec![
            release(1, "integration/20260901-first", "open"),
            release(2, "integration/20260901-second", "open"),
        ];
        let (train, closed) = cutover_open_train(&rows).unwrap();
        assert_eq!(train.unwrap().branch, "integration/20260901-second");
        assert_eq!(closed, 0);
    }

    #[test]
    fn no_releases_means_no_train() {
        let (train, closed) = cutover_open_train(&[]).unwrap();
        assert!(train.is_none());
        assert_eq!(closed, 0);
    }

    #[test]
    fn sparse_attempt_rows_read_as_empty_strings() {
        let r = row(vec![
            ("id", Value::Int(9)),
            ("ticket", Value::Int(77)),
            ("attempt_no", Value::Int(1)),
            ("base_commit", Value::Null),
            ("head_commit", Value::Null),
            ("branch", Value::Text("factory/T77".to_string())),
            ("worktree", Value::Null),
            ("status", Value::Text("impl_done".to_string())),
            ("exit_code", Value::Null),
            ("log_path", Value::Null),
            ("started_at", Value::Text("2026-09-05 10:00:00".to_string())),
            ("finished_at", Value::Null),
        ]);
        let a = cutover_attempt(&r).unwrap();
        assert_eq!(a.id, 9);
        assert_eq!(a.base_commit, "");
        assert_eq!(a.exit_code, 0);
        assert_eq!(a.train_branch, "");
    }
}

#[cfg(test)]
mod guided_tests {
    use super::parse_choice_line;

    #[test]
    fn empty_line_keeps_default() {
        assert_eq!(parse_choice_line("", 11, 8), 8);
        assert_eq!(parse_choice_line("\n", 11, 8), 8);
        assert_eq!(parse_choice_line("   \n", 11, 0), 0);
    }

    #[test]
    fn valid_number_selects_one_based() {
        assert_eq!(parse_choice_line("1\n", 11, 8), 0);
        assert_eq!(parse_choice_line("9", 11, 8), 8);
        assert_eq!(parse_choice_line("11\n", 11, 8), 10);
    }

    #[test]
    fn out_of_range_and_garbage_fall_back_to_default() {
        assert_eq!(parse_choice_line("0\n", 11, 8), 8);
        assert_eq!(parse_choice_line("12\n", 11, 8), 8);
        assert_eq!(parse_choice_line("99\n", 11, 8), 8);
        assert_eq!(parse_choice_line("rust\n", 11, 8), 8);
        assert_eq!(parse_choice_line("-1\n", 11, 8), 8);
    }
}

// --- outcome figures, TDD red (ticket #57, spec #56) ------------------------
// Fixture histories pinning the exact per-ticket figures. These tests fail
// until the pure `outcome_figures` computation below them exists.
#[cfg(test)]
mod outcome_tests {
    use super::{
        is_autonomous, outcome_figures, outcome_human_line, OutcomeAttemptInput,
        OutcomeHistoryInput, OutcomeSignal, OUTCOME_AUTONOMY_CAVEAT, OUTCOME_COST_TEXT,
    };

    fn attempt(
        no: u64,
        started: Option<i64>,
        finished: Option<i64>,
        accepted: bool,
    ) -> OutcomeAttemptInput {
        OutcomeAttemptInput {
            attempt_no: no,
            started_epoch_secs: started,
            finished_epoch_secs: finished,
            review_accepted: accepted,
        }
    }

    fn history(
        ticket: u64,
        landed: Option<i64>,
        attempts: Vec<OutcomeAttemptInput>,
        signals: Vec<OutcomeSignal>,
    ) -> OutcomeHistoryInput {
        OutcomeHistoryInput {
            ticket,
            signal_epoch_secs: 0,
            landed_epoch_secs: landed,
            attempts,
            signals,
        }
    }

    #[test]
    fn single_attempt_accept_pins_exact_figures() {
        let figures = outcome_figures(&history(
            7,
            Some(259_200),
            vec![attempt(1, Some(0), Some(2_700), true)],
            vec![],
        ));
        assert_eq!(figures.ticket, 7);
        assert_eq!(figures.cycle_days, Some(3.0));
        assert_eq!(figures.attempt_minutes.len(), 1);
        assert_eq!(figures.attempt_minutes[0].minutes, Some(45.0));
        assert_eq!(figures.total_attempt_minutes, Some(45.0));
        assert!(figures.autonomous);
        assert!(is_autonomous(&history(
            7,
            Some(259_200),
            vec![attempt(1, Some(0), Some(2_700), true)],
            vec![],
        )));
        assert_eq!(figures.autonomy_verdict, "autonomous");
        assert_eq!(figures.autonomy_caveat, OUTCOME_AUTONOMY_CAVEAT);
        assert_eq!(figures.cost_text, OUTCOME_COST_TEXT);
    }

    #[test]
    fn multi_attempt_is_not_autonomous_but_pins_totals() {
        let figures = outcome_figures(&history(
            8,
            Some(172_800),
            vec![
                attempt(1, Some(0), Some(1_800), false),
                attempt(2, Some(3_600), Some(7_200), true),
            ],
            vec![],
        ));
        assert_eq!(figures.cycle_days, Some(2.0));
        assert_eq!(figures.attempt_minutes.len(), 2);
        assert_eq!(figures.attempt_minutes[0].minutes, Some(30.0));
        assert_eq!(figures.attempt_minutes[1].minutes, Some(60.0));
        assert_eq!(figures.total_attempt_minutes, Some(90.0));
        assert!(!figures.autonomous);
        assert_eq!(figures.autonomy_verdict, "not autonomous");
    }

    #[test]
    fn clarification_signal_present_is_not_autonomous() {
        let input = history(
            9,
            Some(86_400),
            vec![attempt(1, Some(0), Some(1_200), true)],
            vec![OutcomeSignal::Clarification],
        );
        let figures = outcome_figures(&input);
        assert_eq!(figures.cycle_days, Some(1.0));
        assert_eq!(figures.total_attempt_minutes, Some(20.0));
        assert!(!is_autonomous(&input));
        assert!(!figures.autonomous);
    }

    #[test]
    fn blocked_signal_present_is_not_autonomous() {
        let input = history(
            10,
            Some(86_400),
            vec![attempt(1, Some(0), Some(600), true)],
            vec![OutcomeSignal::Blocked],
        );
        assert!(!is_autonomous(&input));
        assert!(!outcome_figures(&input).autonomous);
    }

    #[test]
    fn missing_land_merge_blanks_cycle_but_keeps_minutes() {
        let figures = outcome_figures(&history(
            11,
            None,
            vec![attempt(1, Some(0), Some(900), true)],
            vec![],
        ));
        assert_eq!(figures.cycle_days, None);
        assert_eq!(figures.total_attempt_minutes, Some(15.0));
    }

    #[test]
    fn missing_logs_blank_minutes_never_guess() {
        let figures = outcome_figures(&history(
            12,
            Some(86_400),
            vec![attempt(1, None, None, false)],
            vec![],
        ));
        assert_eq!(figures.cycle_days, Some(1.0));
        assert_eq!(figures.attempt_minutes[0].minutes, None);
        assert_eq!(figures.total_attempt_minutes, None);
        assert!(!figures.autonomous);
    }

    #[test]
    fn human_line_carries_verdict_caveat_and_cost() {
        let figures = outcome_figures(&history(
            7,
            Some(259_200),
            vec![attempt(1, Some(0), Some(2_700), true)],
            vec![],
        ));
        let line = outcome_human_line(&figures);
        assert!(
            line.contains("autonomous"),
            "line names the verdict: {line}"
        );
        assert!(
            line.contains(OUTCOME_AUTONOMY_CAVEAT),
            "line carries the caveat: {line}"
        );
        assert!(line.contains(OUTCOME_COST_TEXT), "line states cost: {line}");
    }

    #[test]
    fn computation_reads_no_environment_or_filesystem() {
        // Purity probe: point every seam override at garbage. A pure
        // computation over its arguments cannot notice.
        std::env::set_var("FACTORY_STATE_DIR", "/nonexistent-t57-purity-probe");
        std::env::set_var("FACTORY_GH_BIN", "/nonexistent-t57-purity-probe");
        let input = history(
            7,
            Some(259_200),
            vec![attempt(1, Some(0), Some(2_700), true)],
            vec![],
        );
        let figures = outcome_figures(&input);
        assert_eq!(figures.cycle_days, Some(3.0));
        assert_eq!(figures.total_attempt_minutes, Some(45.0));
        assert!(figures.autonomous);
        std::env::remove_var("FACTORY_STATE_DIR");
        std::env::remove_var("FACTORY_GH_BIN");
    }
}

// --- compact commit feed + partial output, TDD red (ticket #74, spec #66) ---
//
// Pure diffs and tick selection pinned without a server: what moved
// between two commit states, and which cadence each scope checks at.
// The loopback suite (ui_streams.rs) pins the same behavior through
// event order and view state on the wire.
#[cfg(test)]
mod stream_commit_tests {
    use super::{
        stream_commit_id, stream_partial_ms, stream_tick_ms, summarize_board_change,
        summarize_dispatcher_change, summarize_ticket_change, StreamScope, STREAM_PARTIAL_MS,
    };

    fn dispatcher_states() -> (serde_json::Value, serde_json::Value) {
        let old = serde_json::json!({
            "stopped": false,
            "attempts": [{"slot": "T9-a1", "status": "impl_running", "tail_lines": 2}],
            "tasks": [{"id": "t1", "kind": "parent", "status": "running", "owner": "attempt:T9-a1"}],
            "worktrees": ["/tmp/wt1"],
        });
        let new = serde_json::json!({
            "stopped": false,
            "attempts": [{"slot": "T9-a1", "status": "impl_done", "tail_lines": 4}],
            "tasks": [
                {"id": "t1", "kind": "parent", "status": "running", "owner": "attempt:T9-a1"},
                {"id": "t2", "kind": "child", "status": "running", "owner": "task:t1"}
            ],
            "worktrees": ["/tmp/wt1"],
        });
        (old, new)
    }

    #[test]
    fn dispatcher_diff_names_transitions_joins_and_output_growth() {
        let (old, new) = dispatcher_states();
        let changes = summarize_dispatcher_change(&old, &new);
        assert!(
            changes
                .iter()
                .any(|c| c == "T9-a1 impl_running\u{2192}impl_done"),
            "status transition, got: {changes:?}"
        );
        assert!(
            changes.iter().any(|c| c == "T9-a1 +2 lines"),
            "output growth, got: {changes:?}"
        );
        assert!(
            changes.iter().any(|c| c == "+task t2"),
            "task join, got: {changes:?}"
        );
    }

    #[test]
    fn dispatcher_diff_names_leaves_and_stop_toggles() {
        let (mut old, _) = dispatcher_states();
        old["stopped"] = serde_json::Value::Bool(true);
        let new = serde_json::json!({
            "stopped": false,
            "attempts": [],
            "tasks": [],
            "worktrees": [],
        });
        let changes = summarize_dispatcher_change(&old, &new);
        assert!(changes.contains(&"dispatch loop resumed".to_string()));
        assert!(changes.contains(&"-attempt T9-a1".to_string()));
        assert!(changes.contains(&"-task t1".to_string()));
        assert!(changes.contains(&"worktrees moved".to_string()));
    }

    #[test]
    fn board_diff_names_column_moves_and_updates() {
        let old = serde_json::json!({"cards": [
            {"column": "ready", "number": 9, "title": "Sprout", "status": "Ready to build."},
            {"column": "open", "number": 10, "title": "Seed", "status": "New."},
        ]});
        let new = serde_json::json!({"cards": [
            {"column": "running", "number": 9, "title": "Sprout", "status": "Being built now."},
            {"column": "open", "number": 11, "title": "Root", "status": "New."},
        ]});
        let changes = summarize_board_change(&old, &new);
        assert!(changes.contains(&"#9 ready\u{2192}running".to_string()));
        assert!(changes.contains(&"#10 left".to_string()));
        assert!(changes.contains(&"#11 joined open".to_string()));
    }

    #[test]
    fn ticket_diff_names_starts_transitions_and_growth() {
        let old = serde_json::json!({
            "ticket": 9, "state": "open", "title": "Sprout",
            "attempts": [{"n": 1, "status": "impl_running", "tail_lines": 2}],
        });
        let new = serde_json::json!({
            "ticket": 9, "state": "open", "title": "Sprout",
            "attempts": [
                {"n": 1, "status": "impl_done", "tail_lines": 5},
                {"n": 2, "status": "review_running", "tail_lines": 0},
            ],
        });
        let changes = summarize_ticket_change(&old, &new);
        assert!(changes.contains(&"attempt 1 impl_running\u{2192}impl_done".to_string()));
        assert!(changes.contains(&"attempt 1 +3 lines".to_string()));
        assert!(changes.contains(&"attempt 2 started".to_string()));
    }

    #[test]
    fn identical_states_summarize_to_nothing() {
        let (old, _) = dispatcher_states();
        assert!(summarize_dispatcher_change(&old, &old).is_empty());
    }

    #[test]
    fn commit_ids_are_stable_short_hashes() {
        let a = stream_commit_id("<section>same</section>");
        assert_eq!(a, stream_commit_id("<section>same</section>"));
        assert_eq!(a.len(), 16, "truncated hex, got: {a}");
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, stream_commit_id("<section>moved</section>"));
    }

    #[test]
    fn transcript_scopes_tick_at_the_partial_bound() {
        assert_eq!(STREAM_PARTIAL_MS, 500, "documented sub-second bound");
        assert_eq!(stream_partial_ms(), 500, "unset env reads as the default");
        // Slow default keepalive (15s): the board keeps its cheap beat
        // while running-output scopes cap at the partial bound.
        let slow = 15_000;
        assert_eq!(stream_tick_ms(slow), 1_000);
        assert_eq!(StreamScope::Board.tick_ms(slow), 1_000);
        for scope in [
            StreamScope::DispatcherLive,
            StreamScope::Ticket {
                number: 9,
                raw: "9".to_string(),
            },
        ] {
            assert_eq!(
                scope.tick_ms(slow),
                500,
                "running output surfaces within the documented bound"
            );
        }
    }
}

//
// Ticket #89: bounded-queue disconnect pinned without a server. The
// loopback slow-consumer test (`stalled_consumer_...` in ui_streams.rs)
// drives this same collapse through real TCP backpressure, which is
// timing-dependent (kernel loopback buffers absorb whole 1.5MB deltas,
// and 40ms producer ticks alias against the 60ms toggle beat under
// load); it is quarantined there with the re-enable criterion. This
// module pins the mechanism deterministically: past `buffer_bound`
// queued events the backlog collapses into one terminal reattach
// instruction and the stream ends — no sockets, no clock.
#[cfg(test)]
mod stream_backpressure_tests {
    use super::{StreamChannel, StreamInner, StreamScope, StreamShared};
    use futures_core::Stream;

    fn noop_waker() -> std::task::Waker {
        use std::task::{RawWaker, RawWakerVTable, Waker};
        const VTABLE: RawWakerVTable = RawWakerVTable::new(
            |_| RawWaker::new(std::ptr::null(), &VTABLE),
            |_| {},
            |_| {},
            |_| {},
        );
        unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
    }

    fn dummy_event(name: &str) -> axum::response::sse::Event {
        axum::response::sse::Event::default()
            .event(name)
            .data("dummy")
    }

    #[test]
    fn queued_past_the_bound_collapses_to_one_terminal_reattach_then_ends() {
        // Mirrors the quarantined wire test's rule (`buffer_bound = 4`):
        // hello + snapshot are consumed before the stall, so the queue
        // starts empty and each detected change costs two slots
        // (commit, then delta). The third change past a full queue must
        // collapse the backlog instead of buffering forever.
        let scope = StreamScope::DispatcherLive;
        let bound = 4usize;
        let shared = std::sync::Arc::new(StreamShared {
            inner: std::sync::Mutex::new(StreamInner {
                queue: std::collections::VecDeque::new(),
                closed: false,
                waker: None,
            }),
        });
        assert!(shared.push(dummy_event("commit")));
        assert!(shared.push(dummy_event("delta")));
        assert!(shared.push_delta(dummy_event("commit"), &scope, bound));
        assert!(shared.push_delta(dummy_event("delta"), &scope, bound));
        assert!(
            !shared.push_delta(dummy_event("commit"), &scope, bound),
            "past a full queue the producer must exit with the collapse"
        );
        assert!(
            shared.is_closed(),
            "the collapse ends the stream: no task or buffer is held"
        );
        assert_eq!(
            shared
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queue
                .len(),
            1,
            "the backlog collapses to the single terminal instruction"
        );
        assert!(
            !shared.push(dummy_event("delta")),
            "nothing queues after the terminal instruction"
        );

        // The same interface Axum polls: exactly one event (the
        // reattach instruction), then the end of the stream — the
        // payload copy itself stays pinned by the quarantined wire
        // test (`-- --ignored`), since axum's `Event` exposes no
        // payload getters to unit tests.
        let waker = noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        let mut channel = StreamChannel {
            shared: shared.clone(),
        };
        assert!(
            matches!(
                std::pin::Pin::new(&mut channel).poll_next(&mut cx),
                std::task::Poll::Ready(Some(_))
            ),
            "the viewer drains the terminal instruction first"
        );
        assert!(
            matches!(
                std::pin::Pin::new(&mut channel).poll_next(&mut cx),
                std::task::Poll::Ready(None)
            ),
            "then the server ends the stream instead of idling"
        );
    }
}

#[cfg(test)]
mod stream_snapshot_cache_tests {
    use super::stream_cached_snapshot;

    #[test]
    fn simultaneous_scopes_share_a_single_render() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let key = format!(
            "test-share-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let render = || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (
                "<section>live</section>".to_string(),
                serde_json::json!({"v": 1}),
            )
        };
        // Two simultaneous connections on one scope: the second reads
        // the cached bytes instead of re-rendering.
        let first = stream_cached_snapshot(&key, 60_000, render);
        let calls2 = calls.clone();
        let second = stream_cached_snapshot(&key, 60_000, || {
            calls2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (
                "<section>other</section>".to_string(),
                serde_json::json!({"v": 2}),
            )
        });
        assert_eq!(first.0, second.0, "both viewers read identical live state");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn stale_bytes_served_while_render_outstanding() {
        let key = format!(
            "test-inflight-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let seed = stream_cached_snapshot(&key, 1, || {
            (
                "<section>stale</section>".to_string(),
                serde_json::json!({"v": 1}),
            )
        });
        std::thread::sleep(std::time::Duration::from_millis(2));
        // Simulate a render already in flight for this scope.
        super::stream_inflight_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        let served = stream_cached_snapshot(&key, 1, || {
            panic!("must not render while another render is outstanding")
        });
        super::stream_inflight_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        assert_eq!(served.0, seed.0, "degrades to fewer deltas, never silence");
    }
}

// --- worker pool, TDD green (ticket #92) ------------------------------------
// Pure pins for the supervised pool: one resolver for both surfaces,
// one plan renderer for dry-run, one spend math for status output.
#[cfg(test)]
mod worker_pool_tests {
    use super::{
        build_worker_plan, concurrency_source, parse_concurrency, render_worker_plan,
        resolve_max_concurrent, set_concurrency_level, spend_human_line, spend_rows, PlanDecision,
        WorkerPlan, CONCURRENCY_DEFAULT, CONCURRENCY_MAX, CONCURRENCY_MIN, OUTCOME_COST_TEXT,
    };

    /// Env-touching tests serialize on this lock: the process environment
    /// is global, and other tests in this binary must never observe our
    /// temporary removals.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn without_pool_env(f: impl FnOnce()) {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved: Vec<(String, Option<String>)> = ["MAX_CONCURRENT", "FACTORY_MAX_CONCURRENT"]
            .iter()
            .map(|k| (k.to_string(), std::env::var(k).ok()))
            .collect();
        std::env::remove_var("MAX_CONCURRENT");
        std::env::remove_var("FACTORY_MAX_CONCURRENT");
        f();
        for (k, v) in saved {
            if let Some(v) = v {
                std::env::set_var(k, v);
            } else {
                std::env::remove_var(k);
            }
        }
    }

    fn tmp_state(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "swefactory-pool-unit-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn bounds_share_one_default() {
        assert_eq!(CONCURRENCY_DEFAULT, 1);
        assert_eq!(CONCURRENCY_MIN, 1);
        assert_eq!(parse_concurrency(Some("2")).unwrap(), 2);
        assert_eq!(parse_concurrency(None).unwrap(), 1);
        assert_eq!(parse_concurrency(Some("1")).unwrap(), 1);
        assert!(parse_concurrency(Some("0")).is_err());
        assert!(parse_concurrency(Some("many")).is_err());
        assert!(parse_concurrency(Some("99")).is_err());
        let err = parse_concurrency(Some("99")).unwrap_err();
        assert!(
            err.contains('1') && err.contains('8'),
            "bounds named: {err}"
        );
        assert_eq!(
            parse_concurrency(Some(&CONCURRENCY_MAX.to_string())).unwrap(),
            CONCURRENCY_MAX
        );
    }

    #[test]
    fn resolver_precedence_flag_env_file_default() {
        without_pool_env(|| {
            let state = tmp_state("resolve");
            // Default with nothing set.
            assert_eq!(resolve_max_concurrent(None, &state).unwrap(), 1);
            // Flag wins over everything.
            assert_eq!(resolve_max_concurrent(Some(3), &state).unwrap(), 3);
            assert!(resolve_max_concurrent(Some(0), &state).is_err());
            // Saved UI setting applies from the next pass.
            set_concurrency_level(&state, "5").unwrap();
            assert_eq!(resolve_max_concurrent(None, &state).unwrap(), 5);
            // Flag beats the saved setting.
            assert_eq!(resolve_max_concurrent(Some(2), &state).unwrap(), 2);
            // Legacy env beats the saved setting; new key beats legacy.
            std::env::set_var("MAX_CONCURRENT", "6");
            assert_eq!(resolve_max_concurrent(None, &state).unwrap(), 6);
            std::env::set_var("FACTORY_MAX_CONCURRENT", "2");
            assert_eq!(resolve_max_concurrent(None, &state).unwrap(), 2);
            // Out-of-bounds env is an error, never a silent clamp.
            std::env::set_var("FACTORY_MAX_CONCURRENT", "99");
            std::env::remove_var("MAX_CONCURRENT");
            assert!(resolve_max_concurrent(None, &state).is_err());
        });
    }

    #[test]
    fn saved_level_validates_bounds_and_round_trips() {
        without_pool_env(|| {
            let state = tmp_state("persist");
            assert!(set_concurrency_level(&state, "0").is_err());
            assert!(set_concurrency_level(&state, "many").is_err());
            assert_eq!(set_concurrency_level(&state, "4").unwrap(), 4);
            assert_eq!(
                std::fs::read_to_string(state.join("concurrency"))
                    .unwrap()
                    .trim(),
                "4"
            );
            assert_eq!(
                concurrency_source(&state),
                "saved setting (change it here or with --concurrency)"
            );
        });
    }

    #[test]
    fn worker_plan_splits_now_waiting_skipped() {
        let decisions = vec![
            (11, PlanDecision::Admit { resume: false }),
            (12, PlanDecision::Admit { resume: true }),
            (13, PlanDecision::Admit { resume: false }),
            (
                14,
                PlanDecision::Skip("waiting on open deps: #99".to_string()),
            ),
        ];
        let plan = build_worker_plan(2, &decisions);
        assert_eq!(plan.run_now, vec![(11, false), (12, true)]);
        assert_eq!(plan.waiting, vec![(13, false)]);
        assert_eq!(plan.skipped.len(), 1);
        let line = render_worker_plan(&plan);
        assert!(line.starts_with("dry-run: worker plan (2 slots)"), "{line}");
        assert!(line.contains("#11") && line.contains("#12"), "{line}");
        assert!(line.contains("waiting for a free slot: #13"), "{line}");
        assert!(line.contains("#14 (waiting on open deps: #99)"), "{line}");
    }

    #[test]
    fn empty_plan_names_nothing_and_skips() {
        let plan = WorkerPlan {
            slots: 1,
            run_now: vec![],
            waiting: vec![],
            skipped: vec![(11, "not ready".to_string())],
        };
        let line = render_worker_plan(&plan);
        assert!(line.contains("would run nothing"), "{line}");
        assert!(line.contains("#11 (not ready)"), "{line}");
        assert!(!line.contains("waiting for a free slot"), "{line}");
    }

    #[test]
    fn spend_math_blanks_instead_of_zeroes() {
        let ledger: super::DispatchLedger = serde_json::from_str(
            r#"{"attempts": [
            {"id": 1, "ticket": 11, "attempt_no": 1, "base_commit": "", "head_commit": "",
             "branch": "", "worktree": "", "status": "review_done", "exit_code": 0,
             "log_path": "", "started_at": "1000", "finished_at": "1060",
             "train_branch": "", "phase": "review", "resumed": 0},
            {"id": 2, "ticket": 12, "attempt_no": 1, "base_commit": "", "head_commit": "",
             "branch": "", "worktree": "", "status": "impl_running", "exit_code": 0,
             "log_path": "", "started_at": "1000", "finished_at": "",
             "train_branch": "", "phase": "implement", "resumed": 0}
        ]}"#,
        )
        .unwrap();
        let rows = spend_rows(&ledger);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].total_minutes, Some(1.0));
        assert_eq!(rows[1].total_minutes, None);
        assert_eq!(rows[1].live, 1);
        let line = spend_human_line(&rows[0]);
        assert!(
            line.contains("ticket 11") && line.contains("1.00 min"),
            "{line}"
        );
        assert!(line.contains(OUTCOME_COST_TEXT), "{line}");
        let pending = spend_human_line(&rows[1]);
        assert!(pending.contains("minutes pending"), "{pending}");
        assert!(!pending.contains("0.00"), "never zero-filled: {pending}");
    }

    /// Finding #6: the pool level rides the commit feed, so a UI write
    /// that changes it is as audible as a STOP or a new attempt.
    fn commit_data(level: usize) -> super::DispatcherData {
        super::DispatcherData {
            attempts: vec![],
            stopped: false,
            worktrees: vec![],
            max_concurrent: level,
            concurrency_source: "test".to_string(),
            tasks: vec![],
        }
    }

    #[test]
    fn commit_state_carries_the_pool_level() {
        let state = super::dispatcher_commit_state(&commit_data(3));
        assert_eq!(
            state.get("max_concurrent").and_then(|v| v.as_u64()),
            Some(3)
        );
    }

    #[test]
    fn commit_summary_announces_level_changes_only() {
        let before = super::dispatcher_commit_state(&commit_data(1));
        let after = super::dispatcher_commit_state(&commit_data(3));
        let lines = super::summarize_dispatcher_change(&before, &after);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("worker slots") && l.contains('1') && l.contains('3')),
            "level change audible, got: {lines:?}"
        );
        let same = super::summarize_dispatcher_change(&before, &before);
        assert!(
            same.iter().all(|l| !l.contains("worker slots")),
            "steady level stays silent, got: {same:?}"
        );
    }
}

/// Presentation pins: civil timestamps count for minutes, spans name
/// durations, the commit feed carries the level (all pure, no network).
#[cfg(test)]
mod presentation_tests {
    use super::{human_span, parse_civil_space_utc, spend_human_line, spend_rows};

    #[test]
    fn civil_space_parses_as_utc() {
        // 2026-10-08 13:01:30 UTC == date -u truth, independent of the code.
        assert_eq!(
            parse_civil_space_utc("2026-10-08 13:01:30"),
            Some(1791464490)
        );
        assert_eq!(parse_civil_space_utc("1970-01-01 00:00:00"), Some(0));
        assert_eq!(parse_civil_space_utc(""), None);
        assert_eq!(parse_civil_space_utc("1792399637"), None);
        assert_eq!(parse_civil_space_utc("2026-10-08T13:01:30"), None);
        assert_eq!(parse_civil_space_utc("2026-13-08 13:01:30"), None);
        assert_eq!(parse_civil_space_utc("2026-10-08 13:01"), None);
    }

    #[test]
    fn civil_eras_count_for_minutes() {
        let ledger: super::DispatchLedger = serde_json::from_str(
            r#"{"attempts": [
            {"id": 1, "ticket": 11, "attempt_no": 1, "base_commit": "", "head_commit": "",
             "branch": "", "worktree": "", "status": "review_done", "exit_code": 0,
             "log_path": "", "started_at": "2026-10-08 13:01:30", "finished_at": "2026-10-08 13:16:25",
             "train_branch": "", "phase": "review", "resumed": 0}
        ]}"#,
        )
        .unwrap();
        let rows = spend_rows(&ledger);
        assert_eq!(rows.len(), 1);
        // 14m55s of real history, no longer "pending".
        assert_eq!(rows[0].total_minutes, Some(895.0 / 60.0));
        assert!(spend_human_line(&rows[0]).contains("14.92 min total"));
    }

    #[test]
    fn human_span_names_durations_where_parseable() {
        let both = human_span("1792399637", "1792403894");
        assert!(
            both.contains(
                "started 2026-10-19 08:47:17, finished 2026-10-19 09:58:14 (took 71.0 min)"
            ),
            "{both}"
        );
        let civil = human_span("2026-10-08 13:01:30", "2026-10-08 13:16:25");
        assert!(civil.ends_with("(took 14.9 min)"), "{civil}");
        let live = human_span("1792399637", "");
        assert_eq!(live, "started 2026-10-19 08:47:17");
        let gap = human_span("s", "e");
        assert_eq!(gap, "started s, finished e");
        let quick = human_span("100", "130");
        assert_eq!(
            quick,
            "started 1970-01-01 00:01:40, finished 1970-01-01 00:02:10 (took 30s)"
        );
    }
}

// --- bounded waits, TDD green (ticket #94) --------------------------------
// The bound math is pure over virtual instants: no sleeping, no wall-clock
// races. The integration tests in `tests/cli_phase_timeouts.rs` pin the
// kill/checkpoint/resume/naming behavior against a sleeping fake runner.
#[cfg(test)]
mod phase_timeout_tests {
    use super::phase_deadline_exceeded;

    fn bound(secs: u64) -> std::time::Duration {
        std::time::Duration::from_secs(secs)
    }

    #[test]
    fn start_is_never_expired() {
        let t0 = std::time::Instant::now();
        assert!(!phase_deadline_exceeded(t0, t0, bound(1800)));
    }

    #[test]
    fn just_before_the_bound_is_not_expired() {
        let t0 = std::time::Instant::now();
        assert!(!phase_deadline_exceeded(t0, t0 + bound(1799), bound(1800)));
    }

    #[test]
    fn exactly_at_the_bound_is_expired() {
        let t0 = std::time::Instant::now();
        assert!(phase_deadline_exceeded(t0, t0 + bound(1800), bound(1800)));
    }

    #[test]
    fn past_the_bound_is_expired() {
        let t0 = std::time::Instant::now();
        assert!(phase_deadline_exceeded(t0, t0 + bound(1801), bound(1800)));
    }

    #[test]
    fn tiny_test_bounds_expire_on_the_same_rule() {
        let t0 = std::time::Instant::now();
        assert!(!phase_deadline_exceeded(t0, t0, bound(1)));
        assert!(phase_deadline_exceeded(t0, t0 + bound(1), bound(1)));
    }
}

// --- typed reviewer verdicts, TDD green (ticket #105, spec #103 slice 1) --
// The tag parse is pure over stdout text: valid decisions, last-wins,
// missing/invalid failures, fence equivalence, and the loud typed message.
#[cfg(test)]
mod verdict_tag_tests {
    use super::{parse_verdict_tag, verdict_error_message, verdict_of_transcript, VerdictTagError};

    #[test]
    fn valid_tag_records_accept() {
        let out = "findings\nVERDICT: accept\n<verdict>{\"decision\":\"accept\"}</verdict>\n";
        assert_eq!(parse_verdict_tag(out), Ok("accept".to_string()));
    }

    #[test]
    fn valid_tag_records_changes_requested() {
        let out =
            "findings\nVERDICT: changes_requested\n<verdict>{\"decision\":\"changes_requested\"}</verdict>\n";
        assert_eq!(parse_verdict_tag(out), Ok("changes_requested".to_string()));
    }

    #[test]
    fn last_tag_wins() {
        let out = "<verdict>{\"decision\":\"accept\"}</verdict>\ndraft corrected\n<verdict>{\"decision\":\"changes_requested\"}</verdict>\n";
        assert_eq!(parse_verdict_tag(out), Ok("changes_requested".to_string()));
    }

    #[test]
    fn missing_tag_is_missing() {
        assert_eq!(
            parse_verdict_tag("findings\nVERDICT: accept\n"),
            Err(VerdictTagError::Missing)
        );
        assert_eq!(parse_verdict_tag(""), Err(VerdictTagError::Missing));
        // Unclosed tag is not a tag.
        assert_eq!(
            parse_verdict_tag("<verdict>{\"decision\":\"accept\"}\n"),
            Err(VerdictTagError::Missing)
        );
    }

    #[test]
    fn bad_json_is_invalid_with_raw_text() {
        let out = "<verdict>{not json</verdict>";
        match parse_verdict_tag(out) {
            Err(VerdictTagError::Invalid { raw, reason }) => {
                assert_eq!(raw, "{not json");
                assert!(reason.contains("bad JSON"), "{reason}");
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn unknown_decision_is_invalid_with_raw_text() {
        let out = "<verdict>{\"decision\":\"maybe\"}</verdict>";
        match parse_verdict_tag(out) {
            Err(VerdictTagError::Invalid { raw, reason }) => {
                assert_eq!(raw, "{\"decision\":\"maybe\"}");
                assert!(reason.contains("unknown decision"), "{reason}");
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn missing_decision_field_is_invalid() {
        match parse_verdict_tag("<verdict>{\"foo\":1}</verdict>") {
            Err(VerdictTagError::Invalid { reason, .. }) => {
                assert!(reason.contains("decision"), "{reason}");
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn fenced_body_reads_same_as_bare() {
        let bare = "<verdict>{\"decision\":\"accept\"}</verdict>";
        let fenced = "<verdict>\n```json\n{\"decision\":\"accept\"}\n```\n</verdict>";
        let plain_fence = "<verdict>\n```\n{\"decision\":\"accept\"}\n```\n</verdict>";
        assert_eq!(parse_verdict_tag(bare), Ok("accept".to_string()));
        assert_eq!(parse_verdict_tag(fenced), parse_verdict_tag(bare));
        assert_eq!(parse_verdict_tag(plain_fence), parse_verdict_tag(bare));
    }

    #[test]
    fn error_message_names_ticket_attempt_and_report() {
        let missing = verdict_error_message(105, 2, "/tmp/R", &VerdictTagError::Missing);
        assert!(missing.contains("#105"), "{missing}");
        assert!(missing.contains("attempt 2"), "{missing}");
        assert!(missing.contains("/tmp/R"), "{missing}");
        let invalid = verdict_error_message(
            105,
            2,
            "/tmp/R",
            &VerdictTagError::Invalid {
                raw: "{oops".to_string(),
                reason: "bad JSON".to_string(),
            },
        );
        assert!(invalid.contains("#105"), "{invalid}");
        assert!(invalid.contains("attempt 2"), "{invalid}");
        assert!(invalid.contains("/tmp/R"), "{invalid}");
        assert!(invalid.contains("{oops"), "{invalid}");
    }

    #[test]
    fn transcript_prefers_tag_falls_back_to_legacy_line() {
        // Tag present: authoritative even when the human line disagrees.
        let mixed = "VERDICT: accept\n<verdict>{\"decision\":\"changes_requested\"}</verdict>\n";
        assert_eq!(
            verdict_of_transcript(mixed),
            Some("changes_requested".to_string())
        );
        // Pre-tag transcript: legacy line still reads.
        assert_eq!(
            verdict_of_transcript("notes\nVERDICT: accept\n"),
            Some("accept".to_string())
        );
        assert_eq!(verdict_of_transcript("nothing here\n"), None);
    }
}
