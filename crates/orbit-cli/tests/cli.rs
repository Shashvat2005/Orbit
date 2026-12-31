#![cfg(unix)]
use serde_json::Value;
use std::{path::Path, process::Command};

fn run(home: &Path, args: &[&str], code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_orbit"))
        .env("HOME", home)
        .arg("--json")
        .args(args)
        .output()
        .expect("run orbit");
    assert_eq!(
        out.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = if code == 0 {
        &out.stdout
    } else {
        assert!(out.stdout.is_empty());
        &out.stderr
    };
    serde_json::from_slice(bytes).expect("JSON response")
}

#[test]
fn separate_processes_share_only_their_catalog() {
    let tmp = tempfile::tempdir().expect("isolated home");
    let home = tmp.path();
    assert_eq!(
        run(home, &["browse", "--limit", "bad"], 2)["error"]["code"],
        "usage"
    );
    let device = run(home, &["doctor"], 0);
    assert!(home.join(".orbit-dev/catalog.sqlite3").exists());
    assert_eq!(
        run(home, &["device", "info"], 0)["device_id"],
        device["device_id"]
    );
    let volume = run(home, &["sandbox", "register", "first", "--sample"], 0);
    let id = volume["id"].as_str().expect("volume id");
    assert_eq!(run(home, &["volumes", "inspect", id], 0), volume);
    let share = run(home, &["shares", "add", id], 0);
    assert_eq!(share["access"], "read_only");
    let sid = share["id"].as_str().expect("share id");
    assert_eq!(run(home, &["shares", "list"], 0)[0], share);
    assert_eq!(
        run(home, &["browse", sid], 0)["entries"][0]["name"],
        "hello.txt"
    );
    assert_eq!(run(home, &["stat", sid, "hello.txt"], 0)["bytes"], 14);
    assert_eq!(
        run(home, &["browse", sid, "../"], 2)["error"]["code"],
        "invalid_path"
    );
    assert_eq!(run(home, &["status"], 0)["shares"], 1);
    run(home, &["shares", "revoke", sid], 0);
    assert_eq!(run(home, &["browse", sid], 4)["error"]["code"], "denied");
    run(home, &["sandbox", "unregister", id], 0);
    assert_eq!(run(home, &["status"], 0)["volumes"], 0);
}

#[cfg(target_os = "macos")]
#[test]
fn snapshots_do_not_auto_register() {
    let tmp = tempfile::tempdir().expect("isolated home");
    let listing = run(tmp.path(), &["volumes", "list"], 0);
    assert!(
        listing["mounts"]
            .as_array()
            .expect("mounts")
            .iter()
            .any(|v| v["mount_path"] == "/")
    );
    assert_eq!(listing["registered"], serde_json::json!([]));
    assert_eq!(
        std::fs::read_dir(tmp.path().join(".orbit-dev/slots"))
            .expect("slots")
            .count(),
        0
    );
}

#[test]
fn copy_requires_explicit_write_access_and_never_overwrites() {
    let tmp = tempfile::tempdir().expect("isolated home");
    let home = tmp.path();
    let volume = run(home, &["sandbox", "register", "stage", "--sample"], 0);
    let id = volume["id"].as_str().expect("volume id");
    let share = run(home, &["shares", "add", id, "--write"], 0);
    let sid = share["id"].as_str().expect("share id");
    let args = ["copy", sid, "hello.txt", sid, "verified.txt"];
    let receipt = run(home, &args, 0);
    assert_eq!(receipt["bytes"], 14);
    assert_eq!(receipt["blake3"].as_str().expect("digest").len(), 64);
    assert_eq!(run(home, &args, 5)["error"]["code"], "conflict");
    assert_eq!(run(home, &["stat", sid, "hello.txt"], 0)["bytes"], 14);
    assert_eq!(run(home, &["stat", sid, "verified.txt"], 0)["bytes"], 14);
}
