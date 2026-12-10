use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use command::blocking::Command;

use super::config_edit::{EditError, create_private_dir};

/// Resolves an `IdentityFile` value the way the form writes them: `~/` is the user's home
/// (the parent of `ssh_dir`) and relative paths are relative to that home.
pub fn resolve_identity_path(identity_file: &str, ssh_dir: &Path) -> PathBuf {
    let home = ssh_dir.parent().unwrap_or(ssh_dir);
    match identity_file.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if Path::new(identity_file).is_absolute() => PathBuf::from(identity_file),
        None => home.join(identity_file),
    }
}

/// Picks an unused `<name>_ed25519` file name in `ssh_dir`, derived from the host alias.
pub fn unused_key_name(ssh_dir: &Path, alias: &str) -> String {
    let base: String = alias
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base = if base.trim_matches(['_', '.']).is_empty() {
        "warp".to_string()
    } else {
        base
    };
    let is_free =
        |name: &str| !ssh_dir.join(name).exists() && !ssh_dir.join(format!("{name}.pub")).exists();
    let first = format!("{base}_ed25519");
    if is_free(&first) {
        return first;
    }
    (2..)
        .map(|n| format!("{base}_ed25519_{n}"))
        .find(|name| is_free(name))
        .expect("an unused key name exists")
}

/// Generates a new Ed25519 key pair without a passphrase and returns its `~/.ssh/<name>` path.
pub fn generate_key(ssh_dir: &Path, alias: &str, comment: &str) -> Result<String, EditError> {
    create_private_dir(ssh_dir).map_err(|error| EditError::Key(error.to_string()))?;
    let name = unused_key_name(ssh_dir, alias);
    let output = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"])
        .arg(ssh_dir.join(&name))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| EditError::Key(format!("Couldn't run ssh-keygen: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EditError::Key(format!(
            "ssh-keygen failed: {}",
            stderr.trim()
        )));
    }
    Ok(format!("~/.ssh/{name}"))
}

/// Reads the public half of the key at `identity_file`.
pub fn read_public_key(identity_file: &str, ssh_dir: &Path) -> Result<String, EditError> {
    let private = resolve_identity_path(identity_file, ssh_dir);
    let public = PathBuf::from(format!("{}.pub", private.display()));
    fs::read_to_string(&public)
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
        .ok_or_else(|| EditError::Key(format!("No public key found at {identity_file}.pub")))
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
