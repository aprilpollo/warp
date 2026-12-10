use std::fs;

use super::*;
use crate::workspace::view::ssh_hosts::config::{load_hosts, parse_config};

fn host(alias: &str, hostname: &str) -> SshHost {
    SshHost {
        alias: alias.to_string(),
        hostname: Some(hostname.to_string()),
        ..Default::default()
    }
}

fn full_host() -> SshHost {
    SshHost {
        alias: "web".to_string(),
        hostname: Some("10.0.0.5".to_string()),
        user: Some("ubuntu".to_string()),
        port: Some(2222),
        identity_file: Some("~/.ssh/my key".to_string()),
        group: Some("Production".to_string()),
    }
}

#[test]
fn appends_to_empty_config() {
    let updated = upsert_host("", None, &full_host()).unwrap();
    assert_eq!(
        updated,
        "Host web\n  # Group: Production\n  HostName 10.0.0.5\n  User ubuntu\n  Port 2222\n  IdentityFile \"~/.ssh/my key\"\n"
    );
    assert_eq!(
        parse_config(&updated, &mut |_| Vec::new()),
        vec![full_host()]
    );
}

#[test]
fn appends_after_existing_hosts_with_a_blank_line() {
    let updated = upsert_host(
        "Host a\n  HostName a.example.com",
        None,
        &host("b", "b.example.com"),
    )
    .unwrap();
    assert_eq!(
        updated,
        "Host a\n  HostName a.example.com\n\nHost b\n  HostName b.example.com\n"
    );
}

#[test]
fn inserts_new_hosts_before_catch_all_block() {
    let updated = upsert_host(
        "Include conf.d/*\n\nHost *\n  User everyone\n",
        None,
        &host("web", "10.0.0.5"),
    )
    .unwrap();
    assert_eq!(
        updated,
        "Include conf.d/*\n\nHost web\n  HostName 10.0.0.5\n\nHost *\n  User everyone\n"
    );
}

#[test]
fn rejects_duplicate_aliases() {
    assert_eq!(
        upsert_host("Host web other\n", None, &host("web", "x")),
        Err(EditError::DuplicateAlias("web".to_string()))
    );
    assert_eq!(
        upsert_host("Host web\nHost db\n", Some("db"), &host("web", "x")),
        Err(EditError::DuplicateAlias("web".to_string()))
    );
}

#[test]
fn edit_replaces_managed_options_and_keeps_others() {
    let contents = "# servers\nHost web\n  HostName old.example.com\n  User old\n  ProxyJump bastion\n  # Group: Old\n  ForwardAgent yes\n\n# database\nHost db\n  HostName db\n";
    let mut edited = host("web-1", "new.example.com");
    edited.group = Some("New".to_string());
    let updated = upsert_host(contents, Some("web"), &edited).unwrap();
    assert_eq!(
        updated,
        "# servers\nHost web-1\n  # Group: New\n  HostName new.example.com\n  ProxyJump bastion\n  ForwardAgent yes\n\n# database\nHost db\n  HostName db\n"
    );
}

#[test]
fn edit_refuses_hosts_it_cannot_isolate() {
    assert_eq!(
        upsert_host("Host web db\n", Some("web"), &host("web", "x")),
        Err(EditError::NotEditable("web".to_string()))
    );
    assert_eq!(
        upsert_host("Host db\n", Some("web"), &host("web", "x")),
        Err(EditError::NotEditable("web".to_string()))
    );
}

#[test]
fn removes_block_and_surrounding_blank_line() {
    let contents = "Host a\n  HostName a\n\nHost b\n  HostName b\n\nHost c\n  HostName c\n";
    assert_eq!(
        remove_host(contents, "b").unwrap(),
        "Host a\n  HostName a\n\nHost c\n  HostName c\n"
    );
    assert_eq!(
        remove_host(contents, "a").unwrap(),
        "Host b\n  HostName b\n\nHost c\n  HostName c\n"
    );
    assert_eq!(
        remove_host("Host only\n  HostName x\n", "only").unwrap(),
        ""
    );
}

#[test]
fn validates_fields() {
    let mut invalid = host("my server", "x");
    assert!(matches!(validate(&invalid), Err(EditError::Invalid(_))));
    invalid = host("web*", "x");
    assert!(matches!(validate(&invalid), Err(EditError::Invalid(_))));
    invalid = host("web", "");
    assert_eq!(
        validate(&invalid),
        Err(EditError::Invalid("Host is required"))
    );
    invalid = host("web", "x");
    invalid.user = Some("a b".to_string());
    assert!(matches!(validate(&invalid), Err(EditError::Invalid(_))));
    invalid = host("web", "x");
    invalid.group = Some("line\nbreak".to_string());
    assert!(matches!(validate(&invalid), Err(EditError::Invalid(_))));
    invalid = host("web", "x");
    invalid.port = Some(0);
    assert!(matches!(validate(&invalid), Err(EditError::Invalid(_))));
    assert_eq!(validate(&full_host()), Ok(()));
}

#[cfg(unix)]
#[test]
fn update_config_file_creates_private_config_and_backup() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let ssh_dir = home.path().join(".ssh");

    update_config_file(&ssh_dir, |contents| {
        upsert_host(contents, None, &host("a", "a"))
    })
    .unwrap();
    let config = ssh_dir.join("config");
    assert_eq!(
        fs::metadata(&ssh_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!ssh_dir.join("config.warp-backup").exists());

    update_config_file(&ssh_dir, |contents| {
        upsert_host(contents, None, &host("b", "b"))
    })
    .unwrap();
    assert_eq!(
        fs::read_to_string(ssh_dir.join("config.warp-backup")).unwrap(),
        "Host a\n  HostName a\n"
    );
    let aliases: Vec<String> = load_hosts(&ssh_dir).into_iter().map(|h| h.alias).collect();
    assert_eq!(aliases, vec!["a", "b"]);
}

#[cfg(unix)]
#[test]
fn update_config_file_writes_through_symlinks_and_keeps_file_on_error() {
    let home = tempfile::tempdir().unwrap();
    let ssh_dir = home.path().join(".ssh");
    fs::create_dir(&ssh_dir).unwrap();
    let dotfile = home.path().join("dotfiles_ssh_config");
    fs::write(&dotfile, "Host a\n").unwrap();
    std::os::unix::fs::symlink(&dotfile, ssh_dir.join("config")).unwrap();

    update_config_file(&ssh_dir, |contents| remove_host(contents, "a")).unwrap();
    assert!(ssh_dir.join("config").is_symlink());
    assert_eq!(fs::read_to_string(&dotfile).unwrap(), "");

    let result = update_config_file(&ssh_dir, |contents| remove_host(contents, "missing"));
    assert_eq!(result, Err(EditError::NotEditable("missing".to_string())));
    assert!(ssh_dir.join("config").is_symlink());
}

#[test]
fn finds_private_keys_with_public_halves() {
    let ssh_dir = tempfile::tempdir().unwrap();
    for name in [
        "id_ed25519",
        "id_ed25519.pub",
        "work",
        "work.pub",
        "known_hosts",
        "config",
    ] {
        fs::write(ssh_dir.path().join(name), "").unwrap();
    }
    assert_eq!(
        find_private_keys(ssh_dir.path()),
        vec!["~/.ssh/id_ed25519", "~/.ssh/work"]
    );
}
