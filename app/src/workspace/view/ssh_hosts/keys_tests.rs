use std::fs;
use std::path::Path;

use super::*;

#[test]
fn resolves_identity_paths_against_home() {
    let ssh_dir = Path::new("/home/me/.ssh");
    assert_eq!(
        resolve_identity_path("~/.ssh/id_ed25519", ssh_dir),
        Path::new("/home/me/.ssh/id_ed25519")
    );
    assert_eq!(
        resolve_identity_path("/keys/work", ssh_dir),
        Path::new("/keys/work")
    );
    assert_eq!(
        resolve_identity_path(".ssh/work", ssh_dir),
        Path::new("/home/me/.ssh/work")
    );
}

#[test]
fn key_names_avoid_existing_files_and_unsafe_characters() {
    let ssh_dir = tempfile::tempdir().unwrap();
    assert_eq!(unused_key_name(ssh_dir.path(), "web-1"), "web-1_ed25519");
    assert_eq!(unused_key_name(ssh_dir.path(), "a b/c"), "a_b_c_ed25519");
    assert_eq!(unused_key_name(ssh_dir.path(), ""), "warp_ed25519");

    fs::write(ssh_dir.path().join("web_ed25519"), "").unwrap();
    fs::write(ssh_dir.path().join("web_ed25519_2.pub"), "").unwrap();
    assert_eq!(unused_key_name(ssh_dir.path(), "web"), "web_ed25519_3");
}

#[test]
fn reads_trimmed_public_key() {
    let home = tempfile::tempdir().unwrap();
    let ssh_dir = home.path().join(".ssh");
    fs::create_dir(&ssh_dir).unwrap();
    fs::write(ssh_dir.join("work.pub"), "ssh-ed25519 AAAA me@host\n").unwrap();
    assert_eq!(
        read_public_key("~/.ssh/work", &ssh_dir),
        Ok("ssh-ed25519 AAAA me@host".to_string())
    );
    assert!(matches!(
        read_public_key("~/.ssh/missing", &ssh_dir),
        Err(EditError::Key(_))
    ));
    fs::write(ssh_dir.join("empty.pub"), "\n").unwrap();
    assert!(matches!(
        read_public_key("~/.ssh/empty", &ssh_dir),
        Err(EditError::Key(_))
    ));
}

#[cfg(unix)]
#[test]
fn generates_an_ed25519_key_pair() {
    if Command::new("ssh-keygen").arg("-?").output().is_err() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let ssh_dir = home.path().join(".ssh");

    let identity = generate_key(&ssh_dir, "web", "me@web").unwrap();
    assert_eq!(identity, "~/.ssh/web_ed25519");
    assert!(ssh_dir.join("web_ed25519").is_file());
    let public = read_public_key(&identity, &ssh_dir).unwrap();
    assert!(public.starts_with("ssh-ed25519 "));
    assert!(public.ends_with(" me@web"));

    assert_eq!(
        generate_key(&ssh_dir, "web", "me@web").unwrap(),
        "~/.ssh/web_ed25519_2"
    );
}
