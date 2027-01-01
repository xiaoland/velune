//! Check the typed JSON contract of the application wire envelope.
mod schema;
mod source;

use self::source::Sources;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::ExitCode,
};

const VERSION_NAME: &str = "APPLICATION_WIRE_VERSION";
const SNAPSHOT: &str = "packages/remote/application-wire.json";

#[derive(Serialize, Deserialize)]
struct Contract {
    version: u16,
    types: BTreeMap<String, String>,
}

fn read_contract(root: &Path) -> Result<Contract, String> {
    let sources = Sources::load(root)?;
    let version = sources.application_wire_version()?;
    let types = sources.contract(&[
        "velune_remote::protocol::Envelope",
        "velune_remote::protocol::Request",
        "velune_remote::protocol::Reply",
        "velune_remote::mesh::RoutedRequest",
    ])?;
    Ok(Contract { version, types })
}

pub(super) fn run(update: bool) -> ExitCode {
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    match check(&root, update) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn check(root: &Path, update: bool) -> Result<(), String> {
    let current = read_contract(root)?;
    let path = root.join(SNAPSHOT);
    let previous = std::fs::read_to_string(&path)
        .map_err(|error| error.to_string())
        .and_then(|text| {
            serde_json::from_str::<Contract>(&text).map_err(|error| error.to_string())
        });
    match previous {
        Ok(previous) => {
            let changed: Vec<_> = current
                .types
                .keys()
                .chain(previous.types.keys())
                .filter(|key| current.types.get(*key) != previous.types.get(*key))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            if changed.is_empty() && current.version == previous.version {
                println!(
                    "{VERSION_NAME} {}: {} wire declarations match",
                    current.version,
                    current.types.len()
                );
                return Ok(());
            }
            if !changed.is_empty() {
                eprintln!(
                    "Changed application wire declarations: {}",
                    changed
                        .iter()
                        .map(|name| name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                if current.version <= previous.version {
                    return Err(format!(
                        "Application wire structure changed. Increase {VERSION_NAME} in packages/remote/src/protocol.rs (currently {}, recorded {}). Then run cargo xtask wire-contract --update.",
                        current.version, previous.version
                    ));
                }
            }
            if current.version < previous.version {
                return Err(format!("{VERSION_NAME} must not decrease"));
            }
            if !update {
                return Err(format!(
                    "Update {SNAPSHOT} with cargo xtask wire-contract --update"
                ));
            }
        }
        Err(error) if !update || path.exists() => return Err(format!("{SNAPSHOT}: {error}")),
        Err(_) => {}
    }
    let json = serde_json::to_string_pretty(&current).map_err(|error| error.to_string())?;
    std::fs::write(&path, json + "\n").map_err(|error| error.to_string())?;
    println!(
        "Recorded {VERSION_NAME} {} ({} wire declarations)",
        current.version,
        current.types.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_wire_contract_matches() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        check(root, false).unwrap();
    }
}
