//! rsterm: a terminal for X.

use std::env;
use std::process::ExitCode;

use rsterm::args::{self, Command, USAGE};
use rsterm::config::Config;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("rsterm: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    // Before the config, so -v works with a broken one.
    let args = match args::parse(env::args_os().skip(1)).map_err(|e| format!("{e}\n{USAGE}"))? {
        Command::Version => {
            eprintln!("rsterm {}", env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
        Command::Run(args) => args,
    };
    let mut config = Config::load()?;
    args.apply(&mut config);
    config.validate()?;

    rsterm::x::run(&args, config)
}
