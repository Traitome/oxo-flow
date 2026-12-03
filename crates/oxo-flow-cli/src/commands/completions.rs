//! Logic for the 'completions' command.

use crate::Cli;
use anyhow::Result;
use clap::CommandFactory;
use clap_complete::{Shell, generate};
use std::io::Write;

pub fn handle_completions(shell: Shell) -> Result<()> {
    let mut cmd = Cli::command();
    let name = cmd.get_name().to_string();
    let mut buf = Vec::new();
    generate(shell, &mut cmd, name, &mut buf);
    match std::io::stdout().write_all(&buf) {
        Ok(()) => Ok(()),
        // Downstream pipe closed early (e.g. `oxo-flow completions bash | head`):
        // exit cleanly instead of panicking inside clap_complete.
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(e.into()),
    }
}
