use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let result = match args.next().as_deref() {
        Some("hook") if args.next().is_none() => cuenib::hook::run(),
        Some("mcp") if args.next().is_none() => cuenib::mcp::run(),
        Some("dsh") if args.next().is_none() => cuenib::dsh::run(),
        _ => {
            eprintln!("Usage: cuenib <hook|mcp|dsh>");
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
