//! Yadigar: private, session-first clipboard history for Wayland and X11.

#![forbid(unsafe_code)]

mod actions;
mod app;
mod backend;
mod capture;
mod classify;
mod config;
mod highlight;
mod i18n;
mod keyring;
mod normalize;
mod preview;
mod store;
mod theme;
mod ui;
mod vault;

use gtk::prelude::*;
use gtk::{gio, glib};

pub const APP_ID: &str = "io.github.alper_han.yadigar";

const USAGE: &str = "\
Usage: yadigar [COMMAND]

Commands:
  toggle                 Show or hide the clipboard panel (default)
  show, hide             Show or hide the panel
  daemon                 Start in the background and record the clipboard
  --client [toggle|show] Only contact an existing instance; never start recording
  private on|off|toggle  Pause or resume recording
  clear                  Forget the session history (favorites stay)
  status                 Print the capture backend, item counts and protection of favorites
  quit                   Stop Yadigar; the session history is forgotten
";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Command {
    Toggle,
    Show,
    Hide,
    Daemon,
    Clear,
    Status,
    Quit,
    Private(Option<bool>),
}

impl Command {
    /// The launcher and the D-Bus receiver must accept exactly the same commands.
    fn parse(args: &[impl AsRef<std::ffi::OsStr>]) -> Option<Self> {
        Some(match args {
            [] => Self::Toggle,
            [word] => match word.as_ref().to_str()? {
                "toggle" => Self::Toggle,
                "show" => Self::Show,
                "hide" => Self::Hide,
                "daemon" => Self::Daemon,
                "clear" => Self::Clear,
                "status" => Self::Status,
                "quit" => Self::Quit,
                _ => return None,
            },
            [word, state] if word.as_ref() == "private" => {
                Self::Private(match state.as_ref().to_str()? {
                    "on" => Some(true),
                    "off" => Some(false),
                    "toggle" => None,
                    _ => return None,
                })
            }
            _ => return None,
        })
    }
}

/// Whether a primary instance already owns the application name.
fn running() -> Result<bool, glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)?;
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(APP_ID,).to_variant()),
        Some(glib::VariantTy::new("(b)").expect("type")),
        gio::DBusCallFlags::NONE,
        2000,
        None::<&gio::Cancellable>,
    )
    .map(|reply| reply.child_get::<bool>(0))
}

/// Commands that must not start a new instance when none is running.
fn without_instance(command: Command) -> Option<glib::ExitCode> {
    match command {
        Command::Status => {
            eprintln!("yadigar: not running");
            Some(glib::ExitCode::FAILURE)
        }
        Command::Hide | Command::Clear | Command::Quit => Some(glib::ExitCode::SUCCESS),
        Command::Private(state) => Some(
            match config::set_private(state.unwrap_or_else(|| !config::is_private())) {
                Ok(()) => glib::ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("yadigar: {e}");
                    glib::ExitCode::FAILURE
                }
            },
        ),
        _ => None,
    }
}

fn main() -> glib::ExitCode {
    let Ok(argv) = std::env::args_os()
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>()
    else {
        eprint!("{USAGE}");
        return glib::ExitCode::from(2);
    };
    let args = &argv[1..];
    match args {
        [word] if matches!(word.as_str(), "--help" | "-h" | "help") => {
            print!("{USAGE}");
            return glib::ExitCode::SUCCESS;
        }
        [word] if matches!(word.as_str(), "--version" | "-V") => {
            println!("yadigar {}", env!("CARGO_PKG_VERSION"));
            return glib::ExitCode::SUCCESS;
        }
        _ => {}
    }
    let (client, args) = match args {
        [flag, rest @ ..] if flag == "--client" => (true, rest),
        _ => (false, args),
    };
    let Some(command) = Command::parse(args)
        .filter(|cmd| !client || matches!(cmd, Command::Show | Command::Toggle))
    else {
        eprint!("{USAGE}");
        return glib::ExitCode::from(2);
    };

    let active = match running() {
        Ok(active) => active,
        Err(error) => {
            // A failed bus lookup is not evidence that no monitor is running.
            eprintln!("yadigar: session D-Bus unavailable: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let backend = if active {
        if command == Command::Daemon {
            eprintln!("yadigar: another instance is already running; stop it first");
            return glib::ExitCode::from(3);
        }
        None
    } else {
        if client {
            eprintln!("yadigar: no running instance");
            return glib::ExitCode::FAILURE;
        }
        if let Some(code) = without_instance(command) {
            return code;
        }
        match backend::select() {
            Some(backend) => Some(backend),
            None => {
                eprintln!("yadigar: no Wayland or X11 display found");
                return glib::ExitCode::FAILURE;
            }
        }
    };

    let application = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    application.connect_startup(move |application| {
        if let Some(backend) = backend {
            app::startup(application, backend);
        }
    });
    application.connect_command_line(move |_, line| {
        let args = line.arguments();
        let Some(command) = Command::parse(args.get(1..).unwrap_or_default()) else {
            line.printerr_literal(USAGE);
            return glib::ExitCode::from(2);
        };
        // The primary may have exited between NameHasOwner and registration.
        // Never start a clipboard monitor from a status/clear/quit command.
        if backend.is_none() {
            return without_instance(command).unwrap_or(glib::ExitCode::FAILURE);
        }
        app::command(command, line)
    });
    if client {
        application.run_with_args(&argv[1..])
    } else {
        application.run_with_args(&argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_or_destructive_command_lines() {
        assert_eq!(Command::parse(&[] as &[&str]), Some(Command::Toggle));
        assert_eq!(
            Command::parse(&["private", "toggle"]),
            Some(Command::Private(None))
        );
        for args in [
            &["private"][..],
            &["private", "yes"],
            &["clear", "all"],
            &["quit", "now"],
        ] {
            assert_eq!(Command::parse(args), None);
        }
    }
}
