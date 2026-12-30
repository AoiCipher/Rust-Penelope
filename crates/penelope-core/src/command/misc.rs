//! Miscellaneous commands: help, modules, history, cd, lcd, reset, reload,
//! SET, DEBUG, exit.

use crate::command::require_selected;
use crate::command::session_ops::show_modules;
use crate::config::set::{get_option, option_names, parse_literal, set_option};
use crate::core::App;
use crate::session::Task;
use crate::util::{color, paint, render_table};

/// `help [command | -a]`.
pub fn cmd_help(app: &mut App, args: &str) -> bool {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        for (group, specs) in app.registry.grouped() {
            println!("\n{}", paint(group, color::YELLOW));
            println!("{}", paint(&"-".repeat(group.chars().count()), color::CYAN));
            let rows: Vec<Vec<String>> = specs
                .iter()
                .map(|spec| {
                    let label = if spec.short.is_empty() {
                        spec.name.to_string()
                    } else {
                        format!("{} ({})", spec.name, spec.short)
                    };
                    vec![paint(&label, color::GREEN), spec.summary.to_string()]
                })
                .collect();
            println!("{}", render_table(&[], &rows, " - "));
        }
        println!();
        return false;
    }
    if trimmed == "-a" {
        let groups: Vec<(String, Vec<&'static str>)> = app
            .registry
            .grouped()
            .into_iter()
            .map(|(group, specs)| {
                (
                    group.to_string(),
                    specs.iter().map(|spec| spec.name).collect(),
                )
            })
            .collect();
        for (group, names) in groups {
            println!(
                "\n{}\n{}",
                paint(&group, color::YELLOW),
                paint(&"=".repeat(group.chars().count()), color::CYAN)
            );
            for name in names {
                show_help(app, name);
            }
        }
        return false;
    }
    match app.registry.resolve(trimmed) {
        crate::menu::registry::Resolution::Found(name) => show_help(app, name),
        crate::menu::registry::Resolution::Ambiguous(_)
        | crate::menu::registry::Resolution::NotFound => {
            app.logger.cmdlog_warning(&format!(
                "No such command: '{}'. Issue 'help' for all available commands",
                trimmed
            ));
        }
    }
    false
}

fn show_help(app: &mut App, name: &str) {
    if let Some(spec) = app.registry.find(name) {
        println!("\n {}\n", paint(name, color::GREEN));
        println!("    {}\n", spec.summary);
        println!("    Usage: {}", spec.usage);
        if name == "run" {
            show_modules(app);
        }
    }
}

/// `modules`.
pub fn cmd_modules(app: &mut App, _args: &str) -> bool {
    show_modules(app);
    false
}

/// `history`.
pub fn cmd_history(app: &mut App, _args: &str) -> bool {
    let history = app.menu.editor.history();
    if history.is_empty() {
        return false;
    }
    let width = history.len().to_string().len();
    for (index, entry) in history.iter().enumerate() {
        println!("  {:>width$}  {}", index + 1, entry);
    }
    false
}

/// `cd [remote path]`.
pub fn cmd_cd(app: &mut App, args: &str) -> bool {
    let Some(session_id) = require_selected(app) else {
        return false;
    };
    let path = args.trim().to_string();
    if path.is_empty() {
        let cwd = app
            .sessions
            .get(&session_id)
            .and_then(|s| s.cwd_cache.clone())
            .unwrap_or_default();
        println!("{}", paint(&cwd, color::YELLOW));
        return false;
    }
    app.with_session(session_id, |_, session| {
        session.push_task(Task::ChangeCwd { path });
    });
    false
}

/// `lcd [local path]`.
pub fn cmd_lcd(app: &mut App, args: &str) -> bool {
    let path = args.trim();
    if path.is_empty() {
        if let Ok(cwd) = std::env::current_dir() {
            println!("{}", paint(&cwd.display().to_string(), color::YELLOW));
        }
        return false;
    }
    let expanded = crate::transfer::open::expand_local_path(&crate::util::shell_unescape(path));
    match std::env::set_current_dir(&expanded) {
        Ok(()) => {
            let cwd = std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or(expanded);
            app.logger.info(&format!(
                "Penelope's local directory changed to: {}",
                paint(&cwd, color::YELLOW)
            ));
        }
        Err(e) => app.logger.error(&format!("{e}")),
    }
    false
}

/// `reset`.
pub fn cmd_reset(app: &mut App, _args: &str) -> bool {
    if crate::platform::has_binary("reset") {
        let _ = std::process::Command::new("reset").status();
    } else {
        app.logger
            .error("'reset' command doesn't exist on the system");
    }
    false
}

/// `reload`.
pub fn cmd_reload(app: &mut App, _args: &str) -> bool {
    match crate::config::rc::load_rc(&mut app.options) {
        Ok(notes) => {
            for note in notes {
                app.logger.warn(&note);
            }
            app.options.apply_proxy();
            app.logger.info("Configuration reloaded");
        }
        Err(e) => app.logger.error(&format!("reload failed: {e}")),
    }
    false
}

/// `SET [option, [value]]`.
pub fn cmd_set(app: &mut App, args: &str) -> bool {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        let mut rows = Vec::new();
        for name in option_names() {
            if let Ok(value) = get_option(&app.options, name) {
                rows.push(vec![paint(name, color::CYAN), paint(&value, color::YELLOW)]);
            }
        }
        println!("{}", render_table(&[], &rows, " => "));
        return false;
    }
    let (name, value_text) = match trimmed.split_once(' ') {
        Some((n, v)) => (n.trim(), Some(v.trim())),
        None => (trimmed, None),
    };
    match value_text {
        None => match get_option(&app.options, name) {
            Ok(value) => println!("{}", paint(&value, color::YELLOW)),
            Err(e) => app.logger.error(&format!("{e}")),
        },
        Some(text) => {
            let before = get_option(&app.options, name).ok();
            let parsed = match parse_literal(text) {
                Ok(v) => v,
                Err(e) => {
                    app.logger.error(&format!("{e}"));
                    return false;
                }
            };
            match set_option(&mut app.options, name, &parsed) {
                Ok(messages) => {
                    for message in messages {
                        app.logger.error(&message);
                    }
                    if name == "proxy" {
                        app.options.apply_proxy();
                    }
                    let after = get_option(&app.options, name).ok();
                    if before != after {
                        if let Some(value) = after {
                            app.logger.info(&format!(
                                "'{}' option set to: {}",
                                name,
                                paint(&value, color::YELLOW)
                            ));
                        }
                    }
                }
                Err(e) => app.logger.error(&format!("{e}")),
            }
        }
    }
    false
}

/// `DEBUG`: limited state inspection console.
///
/// The Python version opens an interactive Python interpreter. The Rust port
/// exposes the same Penelope state through a small fixed command set.
pub fn cmd_debug(app: &mut App, _args: &str) -> bool {
    if !app.interactive {
        app.logger
            .info("DEBUG console requires an interactive terminal");
        return false;
    }
    println!(
        "===> Entering debug console... (commands: options, sessions, listeners, modules, exit)"
    );
    while let Some(line) = app.ask("debug> ") {
        match line.trim() {
            "" | "exit" | "quit" => break,
            "options" => {
                for name in option_names() {
                    if let Ok(value) = get_option(&app.options, name) {
                        println!("{} = {}", name, value);
                    }
                }
            }
            "sessions" => {
                for session in app.sessions.values() {
                    println!(
                        "{}: {} {} {} user={}",
                        session.id,
                        session.name,
                        session.session_type.as_str(),
                        session.os.map(|o| o.as_str()).unwrap_or("?"),
                        session.user
                    );
                }
            }
            "listeners" => {
                for listener in app.listeners.values() {
                    println!("{}: {}:{}", listener.id, listener.host, listener.port);
                }
            }
            "modules" => show_modules(app),
            other => println!("Unknown debug command: {other}"),
        }
    }
    println!("<=== Leaving debug console...");
    false
}

/// `exit` / `quit` / `q`.
pub fn cmd_exit(app: &mut App, _args: &str) -> bool {
    let answer = app
        .ask(&format!(
            "Exit Penelope? ({} active session{}) (y/N): ",
            app.sessions.len(),
            if app.sessions.len() == 1 { "" } else { "s" }
        ))
        .unwrap_or_else(|| {
            if app.interactive {
                String::new()
            } else {
                "y".to_string()
            }
        });
    if answer.trim().eq_ignore_ascii_case("y") {
        app.logger.info("Exited!");
        app.menu.stop = true;
        return true;
    }
    false
}
