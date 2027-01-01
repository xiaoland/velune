use std::{
    env,
    process::{Command, ExitCode},
};

mod wire_contract;

const HELP: &str = "Usage: cargo xtask graph [CARGO TREE OPTIONS] | wire-contract [--update]";

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1);
    match arguments
        .next()
        .as_deref()
        .and_then(std::ffi::OsStr::to_str)
    {
        Some("graph") => graph(arguments),
        Some("wire-contract") => match arguments
            .next()
            .as_deref()
            .and_then(std::ffi::OsStr::to_str)
        {
            None => wire_contract::run(false),
            Some("--update") if arguments.next().is_none() => wire_contract::run(true),
            _ => {
                eprintln!("{HELP}");
                ExitCode::from(2)
            }
        },
        None | Some("--help" | "-h") => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn graph(arguments: impl Iterator<Item = std::ffi::OsString>) -> ExitCode {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");
    #[allow(
        clippy::disallowed_methods,
        reason = "This standalone CLI launches Cargo outside the application"
    )]
    let result = Command::new(cargo)
        .args(["tree", "--manifest-path", manifest])
        .args(arguments)
        .status();
    match result {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(
            status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(1),
        ),
        Err(error) => {
            eprintln!("cargo tree: {error}");
            ExitCode::FAILURE
        }
    }
}
