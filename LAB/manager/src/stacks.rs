//! The repository's own stacks: every `docker-compose*.yml` below `PODS/` (the APK.audio plugins and tools), found at each
//! ask. Only these files can be started: a request names a stack found here, never a path.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// What docker said the last time a stack did not start or stop, by stack.
static FAILURES: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// The repository this program was built from.
fn repository() -> PathBuf {
    let built_from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = std::env::var("APK_LAB_REPOSITORY").map(PathBuf::from).unwrap_or(built_from);
    root.canonicalize().unwrap_or(root)
}

fn walk(folder: &Path, found: &mut BTreeMap<String, PathBuf>) {
    let Ok(listed) = std::fs::read_dir(folder) else { return };
    for entry in listed.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && !matches!(name.as_str(), "node_modules" | "target" | ".git") {
            walk(&path, found);
        } else if kind.is_file() && name.starts_with("docker-compose") && name.ends_with(".yml") {
            // the stack is named by the folder that holds `Docker/`, else by the folder that holds the file
            let holder = path.parent().filter(|parent| parent.ends_with("Docker")).and_then(Path::parent).or(path.parent());
            if let Some(stack) = holder.and_then(Path::file_name) {
                found.entry(stack.to_string_lossy().into_owned()).or_insert(path);
            }
        }
    }
}

/// Gives each stack and its compose file.
fn found() -> BTreeMap<String, PathBuf> {
    let mut stacks = BTreeMap::new();
    walk(&repository().join("PODS"), &mut stacks);
    stacks
}

/// Gives each stack with its state: `running` when one of its containers runs, else `stopped`, or `failed` with why.
pub fn state() -> Value {
    let listed = Command::new("docker").args(["ps", "--format", "{{.Label \"com.docker.compose.project.config_files\"}}"]).output();
    let running = listed.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default();
    let failures = FAILURES.lock().map(|failures| failures.clone()).unwrap_or_default();
    found()
        .into_iter()
        .map(|(id, file)| {
            let runs = running.lines().any(|files| files.split(',').any(|listed_file| Path::new(listed_file) == file));
            let error = failures.get(&id).filter(|_| !runs);
            let state = if runs { "running" } else if error.is_some() { "failed" } else { "stopped" };
            json!({ "id": id, "state": state, "error": error })
        })
        .collect()
}

/// Starts or stops one stack. The work goes on after the answer; what goes wrong shows in [`state`].
pub fn change(id: &str, verb: &str) -> Result<(), String> {
    let file = found().remove(id).ok_or_else(|| format!("no stack {id}"))?;
    let mut command = Command::new("docker");
    command.args(["compose", "-f"]).arg(&file).env("APKAUDIO_REPO", repository());
    command.args(if verb == "start" { &["up", "--detach"][..] } else { &["stop"][..] });
    let id = id.to_owned();
    std::thread::spawn(move || {
        let failure = match command.output() {
            Ok(output) if output.status.success() => None,
            Ok(output) => Some(String::from_utf8_lossy(&output.stderr).trim().chars().take(600).collect()),
            Err(error) => Some(error.to_string()),
        };
        if let Ok(mut failures) = FAILURES.lock() {
            match failure {
                Some(failure) => failures.insert(id, failure),
                None => failures.remove(&id),
            };
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stack_that_is_not_in_the_repository_is_refused() {
        assert!(super::change("../../etc", "start").is_err());
    }
}
