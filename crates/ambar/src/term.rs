//! Terminal details: colours (TTY only, honouring NO_COLOR) and progress on stderr.

use ambar_core::model::Secret;
use ambar_core::{AmbarError, Code, Result};
use std::io::{IsTerminal, Read, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub enum Style {
    None,
    Bold,
    Dim,
    Red,
    Green,
    Yellow,
    Cyan,
}

pub struct Term {
    color: bool,
}

fn ansi_ok() -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if std::env::var("TERM").as_deref() == Ok("dumb") {
        return false;
    }
    // The classic Windows console shows escape codes literally unless a modern host enabled them.
    !cfg!(windows) || ["WT_SESSION", "TERM_PROGRAM", "ANSICON", "ConEmuANSI", "TERM"].iter().any(|v| std::env::var_os(v).is_some())
}

impl Term {
    pub fn stdout() -> Self {
        Self { color: std::io::stdout().is_terminal() && ansi_ok() }
    }
    pub fn stderr() -> Self {
        Self { color: std::io::stderr().is_terminal() && ansi_ok() }
    }
    pub fn paint(&self, style: Style, s: &str) -> String {
        let code = match style {
            Style::None => return s.to_string(),
            Style::Bold => "1",
            Style::Dim => "2",
            Style::Red => "31",
            Style::Green => "32",
            Style::Yellow => "33",
            Style::Cyan => "36",
        };
        if self.color { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
    }
}

pub fn stderr_is_tty() -> bool {
    std::io::stderr().is_terminal()
}

/// Whether somebody can be asked for a password. The terminals of Git Bash count as terminals but
/// cannot hide what is typed.
pub fn can_ask() -> bool {
    #[cfg(windows)]
    let console = {
        use windows::Win32::System::Console::{CONSOLE_MODE, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE};
        let mut mode = CONSOLE_MODE::default();
        // SAFETY: both calls only read the handle of this process.
        unsafe { GetStdHandle(STD_INPUT_HANDLE).is_ok_and(|h| GetConsoleMode(h, &mut mode).is_ok()) }
    };
    #[cfg(not(windows))]
    let console = true;
    console && std::io::stdin().is_terminal()
}

pub const NO_TERMINAL_HINT: &str =
    "Run the command in a terminal that can ask for it (on Windows not Git Bash), or pass it with --password-stdin.";

/// Asks without showing what is typed.
pub fn ask_password(prompt: &str) -> Result<Secret> {
    let no = || AmbarError::new(Code::PasswordRequired, "This command needs a password.").hint(NO_TERMINAL_HINT);
    if !can_ask() {
        return Err(no());
    }
    rpassword::prompt_password(prompt).map(Secret).map_err(|_| no())
}

/// Asks for a new password twice, again while `check` refuses it or the two differ.
pub fn ask_new_password(prompt: &str, check: impl Fn(&Secret) -> Result<()>) -> Result<Secret> {
    for _ in 0..5 {
        let p = ask_password(prompt)?;
        if let Err(e) = check(&p) {
            eprintln!("{}", e.message);
            continue;
        }
        if ask_password("Again: ")? == p {
            return Ok(p);
        }
        eprintln!("The two are not the same.");
    }
    Err(AmbarError::new(Code::PasswordRequired, "No password was chosen."))
}

pub fn ask_line(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_string())
}

/// Asks for the webhook, which is as secret as a password.
pub fn ask_webhook() -> Result<Secret> {
    let no = || {
        AmbarError::invalid("This command asks for the address of the webhook.")
            .hint("Run it in a terminal that can ask for it (on Windows not Git Bash), or pass it with --webhook-stdin.")
    };
    if !can_ask() {
        return Err(no());
    }
    rpassword::prompt_password("Webhook URL (it is not shown): ").map(Secret).map_err(|_| no())
}

pub fn webhook_from_stdin() -> Result<Secret> {
    let line = line_from(&mut std::io::stdin().lock())?;
    line.map(Secret).ok_or_else(|| AmbarError::invalid("The webhook on standard input is not a line of UTF-8 text."))
}

/// One line of text, or None if it is something else.
fn line_from(input: &mut impl Read) -> Result<Option<String>> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    // Byte by byte: a second password may follow, for the next call.
    while line.len() < 4096 && input.read(&mut byte)? == 1 && byte[0] != b'\n' {
        line.push(byte[0]);
    }
    let Ok(s) = String::from_utf8(line) else { return Ok(None) };
    let s = s.trim_start_matches('\u{feff}').trim_end_matches('\r');
    Ok((!s.chars().any(char::is_control)).then(|| s.to_string()))
}

/// One password from a line of standard input. What is wrong with it is not repeated.
pub fn password_from(input: &mut impl Read) -> Result<Secret> {
    let s = line_from(input)?.ok_or_else(|| AmbarError::invalid("The password on standard input is not a line of UTF-8 text."))?;
    if s.is_empty() {
        return Err(AmbarError::new(Code::PasswordRequired, "There is no password on standard input.").hint("Write it as one line."));
    }
    Ok(Secret(s))
}

pub fn password_from_stdin() -> Result<Secret> {
    password_from(&mut std::io::stdin().lock())
}

static DREW: AtomicBool = AtomicBool::new(false);

/// One updating line on stderr, at most ten times a second.
#[derive(Default)]
pub struct StderrProgress {
    last: Mutex<Option<Instant>>,
}

impl ambar_client::Progress for StderrProgress {
    fn update(&self, stage: &str, done: u64, total: u64) {
        let mut last = self.last.lock().unwrap();
        let now = Instant::now();
        if last.is_some_and(|l| now - l < Duration::from_millis(100)) && done < total {
            return;
        }
        *last = Some(now);
        let line = match done.saturating_mul(100).checked_div(total) {
            Some(pct) => format!("{stage}: {pct}% ({done}/{total})"),
            None => format!("{stage}…"),
        };
        let mut e = std::io::stderr().lock();
        // Padding instead of an erase sequence: works on every console.
        let _ = write!(e, "\r{line:<79}");
        let _ = e.flush();
        DREW.store(true, Ordering::Relaxed);
    }
}

pub fn clear_progress_line() {
    if DREW.swap(false, Ordering::Relaxed) {
        let mut e = std::io::stderr().lock();
        let _ = write!(e, "\r{:79}\r", "");
        let _ = e.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_from_a_pipe() {
        let read = |b: &[u8]| password_from(&mut &b[..]).map(|s| s.0);
        assert_eq!(read("çok gizli\r\n".as_bytes()).unwrap(), "çok gizli");
        assert_eq!(read("\u{feff} spaces stay ".as_bytes()).unwrap(), " spaces stay ");
        let mut two = &b"old one\nnew one"[..];
        assert_eq!(password_from(&mut two).unwrap().0, "old one");
        assert_eq!(password_from(&mut two).unwrap().0, "new one");
        assert_eq!(password_from(&mut two).unwrap_err().code, Code::PasswordRequired);
        assert_eq!(read(b"\r\n").unwrap_err().code, Code::PasswordRequired);
        // UTF-16 from a shell that thinks it knows better, and Latin-5.
        for bad in [&b"s\0e\0c\0r\0e\0t\0\n"[..], b"\xfeifre\n"] {
            let e = read(bad).unwrap_err();
            assert!(e.code == Code::Invalid && !e.message.contains("fre"), "{}", e.message);
        }
    }
}
