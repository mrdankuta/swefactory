# Code map

The `factory_lib` crate (`swefactory/src/`) is split by responsibility. `lib.rs`
is only the module map: every module is re-exported at the crate root, so
`factory_lib::item` paths and `use super::*` inside modules are unchanged.
Items are `pub(crate)` by default; only the ones integration tests and the
Tauri shell call are `pub`.

| Area | Modules |
|---|---|
| CLI surface | `cli` (parser, subcommands, `run()`, start-here screen) |
| Project setup | `init` (templates, stack detection, seeding), `doctor`, `project` (switcher, telemetry, `start`), `onboard` |
| Spec protocol | `freeze` (freeze / sync / verify-freeze, check runner) |
| Dispatch core | `ledger` (records, locks, timeouts), `runner` (phase runner), `attempts` (lifecycle + single pass), `dispatch_cmds` (`dispatch` subcommands), `briefing` (verdict tags, answers, prompts), `selftest`, `cutover` |
| Observability | `status`, `log`, `transcript`, `watch`, `outcome` (figures + date helpers), `gh` (gh/git seams, handoff, reconcile) |
| Experiments & state | `fork`, `facts` |
| Terminals | `hc` (herdr-core sidecar, presence, peeks) |
| Release | `release` (trains), `land` (human land) |
| Web UI | `server` (router, `factory ui`), `board`, `ticket_detail`, `dispatcher_ui`, `git_files`, `train_review`, `streams` (SSE) |
| Desktop client | `desktop` (board feed, rail, policies), `review` (review routing) |
| Tests | `unit_tests` (crate-internal unit tests; integration tests live in `swefactory/tests/`) |

Rules of thumb:

- A new command: its `Commands` variant goes in `cli`, its implementation in the
  area module above; keep `cmd_*` thin over reusable functions so the web UI and
  the Tauri shell call the same code.
- `tokio::` is allowed only in `server` and `streams` (guarded by a test); dispatch
  stays shell-out only.
- Several tests grep source text for read-only guarantees (for example
  `desktop.rs`); when moving a function, move its guard test's path with it.
