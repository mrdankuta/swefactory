//! swefactory library: command implementations live here so the CLI and the
//! Axum handlers call the same functions. See the module map below.

use askama::Template;
use clap::{Parser, Subcommand};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

mod sqlite;

// Module map (see each file's header). Everything is re-exported at the
// crate root so `factory_lib::item` paths and sibling `use super::*` keep
// working: the split is purely organizational.
mod attempts;
mod board;
mod briefing;
mod cli;
mod cutover;
mod desktop;
mod dispatch_cmds;
mod dispatcher_ui;
mod doctor;
mod facts;
mod fork;
mod freeze;
mod gh;
mod git_files;
mod hc;
mod init;
mod land;
mod ledger;
mod log;
mod onboard;
mod outcome;
mod project;
mod release;
mod review;
mod runner;
mod selftest;
mod server;
mod status;
mod streams;
mod ticket_detail;
mod train_review;
mod transcript;
#[cfg(test)]
mod unit_tests;
mod watch;
use attempts::*;
pub use board::*;
pub use briefing::*;
pub use cli::*;
pub use cutover::*;
pub use desktop::*;
pub use dispatch_cmds::*;
pub use dispatcher_ui::*;
pub use doctor::*;
pub use facts::*;
pub use fork::*;
pub use freeze::*;
pub use gh::*;
pub use git_files::*;
pub use hc::*;
pub use init::*;
pub use land::*;
pub use ledger::*;
pub use log::*;
pub use onboard::*;
pub use outcome::*;
pub use project::*;
pub use release::*;
pub use review::*;
use runner::*;
pub use selftest::*;
pub use server::*;
pub use status::*;
pub use streams::*;
pub use ticket_detail::*;
pub use train_review::*;
pub use transcript::*;
pub use watch::*;
