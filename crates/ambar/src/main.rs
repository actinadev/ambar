//! `ambar`: server, client, GUI and MCP server in one binary. See docs/DESIGN.md.

mod aisetup;
mod cli;
mod daily;
mod discord;
mod doctor;
mod gui;
mod host;
mod instance;
mod mcp;
mod net;
mod ops;
mod plugins;
mod service;
mod setup;
mod term;
mod thumb;
mod update;
mod web;
#[cfg(windows)]
mod win;
#[cfg(any(windows, target_os = "macos"))]
mod window;

use clap::Parser;
use serde_json::json;

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // Double-clicking the exe (no arguments) and links on web pages open the app. A link comes from
    // outside: it is the first argument, and whatever follows it is ignored.
    let link = args.get(1).and_then(|a| a.to_str()).filter(|a| a.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("ambar:")));
    if args.len() <= 1 || link.is_some() {
        std::process::exit(open_app(link));
    }
    // The console policy in the manifest is for the app; commands have a console, as ever.
    #[cfg(windows)]
    if args[1] != "ui" {
        win::ensure_console();
    } else if !args.iter().any(|a| a == "--no-browser") && leave_console() {
        return;
    }
    let json_mode = args.iter().skip(1).take_while(|a| *a != "--").any(|a| a == "--json");
    let cli = match cli::Cli::try_parse_from(&args) {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                let _ = e.print();
                std::process::exit(0);
            }
            if json_mode {
                let msg = e.render().to_string();
                let first = msg.lines().next().unwrap_or("invalid command line").trim_start_matches("error: ").to_string();
                let err = ambar_core::AmbarError::invalid(first).hint(msg.trim().to_string());
                println!("{}", json!({"ok": false, "error": err}));
            } else {
                let _ = e.print();
            }
            std::process::exit(2);
        }
    };
    if cli.cmd.is_none() {
        let code = match gui::run(0, true, cli.agent.clone()) {
            Ok(()) => 0,
            Err(e) => {
                cli::print_error(&e);
                1
            }
        };
        std::process::exit(code);
    }
    std::process::exit(cli::run(cli));
}

/// Whether the app goes on in a new process, without the console Windows made for it.
#[cfg(windows)]
fn leave_console() -> bool {
    std::env::var_os("AMBAR_NO_BROWSER").is_none() && win::leave_own_console()
}

fn open_app(link: Option<&str>) -> i32 {
    #[cfg(windows)]
    if leave_console() {
        return 0;
    }
    let agent = std::env::var("AMBAR_AGENT").ok();
    let r = match link {
        Some(l) => gui::open_link(l, agent),
        None => gui::run(0, true, agent),
    };
    let Err(e) = r else { return 0 };
    #[cfg(windows)]
    win::ensure_console();
    cli::print_error(&e);
    // Keep the window open long enough to read the error.
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        eprintln!("Press Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    1
}
