use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd] if cmd == "hook" => cuenib::hook::run(),
        [cmd] if cmd == "mcp" => cuenib::mcp::run(),
        [cmd] if cmd == "dsh" => cuenib::dsh::run(),
        [cmd, sub] if cmd == "extractor" && sub == "check" => cuenib::extractor::run_check(false),
        [cmd, sub, flag] if cmd == "extractor" && sub == "check" && flag == "--ping" => {
            cuenib::extractor::run_check(true)
        }
        [cmd, rest @ ..] if cmd == "extract" => cuenib::extractor::run_extract(rest),
        _ => {
            eprintln!("Usage: cuenib <hook|mcp|dsh|extract|extractor check [--ping]>");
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
