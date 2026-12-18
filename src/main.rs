//! A terminal multiplexer for AI CLI agents (Claude Code, opencode, Copilot
//! CLI, Qwen Code and others).

mod app;
mod app_name;
mod config;
mod handoff;
mod input;
mod manager;
mod mcp;
mod orch;
mod plan;
mod provider;
mod session;
mod textinput;
mod ui;
mod worker;

use std::io::stdout;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser};
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture};

use crate::manager::Manager;

#[derive(Parser, Debug)]
#[command(version)]
struct Cli {
    /// The providers to start, for example `claude opencode`.
    providers: Vec<String>,

    /// The command name. It changes the config dir, the MCP server name and the env var prefix.
    #[arg(long)]
    name: Option<String>,

    /// The config file to use.
    #[arg(long, short)]
    config: Option<PathBuf>,

    /// Show the path of the config file and stop.
    #[arg(long)]
    print_config_path: bool,

    /// Show the providers in the config and stop.
    #[arg(long)]
    list_providers: bool,
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let app = app_name::from_process(app_name::prescan_flag(&args).as_deref());
    // A CLI hook runs `<exe> hook plan`. It does not start the TUI.
    if args.windows(2).any(|w| w[0] == "hook" && w[1] == "plan") {
        plan::run_hook(&session::hook_url_var(&app));
        return Ok(());
    }
    let cmd = Cli::command()
        .name(app.clone())
        .bin_name(app.clone())
        .about(format!("{app}: run many AI CLI agents in one terminal and pass tasks between them"));
    let cli = Cli::from_arg_matches(&cmd.get_matches())?;

    let config_path = cli.config.clone().unwrap_or_else(|| config::default_path(&app));
    if cli.print_config_path {
        println!("{}", config_path.display());
        return Ok(());
    }
    let cfg = config::load(&config_path)?;
    if cli.list_providers {
        for p in &cfg.providers {
            let mcp = if p.has_mcp() { "mcp" } else { "-" };
            println!("{:<10} {:<22} {:<4} {} {}", p.name, p.display_name(), mcp, p.command, p.args.join(" "));
        }
        return Ok(());
    }
    for name in &cli.providers {
        if cfg.provider(name).is_none() {
            anyhow::bail!("unknown provider `{name}`. Use --list-providers. Config: {}", config_path.display());
        }
    }

    let _log_guard = init_logging(&app);

    let rt = tokio::runtime::Runtime::new()?;
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .context("cannot start the MCP server")?;
    let port = listener.local_addr()?.port();
    let shared = Arc::new(Mutex::new(Manager::new(app.clone(), cfg, format!("http://127.0.0.1:{port}"))));
    let router = mcp::router(shared.clone());
    rt.spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            tracing::error!("MCP server stopped: {e}");
        }
    });
    tracing::info!("MCP server on port {port}");

    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(
        stdout(),
        EnableMouseCapture,
        EnableBracketedPaste,
        crossterm::terminal::SetTitle(&app)
    );
    let result = app::run(&mut terminal, shared.clone(), cli.providers);
    let _ = crossterm::execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();

    // Stop all agent processes before the runtime stops.
    shared.lock().map(|mut m| m.sessions.clear()).ok();
    rt.shutdown_background();
    result
}

/// Writes logs to a file, because the TUI uses the terminal.
fn init_logging(app: &str) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let dir = std::env::temp_dir().join(app);
    std::fs::create_dir_all(&dir).ok()?;
    let file = tracing_appender::rolling::never(&dir, format!("{app}.log"));
    let (writer, guard) = tracing_appender::non_blocking(file);
    tracing_subscriber::fmt().with_writer(writer).with_ansi(false).init();
    Some(guard)
}
