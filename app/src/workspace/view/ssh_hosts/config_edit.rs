use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::config::{SshHost, is_literal_alias, parse_group_comment, split_directive};

/// Options the host form writes. Any other line inside an edited `Host` block is preserved.
const MANAGED_KEYWORDS: [&str; 4] = ["hostname", "user", "port", "identityfile"];

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    Invalid(&'static str),
    DuplicateAlias(String),
    /// The host is declared in an included file or shares its `Host` line with other patterns,
    /// so it can't be rewritten safely.
    NotEditable(String),
    Io(String),
    /// Generating or reading an SSH key failed.
    Key(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Invalid(message) => write!(f, "{message}"),
            EditError::DuplicateAlias(alias) => {
                write!(f, "A host named \"{alias}\" already exists")
            }
            EditError::NotEditable(alias) => write!(
                f,
                "\"{alias}\" can't be edited here because it's declared in an included file or \
                 alongside other hosts. Edit ~/.ssh/config directly."
            ),
            EditError::Io(message) => write!(f, "Couldn't update ~/.ssh/config: {message}"),
            EditError::Key(message) => write!(f, "{message}"),
        }
    }
}

impl From<io::Error> for EditError {
    fn from(error: io::Error) -> Self {
        EditError::Io(error.to_string())
    }
}

pub fn validate(host: &SshHost) -> Result<(), EditError> {
    let fields = [
        Some(host.alias.as_str()),
        host.hostname.as_deref(),
        host.user.as_deref(),
        host.identity_file.as_deref(),
        host.group.as_deref(),
    ];
    if fields
        .iter()
        .flatten()
        .any(|field| field.contains(['\n', '\r', '"']))
    {
        return Err(EditError::Invalid(
            "Fields can't contain quotes or line breaks",
        ));
    }
    if host.alias.is_empty() {
        return Err(EditError::Invalid("Name is required"));
    }
    if host.alias.contains(char::is_whitespace)
        || host.alias.contains('#')
        || !is_literal_alias(&host.alias)
    {
        return Err(EditError::Invalid(
            "Name can't contain spaces, #, or the wildcard characters * ? !",
        ));
    }
    match host.hostname.as_deref() {
        None | Some("") => return Err(EditError::Invalid("Host is required")),
        Some(hostname) if hostname.contains(char::is_whitespace) || hostname.contains('#') => {
            return Err(EditError::Invalid("Host can't contain spaces or #"));
        }
        Some(_) => {}
    }
    if host
        .user
        .as_deref()
        .is_some_and(|user| user.contains(char::is_whitespace) || user.contains('#'))
    {
        return Err(EditError::Invalid("User can't contain spaces or #"));
    }
    if host.port == Some(0) {
        return Err(EditError::Invalid("Port must be between 1 and 65535"));
    }
    Ok(())
}

/// Renders the lines of a `Host` block for `host`.
fn render_block(host: &SshHost) -> Vec<String> {
    let mut lines = vec![format!("Host {}", host.alias)];
    if let Some(group) = &host.group {
        lines.push(format!("  # Group: {group}"));
    }
    if let Some(hostname) = &host.hostname {
        lines.push(format!("  HostName {hostname}"));
    }
    if let Some(user) = &host.user {
        lines.push(format!("  User {user}"));
    }
    if let Some(port) = host.port {
        lines.push(format!("  Port {port}"));
    }
    if let Some(identity_file) = &host.identity_file {
        if identity_file.contains(char::is_whitespace) {
            lines.push(format!("  IdentityFile \"{identity_file}\""));
        } else {
            lines.push(format!("  IdentityFile {identity_file}"));
        }
    }
    lines
}

fn is_block_boundary(line: &str) -> bool {
    split_directive(line).is_some_and(|(keyword, _)| {
        keyword.eq_ignore_ascii_case("host") || keyword.eq_ignore_ascii_case("match")
    })
}

fn is_managed_line(line: &str) -> bool {
    parse_group_comment(line).is_some()
        || split_directive(line).is_some_and(|(keyword, _)| {
            MANAGED_KEYWORDS.contains(&keyword.to_ascii_lowercase().as_str())
        })
}

fn host_patterns(line: &str) -> Option<Vec<String>> {
    let (keyword, args) = split_directive(line)?;
    keyword.eq_ignore_ascii_case("host").then_some(args)
}

fn declares_alias(contents: &str, alias: &str) -> bool {
    contents
        .lines()
        .filter_map(host_patterns)
        .any(|patterns| patterns.iter().any(|p| p == alias))
}

/// The line range `[start, end)` of the block that declares `alias` on its own `Host` line.
/// Unindented comments and blank lines just before the next block belong to that next block.
fn block_range(lines: &[&str], alias: &str) -> Result<Option<(usize, usize)>, EditError> {
    let declarations: Vec<(usize, Vec<String>)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| host_patterns(line).map(|patterns| (i, patterns)))
        .filter(|(_, patterns)| patterns.iter().any(|p| p == alias))
        .collect();
    let start = match declarations.as_slice() {
        [] => return Ok(None),
        [(start, patterns)] if patterns.len() == 1 => *start,
        _ => return Err(EditError::NotEditable(alias.to_string())),
    };

    let mut end = lines[start + 1..]
        .iter()
        .position(|line| is_block_boundary(line))
        .map_or(lines.len(), |offset| start + 1 + offset);
    while end > start + 1 {
        let line = lines[end - 1];
        if line.trim().is_empty() || line.starts_with('#') {
            end -= 1;
        } else {
            break;
        }
    }
    Ok(Some((start, end)))
}

fn join_lines(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

/// Adds `host` to the config text, or replaces the block of `original_alias` with it.
pub fn upsert_host(
    contents: &str,
    original_alias: Option<&str>,
    host: &SshHost,
) -> Result<String, EditError> {
    validate(host)?;
    if original_alias != Some(host.alias.as_str()) && declares_alias(contents, &host.alias) {
        return Err(EditError::DuplicateAlias(host.alias.clone()));
    }

    let lines: Vec<&str> = contents.lines().collect();
    let mut output: Vec<String> = Vec::with_capacity(lines.len() + 8);
    match original_alias {
        Some(original_alias) => {
            let (start, end) = block_range(&lines, original_alias)?
                .ok_or_else(|| EditError::NotEditable(original_alias.to_string()))?;
            output.extend(lines[..start].iter().map(|line| line.to_string()));
            output.extend(render_block(host));
            output.extend(
                lines[start + 1..end]
                    .iter()
                    .filter(|line| !is_managed_line(line))
                    .map(|line| line.to_string()),
            );
            output.extend(lines[end..].iter().map(|line| line.to_string()));
        }
        None => {
            // OpenSSH uses the first value it finds for each option, so a new host must come
            // before a catch-all `Host *` block for its own options to take effect.
            let catch_all = lines
                .iter()
                .position(|line| host_patterns(line).is_some_and(|p| p == ["*"]));
            match catch_all {
                Some(index) => {
                    output.extend(lines[..index].iter().map(|line| line.to_string()));
                    output.extend(render_block(host));
                    output.push(String::new());
                    output.extend(lines[index..].iter().map(|line| line.to_string()));
                }
                None => {
                    output.extend(lines.iter().map(|line| line.to_string()));
                    if output.last().is_some_and(|line| !line.trim().is_empty()) {
                        output.push(String::new());
                    }
                    output.extend(render_block(host));
                }
            }
        }
    }
    Ok(join_lines(&output))
}

/// Removes the block that declares `alias`.
pub fn remove_host(contents: &str, alias: &str) -> Result<String, EditError> {
    let lines: Vec<&str> = contents.lines().collect();
    let (start, end) =
        block_range(&lines, alias)?.ok_or_else(|| EditError::NotEditable(alias.to_string()))?;
    let mut output: Vec<String> = lines[..start].iter().map(|l| l.to_string()).collect();
    let mut rest = &lines[end..];
    // Collapse the blank line that separated the removed block from its neighbours.
    if rest.first().is_some_and(|line| line.trim().is_empty())
        && output.last().is_none_or(|line| line.trim().is_empty())
    {
        rest = &rest[1..];
    }
    output.extend(rest.iter().map(|line| line.to_string()));
    Ok(join_lines(&output))
}

/// Applies `edit` to the user's SSH config file and writes the result atomically, keeping a copy
/// of the previous contents next to it. A symlinked config is updated at its target.
pub fn update_config_file(
    ssh_dir: &Path,
    edit: impl FnOnce(&str) -> Result<String, EditError>,
) -> Result<(), EditError> {
    let config = ssh_dir.join("config");
    let target = if config.exists() {
        fs::canonicalize(&config)?
    } else {
        create_private_dir(ssh_dir)?;
        config
    };

    let original = match fs::read_to_string(&target) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let updated = edit(&original)?;

    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config")
        .to_string();
    if !original.is_empty() {
        write_private_file(
            &target.with_file_name(format!("{file_name}.warp-backup")),
            &original,
        )?;
    }
    let temp_path = target.with_file_name(format!(".{file_name}.warp-tmp"));
    write_private_file(&temp_path, &updated)?;
    if let Err(error) = fs::rename(&temp_path, &target) {
        let _ = fs::remove_file(&temp_path);
        return Err(error.into());
    }
    Ok(())
}

/// Private keys in `ssh_dir` (files with a matching `.pub`), as `~/.ssh/<name>` paths.
pub fn find_private_keys(ssh_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(ssh_dir) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_none_or(|ext| ext != "pub")
                && path.is_file()
                && PathBuf::from(format!("{}.pub", path.display())).is_file()
        })
        .filter_map(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| format!("~/.ssh/{name}"))
        })
        .collect();
    keys.sort();
    keys
}

#[cfg(unix)]
pub(super) fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if path.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

#[cfg(not(unix))]
pub(super) fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

/// OpenSSH rejects a config that other users can write to, so files are created owner-only.
#[cfg(unix)]
fn write_private_file(path: &Path, contents: &str) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

#[cfg(not(unix))]
fn write_private_file(path: &Path, contents: &str) -> io::Result<()> {
    fs::write(path, contents)
}

#[cfg(test)]
#[path = "config_edit_tests.rs"]
mod tests;
