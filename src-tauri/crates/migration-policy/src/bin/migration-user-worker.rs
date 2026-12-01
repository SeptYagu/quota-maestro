//! Worker used only by the bounded interactive-user prototype.
use migration_policy::user_context::{current_user_context, verify_interactive_user};
use std::io::{self, IsTerminal, Read};

fn run() -> Result<(), ()> {
    if std::env::args_os().skip(1).collect::<Vec<_>>() != ["--verify-interactive"]
        || io::stdin().is_terminal()
    {
        return Err(());
    }
    let mut expected = [0u8; 32];
    io::stdin().read_exact(&mut expected).map_err(|_| ())?;
    let user = current_user_context().map_err(|_| ())?;
    if expected != user.user_binding() {
        return Err(());
    }
    verify_interactive_user(&user).map_err(|_| ())
}

fn main() {
    if run().is_err() {
        // Do not print user identifiers or account resolution details.
        std::process::exit(1);
    }
}
