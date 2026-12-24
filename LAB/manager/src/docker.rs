//! The bench's containers: one compose service for each instrument (LAB/Docker/docker-compose.yml).

use serde_json::{json, Value};
use std::process::Command;

/// The compose file of the bench, set at build time from this crate's place in the repository.
const COMPOSE_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../Docker/docker-compose.yml");
/// The instruments, as the XTM (Ward-Beck XTM console) LAB TEST BENCH names them (its src/app/bench-buckets.ts).
pub const INSTRUMENTS: [&str; 12] = ["scope", "spectrum", "multimeter", "function", "signal", "supply", "load", "impedance", "logic", "counter", "audio", "network"];

fn compose(arguments: &[&str]) -> Command {
    let file = std::env::var("TEST_EQUIPMENT_COMPOSE").unwrap_or_else(|_| COMPOSE_FILE.to_owned());
    let mut command = Command::new("docker");
    command.args(["compose", "-f", &file]).args(arguments);
    command
}

/// Gives the state of docker and of each instrument's container.
pub fn state() -> Value {
    let listed = compose(&["ps", "--all", "--format", "{{.Service}}\t{{.State}}"]).output();
    let (available, error, rows) = match listed {
        Ok(output) if output.status.success() => (true, String::new(), String::from_utf8_lossy(&output.stdout).into_owned()),
        Ok(output) => (false, String::from_utf8_lossy(&output.stderr).trim().to_owned(), String::new()),
        Err(error) => (false, error.to_string(), String::new()),
    };
    let modules: Vec<Value> = INSTRUMENTS
        .iter()
        .map(|id| {
            let state = rows.lines().filter_map(|row| row.split_once('\t')).find(|(service, _)| service == id).map_or("stopped", |(_, state)| state);
            json!({ "id": id, "state": state })
        })
        .collect();
    json!({ "docker": { "available": available, "error": error }, "modules": modules })
}

/// Starts or stops one instrument (`all`: every one). The work goes on after the answer: a first start builds the image.
pub fn change(id: &str, verb: &str) -> Result<(), String> {
    let services: Vec<&str> = match id {
        "all" => INSTRUMENTS.to_vec(),
        _ => vec![*INSTRUMENTS.iter().find(|name| **name == id).ok_or_else(|| format!("no instrument {id}"))?],
    };
    let mut arguments: Vec<&str> = if verb == "start" { vec!["up", "--detach"] } else { vec!["stop"] };
    arguments.extend(services);
    let mut command = compose(&arguments);
    std::thread::spawn(move || {
        if let Err(error) = command.status() {
            eprintln!("docker compose did not run: {error}");
        }
    });
    Ok(())
}
