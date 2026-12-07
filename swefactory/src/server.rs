//! The Axum router and `factory ui` / `factory serve` bring-up.

use super::*;

/// Handler shape for UI tickets: board page + polling fragment + health.
/// All GETs are read-only observers (same contract as `status`/`log`).
pub fn web_router() -> axum::Router {
    axum::Router::new()
        .route("/", axum::routing::get(board_page_handler))
        .route(
            "/fragments/board",
            axum::routing::get(board_fragment_handler),
        )
        .route("/tickets/{number}", axum::routing::get(ticket_page_handler))
        .route(
            "/fragments/ticket/{number}",
            axum::routing::get(ticket_fragment_handler),
        )
        .route(
            "/api/tickets/{number}",
            axum::routing::get(ticket_api_handler),
        )
        .route("/dispatch", axum::routing::get(dispatcher_page_handler))
        .route(
            "/fragments/dispatch",
            axum::routing::get(dispatcher_fragment_handler),
        )
        .route(
            "/dispatch/stop",
            axum::routing::post(dispatcher_stop_handler),
        )
        .route(
            "/dispatch/resume",
            axum::routing::post(dispatcher_resume_handler),
        )
        .route(
            "/dispatch/concurrency",
            axum::routing::post(dispatcher_concurrency_handler),
        )
        .route("/git", axum::routing::get(git_page_handler))
        .route("/fragments/git", axum::routing::get(git_fragment_handler))
        .route("/api/git", axum::routing::get(git_api_handler))
        .route("/files", axum::routing::get(files_page_handler))
        .route(
            "/fragments/files/tree",
            axum::routing::get(files_tree_fragment_handler),
        )
        .route(
            "/fragments/files/view",
            axum::routing::get(file_view_fragment_handler),
        )
        .route(
            "/fragments/files/search",
            axum::routing::get(files_search_fragment_handler),
        )
        .route("/train", axum::routing::get(train_review_page_handler))
        .route(
            "/fragments/train",
            axum::routing::get(train_review_fragment_handler),
        )
        .route("/streams/board", axum::routing::get(stream_board_handler))
        .route(
            "/streams/ticket/{number}",
            axum::routing::get(stream_ticket_handler),
        )
        .route(
            "/streams/dispatch",
            axum::routing::get(stream_dispatch_handler),
        )
        .route("/train/land", axum::routing::post(train_land_handler))
        .route("/onboard", axum::routing::get(onboard_page_handler))
        .route(
            "/fragments/onboard",
            axum::routing::get(onboard_fragment_handler),
        )
        .route("/onboard/idea", axum::routing::post(onboard_idea_handler))
        .route(
            "/onboard/approve",
            axum::routing::post(onboard_approve_handler),
        )
        .route(
            "/onboard/change",
            axum::routing::post(onboard_change_handler),
        )
        .route(
            "/health",
            axum::routing::get(|| async { web_health_response() }),
        )
}

/// True for loopback binds (127.0.0.1, ::1, localhost, with or without port).
pub(crate) fn ui_addr_is_local(addr: &str) -> bool {
    let host = addr
        .rsplit(':')
        .next()
        .unwrap_or(addr)
        .trim_matches(|c| c == '[' || c == ']');
    let host = addr
        .rsplit_once(':')
        .map(|(h, _)| h.trim().trim_matches(|c| c == '[' || c == ']'))
        .unwrap_or(host);
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}

/// Serve the board until interrupted. Blocks on a Tokio runtime created
/// here so the sync `run()` CLI keeps one code path for binary + handlers.
pub fn web_serve(addr: &str, allow_remote: bool) -> Result<(), String> {
    web_serve_opts(addr, allow_remote, false)
}

/// Best-effort "open this URL in the user's browser". Never fails the
/// server: a missing opener just means the user clicks the printed link.
fn open_in_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// `web_serve` plus the front-door behavior: when `open` is set and stdout
/// is an interactive terminal, open the board in the browser once bound.
pub fn web_serve_opts(addr: &str, allow_remote: bool, open: bool) -> Result<(), String> {
    if !allow_remote && !ui_addr_is_local(addr) {
        return Err(format!(
            "refusing non-localhost bind {addr}: pass --allow-remote to expose the factory UI explicitly"
        ));
    }
    let owned = addr.to_string();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start UI runtime: {e}"))?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&owned)
            .await
            .map_err(|e| format!("cannot bind {owned}: {e}"))?;
        println!("factory ui serving the board on http://{owned} (board at /)");
        if open && std::io::IsTerminal::is_terminal(&std::io::stdout()) {
            open_in_browser(&format!("http://{owned}/"));
        }
        axum::serve(listener, web_router())
            .await
            .map_err(|e| format!("factory ui failed: {e}"))
    })
}

/// `factory ui` / `factory serve`: bind and serve the board. Exit 0 once
/// the server stops cleanly; nonzero with a plain-English cause when the
/// address is rejected or the listener cannot start.
pub fn cmd_ui(addr: &str, allow_remote: bool, json: bool, open: bool) -> i32 {
    match web_serve_opts(addr, allow_remote, open) {
        Ok(()) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"serving": false, "addr": addr, "stopped": true})
                );
            }
            0
        }
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"error": e, "addr": addr}));
            }
            eprintln!("{e}");
            1
        }
    }
}

/// POST /onboard/idea: run the same `cmd_onboard` as
/// `factory onboard --idea ...` (blocking work off the async runtime),
/// then back to the screen, which shows the draft once it exists.
pub async fn onboard_idea_handler(
    axum::Form(form): axum::Form<OnboardIdeaForm>,
) -> axum::response::Redirect {
    let blank = |s: String| {
        let t = s.trim().to_string();
        (!t.is_empty()).then_some(t)
    };
    let opts = OnboardOpts {
        plain: true,
        repo: blank(form.repo),
        new: blank(form.new),
        visibility: None,
        idea: blank(form.idea),
        approve: false,
        change: None,
    };
    let code = tokio::task::spawn_blocking(move || cmd_onboard(false, opts))
        .await
        .unwrap_or(1);
    if code == 0 {
        axum::response::Redirect::to("/onboard")
    } else {
        axum::response::Redirect::to("/onboard?failed=1")
    }
}
