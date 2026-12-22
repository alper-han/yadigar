//! Asks for the password of a backup and hands it to the running instance.
//!
//! The standard input travels to that instance as an open file, so the
//! password never appears in an argument or a message.

use std::io::{self, BufRead, IsTerminal, StdinLock, Write};

use rustix::termios::{
    LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcsetattr,
};

pub const MAX: usize = 1024;
const CTRL_C: u8 = 3;

/// Hides what is typed while it exists. Ctrl+C then ends the line instead of
/// the process, which would leave the terminal like that.
struct Hidden(Termios);

impl Hidden {
    fn new() -> io::Result<Self> {
        let modes = tcgetattr(io::stdin())?;
        let mut hidden = modes.clone();
        hidden
            .local_modes
            .remove(LocalModes::ECHO | LocalModes::ISIG);
        hidden.local_modes.insert(LocalModes::ECHONL);
        hidden.special_codes[SpecialCodeIndex::VEOL] = CTRL_C;
        tcsetattr(io::stdin(), OptionalActions::Flush, &hidden)?;
        Ok(Self(modes))
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.0);
    }
}

fn checked(mut line: Vec<u8>) -> io::Result<Vec<u8>> {
    if line.ends_with(b"\n") {
        line.pop();
    }
    match line.len() {
        0 => Err(io::Error::other("empty password")),
        1..=MAX => Ok(line),
        _ => Err(io::Error::other("password too long")),
    }
}

/// The first line, without its end.
fn first_line(input: impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    input.take(MAX as u64 + 2).read_until(b'\n', &mut line)?;
    checked(line)
}

fn ask(input: &mut StdinLock<'_>, prompt: &str) -> io::Result<Vec<u8>> {
    eprint!("{prompt}: ");
    io::stderr().flush()?;
    // A terminal gives one line at a time.
    let line = input.fill_buf()?.to_vec();
    input.consume(line.len());
    if line.ends_with(&[CTRL_C]) {
        eprintln!();
        return Err(io::Error::other("cancelled"));
    }
    checked(line)
}

/// Read a password, twice from a terminal if `repeat`, and make it the standard
/// input of this process.
pub fn pass_on(repeat: bool) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let password = if input.is_terminal() {
        let _hidden = Hidden::new()?;
        let password = ask(&mut input, "Password")?;
        if repeat && ask(&mut input, "Repeat")? != password {
            return Err(io::Error::other("the passwords differ"));
        }
        password
    } else {
        first_line(&mut input)?
    };
    let (reader, mut writer) = io::pipe()?;
    // Far less than a pipe holds.
    writer.write_all(&password)?;
    rustix::stdio::dup2_stdin(reader)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_one_line_of_limited_length() {
        let longest = "x".repeat(MAX);
        for (input, password) in [
            ("a b\nmore", Some("a b")),
            ("no end", Some("no end")),
            (&format!("{longest}\n"), Some(&longest[..])),
            ("", None),
            ("\nsecond", None),
            (&format!("{longest}x\n"), None),
        ] {
            let read = first_line(input.as_bytes()).ok();
            assert_eq!(read.as_deref(), password.map(str::as_bytes));
        }
    }
}
