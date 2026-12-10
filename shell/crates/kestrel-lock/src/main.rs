//! Kestrel lock screen. `kestrel-lock` covers every display with the lock screen and
//! returns once the session is locked, so what runs next, such as putting the computer to
//! sleep, finds it locked. The lock screen itself goes on running until the user's password
//! is typed.

mod auth;
mod screen;

kestrel_style::link_layer_shell_first!();

use std::io::Read;
use std::process::{Command, ExitCode, Stdio};

/// The argument the lock screen itself runs with; a plain `kestrel-lock` starts it.
const SCREEN: &str = "--screen";

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(SCREEN) {
        return screen::run();
    }
    let screen = std::env::current_exe().and_then(|program| {
        Command::new(program)
            .arg(SCREEN)
            .stdout(Stdio::piped())
            .spawn()
    });
    let mut screen = match screen {
        Ok(screen) => screen,
        Err(err) => {
            eprintln!("kestrel-lock: cannot start the lock screen: {err}");
            return ExitCode::FAILURE;
        }
    };
    // It writes a byte once the session is locked. It ends without one if it cannot lock,
    // or if a lock screen is up already.
    let mut locked = [0];
    let told = screen
        .stdout
        .take()
        .is_some_and(|mut output| output.read(&mut locked).is_ok_and(|read| read == 1));
    if told {
        return ExitCode::SUCCESS;
    }
    match screen.wait() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
