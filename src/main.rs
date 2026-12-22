//! Yadigar: private, session-first clipboard history for Wayland and X11.

#![forbid(unsafe_code)]

mod actions;
mod app;
mod backend;
mod backup;
mod capture;
mod classify;
mod config;
mod highlight;
mod i18n;
mod keyring;
mod normalize;
mod password;
mod preview;
mod store;
mod theme;
mod transform;
mod ui;
mod vault;

use gtk::prelude::*;
use gtk::{gio, glib};

use config::Pause;

pub const APP_ID: &str = "io.github.alper_han.yadigar";

const USAGE: &str = "\
Usage: yadigar [COMMAND]

Commands:
  toggle                 Show or hide the clipboard panel (default)
  show, hide             Show or hide the panel
  daemon                 Start in the background and record the clipboard
  --client [toggle|show] Only contact an existing instance; never start recording
  private on [5m|2h]|off|toggle
                         Pause recording, for a while if given, or resume
  private next           Do not record the next copy
  backup FILE            Save all favorites to a new file, encrypted with a password
  restore FILE           Add the favorites of such a file; the present ones stay
                         Both read the password from the terminal or standard input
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
    Private(Private),
    /// The file is the next argument.
    Backup,
    Restore,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Private {
    Toggle,
    Off,
    On,
    /// Minutes.
    For(u32),
    Next,
}

impl Private {
    /// `5m` or `2h`, up to a day.
    fn parse_time(time: &str) -> Option<Self> {
        let (digits, unit) = match time.strip_suffix('h') {
            Some(hours) => (hours, 60),
            None => (time.strip_suffix('m')?, 1),
        };
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let minutes = digits.parse::<u32>().ok()?.checked_mul(unit)?;
        (1..=config::PAUSE_MAX_MIN)
            .contains(&minutes)
            .then_some(Self::For(minutes))
    }

    fn pause(self) -> Option<Pause> {
        match self {
            Self::Toggle if config::pause().is_some() => None,
            Self::Off => None,
            Self::Toggle | Self::On => Some(Pause::Open),
            Self::For(minutes) => Some(Pause::minutes(minutes)),
            Self::Next => Some(Pause::Next),
        }
    }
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
                    "on" => Private::On,
                    "off" => Private::Off,
                    "toggle" => Private::Toggle,
                    "next" => Private::Next,
                    _ => return None,
                })
            }
            // An unknown option is no file name.
            [word, path] if !path.as_ref().as_encoded_bytes().starts_with(b"-") => {
                match word.as_ref().to_str()? {
                    _ if path.as_ref().is_empty() => return None,
                    "backup" => Self::Backup,
                    "restore" => Self::Restore,
                    _ => return None,
                }
            }
            [word, on, time] if word.as_ref() == "private" && on.as_ref() == "on" => {
                Self::Private(Private::parse_time(time.as_ref().to_str()?)?)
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
        Command::Backup | Command::Restore => {
            eprintln!("yadigar: not running; start it first");
            Some(glib::ExitCode::FAILURE)
        }
        Command::Hide | Command::Clear | Command::Quit => Some(glib::ExitCode::SUCCESS),
        Command::Private(private) => Some(match config::set_private(private.pause()) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("yadigar: {e}");
                glib::ExitCode::FAILURE
            }
        }),
        _ => None,
    }
}

/// Make the path absolute, and pass the password on through standard input.
fn prepare_backup(command: Command, path: &mut String) -> std::io::Result<()> {
    *path = std::path::absolute(&path)?
        .into_os_string()
        .into_string()
        .map_err(|_| vault::invalid())?;
    password::pass_on(command == Command::Backup)
}

fn main() -> glib::ExitCode {
    let Ok(mut argv) = std::env::args_os()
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

    if matches!(command, Command::Backup | Command::Restore)
        && let Err(e) = prepare_backup(command, &mut argv[2])
    {
        eprintln!("yadigar: {e}");
        return glib::ExitCode::FAILURE;
    }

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
        for (args, private) in [
            (&["private", "toggle"][..], Private::Toggle),
            (&["private", "next"], Private::Next),
            (&["private", "on"], Private::On),
            (&["private", "on", "5m"], Private::For(5)),
            (&["private", "on", "2h"], Private::For(120)),
            (&["private", "on", "24h"], Private::For(1440)),
        ] {
            assert_eq!(Command::parse(args), Some(Command::Private(private)));
        }
        assert_eq!(Command::parse(&["backup", "a b"]), Some(Command::Backup));
        assert_eq!(Command::parse(&["restore", "./-x"]), Some(Command::Restore));
        for args in [
            &["private"][..],
            &["backup"],
            &["backup", ""],
            &["restore", "--help"],
            &["backup", "a", "b"],
            &["private", "yes"],
            &["private", "on", "0m"],
            &["private", "on", "1441m"],
            &["private", "on", "25h"],
            &["private", "on", "99999999999h"],
            &["private", "on", "+5m"],
            &["private", "on", "m"],
            &["private", "on", "5"],
            &["private", "on", "5 m"],
            &["private", "next", "5m"],
            &["private", "off", "5m"],
            &["clear", "all"],
            &["quit", "now"],
        ] {
            assert_eq!(Command::parse(args), None);
        }
    }
}
