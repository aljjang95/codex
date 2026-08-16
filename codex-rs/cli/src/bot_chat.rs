//! Launcher for the always-on dispatcher window (`codex bot` / `codex bot chat`).
//!
//! The window is ONE durable interactive thread: every launch resumes the
//! same thread (stored in the bot state directory), the first launch seeds it
//! with the dispatcher briefing, and returning visits auto-deliver the results
//! of background jobs that finished while the window was closed.
//!
//! While the window is open, an embedded background ticker (running in this
//! launcher process, outside the session sandbox) drains the bot inbox every
//! few seconds, so `codex bot enqueue` calls made by the model in-thread turn
//! into detached workers without approvals and without a second session. The
//! bot state directory is added to the session's writable roots so those
//! in-thread enqueues are permitted by the sandbox.

use codex_arg0::Arg0DispatchPaths;
use codex_bot::ChatArgs;
use codex_bot::ThreadChoice;
use codex_core::config::find_codex_home;
use codex_tui::AppExitInfo;
use codex_tui::Cli as TuiCli;
use codex_utils_cli::CliConfigOverrides;
use std::time::Duration;

/// Opens the dispatcher window and returns the TUI's exit info.
pub(crate) async fn run_bot_chat(
    chat_args: ChatArgs,
    mut interactive: TuiCli,
    root_config_overrides: CliConfigOverrides,
    remote: Option<String>,
    remote_auth_token_env: Option<String>,
    arg0_paths: Arg0DispatchPaths,
) -> anyhow::Result<AppExitInfo> {
    let codex_home = find_codex_home()?;
    let bot_dir = chat_args
        .bot_dir
        .unwrap_or_else(|| codex_home.as_path().join("bot"));

    let thread_choice = if chat_args.new_thread {
        ThreadChoice::StartFresh
    } else {
        ThreadChoice::Reuse
    };
    let launch = codex_bot::prepare_chat_launch(&bot_dir, thread_choice)?;

    interactive.resume_picker = false;
    interactive.resume_last = false;
    interactive.resume_session_id = launch.resume_thread_id;
    if interactive.prompt.is_none() {
        interactive.prompt = launch.initial_prompt;
    }
    // Let the model enqueue background work in-thread without approval
    // prompts: the bot inbox lives outside the workspace, so it must be an
    // explicitly writable root.
    interactive.shared.add_dir.push(bot_dir.clone());
    crate::prepend_config_flags(&mut interactive.config_overrides, root_config_overrides);

    let ticker = codex_bot::spawn_background_ticker(
        bot_dir.clone(),
        Duration::from_secs(chat_args.tick_interval_secs),
        chat_args.max_parallel,
    );
    let exit_info =
        crate::run_interactive_tui(interactive, remote, remote_auth_token_env, arg0_paths).await;
    ticker.stop();
    let exit_info = exit_info?;

    codex_bot::record_chat_exit(
        &bot_dir,
        exit_info.thread_id.as_ref().map(ToString::to_string),
    )?;
    Ok(exit_info)
}
