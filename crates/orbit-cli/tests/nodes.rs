//! Opt-in, loopback-only coverage for the public multi-process CLI.
//!
//! Each lab owns one temporary HOME and gives each process a separate profile.
//! No host mounts or user credentials are consulted.

#![cfg(unix)]

use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_orbit");
const READY_TIMEOUT: Duration = Duration::from_secs(10);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

struct Lab {
    _home: TempDir,
    home: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("temporary HOME");
        Self {
            home: home.path().to_owned(),
            _home: home,
        }
    }

    fn run(&self, profile: &str, args: &[&str]) -> Value {
        self.invoke(profile, args, None, true).1
    }

    fn run_input(&self, profile: &str, args: &[&str], input: &Value) -> Value {
        self.invoke(profile, args, Some(input.to_string().as_bytes()), true)
            .1
    }

    fn invoke(
        &self,
        profile: &str,
        args: &[&str],
        input: Option<&[u8]>,
        success: bool,
    ) -> (i32, Value) {
        let mut command = Command::new(BIN);
        command
            .env("HOME", &self.home)
            .args(["--json", "--test-store", "--profile", profile])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().expect("run orbit CLI");
        if let Some(input) = input {
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(input)
                .expect("write JSON input");
        }
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        loop {
            if child.try_wait().expect("poll orbit command").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("orbit {:?} exceeded {COMMAND_TIMEOUT:?}", args);
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().expect("wait for orbit CLI");
        let code = output.status.code().expect("CLI was not signalled");
        assert_eq!(
            code == 0,
            success,
            "orbit {:?} exited {code}; stdout={} stderr={}",
            args,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = if success {
            &output.stdout
        } else {
            &output.stderr
        };
        let value = serde_json::from_slice(bytes).unwrap_or_else(|err| {
            panic!(
                "orbit {:?} did not return JSON ({err}); stdout={} stderr={}",
                args,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (code, value)
    }

    fn fail(&self, profile: &str, args: &[&str]) -> Value {
        self.invoke(profile, args, None, false).1
    }

    fn start(&self, profile: &str) -> Node {
        let child = Command::new(BIN)
            .env("HOME", &self.home)
            .args([
                "--json",
                "--test-store",
                "--profile",
                profile,
                "node",
                "start",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start orbit node");
        let mut node = Node {
            child,
            home: self.home.clone(),
            profile: profile.to_owned(),
        };
        node.address();
        node
    }
}

struct Node {
    child: Child,
    home: PathBuf,
    profile: String,
}

impl Node {
    fn status(&mut self) -> Value {
        let output = Command::new(BIN)
            .env("HOME", &self.home)
            .args([
                "--json",
                "--test-store",
                "--profile",
                &self.profile,
                "node",
                "status",
            ])
            .output()
            .expect("query node status");
        assert!(
            output.status.success(),
            "node status failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).expect("node status JSON")
    }

    fn address(&mut self) -> String {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            if let Some(code) = self.child.try_wait().expect("poll node process") {
                panic!("node {} exited during startup: {code}", self.profile);
            }
            let status = self.status();
            if status["running"] == true {
                let address = status["address"].as_str().expect("node address").to_owned();
                assert!(
                    address.starts_with("127.0.0.1:"),
                    "node must bind loopback: {address}"
                );
                return address;
            }
            assert!(
                Instant::now() < deadline,
                "node {} did not become ready",
                self.profile
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(&mut self) {
        if self.child.try_wait().expect("poll node").is_none() {
            let output = Command::new(BIN)
                .env("HOME", &self.home)
                .args([
                    "--json",
                    "--test-store",
                    "--profile",
                    &self.profile,
                    "node",
                    "stop",
                ])
                .output()
                .expect("stop orbit node");
            assert!(
                output.status.success(),
                "node stop failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let deadline = Instant::now() + READY_TIMEOUT;
            loop {
                if self.child.try_wait().expect("poll stopped node").is_some() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "node {} did not stop",
                    self.profile
                );
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn pair(lab: &Lab, a: &str, b: &str, a_addr: &str) -> (String, String) {
    let a_fp = lab.run(a, &["device", "init"])["fingerprint"]
        .as_str()
        .expect("A fingerprint")
        .to_owned();
    let b_fp = lab.run(b, &["device", "init"])["fingerprint"]
        .as_str()
        .expect("B fingerprint")
        .to_owned();
    let invitation = lab.run(a, &["pair", "invite"]);
    let id = invitation["id"].as_str().expect("invitation id").to_owned();
    let response = lab.run_input(b, &["pair", "accept"], &invitation);
    lab.run_input(a, &["pair", "approve", &id, &b_fp], &response);
    lab.run(b, &["pair", "approve", &id, &a_fp, "--connect", a_addr]);
    (a_fp, b_fp)
}

fn remote(lab: &Lab, profile: &str, fp: &str, address: &str, args: &[&str]) -> Value {
    let mut command = vec!["remote", fp, address];
    command.extend_from_slice(args);
    lab.run(profile, &command)
}

fn remote_fail(lab: &Lab, profile: &str, fp: &str, address: &str, args: &[&str]) -> Value {
    let mut command = vec!["remote", fp, address];
    command.extend_from_slice(args);
    lab.fail(profile, &command)
}

fn wait_line(rx: &mpsc::Receiver<String>) -> String {
    rx.recv_timeout(READY_TIMEOUT)
        .expect("remote watch response before timeout")
}

struct Watch {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    errors: mpsc::Receiver<String>,
}

impl Watch {
    fn start(lab: &Lab, profile: &str, fp: &str, address: &str) -> Self {
        let mut child = Command::new(BIN)
            .env("HOME", &lab.home)
            .args([
                "--json",
                "--test-store",
                "--profile",
                profile,
                "remote",
                fp,
                address,
                "ping",
                "--watch",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start remote watch");
        let stdin = child.stdin.take().expect("watch stdin");
        let stdout = child.stdout.take().expect("watch stdout");
        let stderr = child.stderr.take().expect("watch stderr");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        });
        let (error_tx, errors) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                match line {
                    Ok(line) => {
                        if error_tx.send(line).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            errors,
        }
    }

    fn ping(&self) -> Value {
        serde_json::from_str(&wait_line(&self.lines)).expect("watch JSON line")
    }

    fn again(&mut self) {
        self.stdin.write_all(b"\n").expect("request next ping");
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn slot(home: &Path, profile: &str) -> PathBuf {
    home.join(".orbit-dev/profiles")
        .join(profile)
        .join("slots/alpha/files")
}

#[test]
#[ignore = "loopback"]
fn paired_nodes_authorize_stream_revoke_restart_and_isolate_peers() {
    let lab = Lab::new();
    lab.run("a", &["device", "init"]);
    lab.run("b", &["device", "init"]);
    let mut a = lab.start("a");
    let mut b = lab.start("b");
    let a_addr = a.address();
    let (a_fp, b_fp) = pair(&lab, "a", "b", &a_addr);
    assert_eq!(lab.run("a", &["device", "info"])["fingerprint"], a_fp);
    assert_eq!(lab.run("b", &["device", "info"])["fingerprint"], b_fp);
    assert_eq!(lab.run("a", &["peers", "list"])[0]["state"], "trusted");

    a.stop();
    b.stop();
    drop(a);
    drop(b);
    let mut a = lab.start("a");
    let mut b = lab.start("b");
    let a_addr = a.address();
    assert!(
        remote(&lab, "b", &a_fp, &a_addr, &["ping"])
            .get("error")
            .is_none()
    );
    assert!(
        remote(&lab, "b", &a_fp, &a_addr, &["shares"])
            .as_array()
            .expect("shares array")
            .is_empty()
    );

    let volume_a = lab.run("a", &["sandbox", "register", "alpha", "--sample"]);
    let share_a = lab.run(
        "a",
        &[
            "shares",
            "add",
            volume_a["id"].as_str().expect("volume id"),
            "--write",
        ],
    );
    let share = share_a["id"].as_str().expect("share id");
    let volume_b = lab.run("b", &["sandbox", "register", "alpha", "--sample"]);
    let share_b = lab.run(
        "b",
        &[
            "shares",
            "add",
            volume_b["id"].as_str().expect("volume id"),
            "--write",
        ],
    );
    let destination = share_b["id"].as_str().expect("destination share id");
    assert_eq!(
        remote_fail(&lab, "b", &a_fp, &a_addr, &["browse", share])["error"]["code"],
        "denied"
    );

    lab.run("a", &["shares", "grant", share, &b_fp]);
    assert_eq!(
        remote(&lab, "b", &a_fp, &a_addr, &["browse", share])["entries"][0]["name"],
        "hello.txt"
    );
    let unicode = slot(&lab.home, "a").join("雪.txt");
    std::fs::write(&unicode, b"unicode fixture").expect("write Unicode fixture");
    assert_eq!(
        remote(&lab, "b", &a_fp, &a_addr, &["stat", share, "雪.txt"])["bytes"],
        15
    );
    let data: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    let source = slot(&lab.home, "a").join("generated-1m.bin");
    std::fs::write(&source, &data).expect("write bounded generated fixture");
    let receipt = remote(
        &lab,
        "b",
        &a_fp,
        &a_addr,
        &[
            "download",
            share,
            "generated-1m.bin",
            destination,
            "copy.bin",
        ],
    );
    assert_eq!(receipt["bytes"], data.len());
    assert_eq!(
        std::fs::read(slot(&lab.home, "b").join("copy.bin")).expect("read copied file"),
        data
    );
    assert_eq!(
        remote_fail(&lab, "b", &a_fp, &a_addr, &["stat", share, "../escape"])["error"]["code"],
        "invalid_path"
    );
    assert_eq!(
        remote_fail(
            &lab,
            "b",
            &a_fp,
            &a_addr,
            &["download", share, "hello.txt", destination, "copy.bin"]
        )["error"]["code"],
        "conflict"
    );
    assert_eq!(
        std::fs::read(slot(&lab.home, "b").join("copy.bin")).expect("untouched"),
        data
    );
    let page = remote(
        &lab,
        "b",
        &a_fp,
        &a_addr,
        &["browse", share, "--limit", "1"],
    );
    assert_eq!(page["next_offset"], 1);
    let second = remote(
        &lab,
        "b",
        &a_fp,
        &a_addr,
        &["browse", share, "--limit", "1", "--offset", "1"],
    );
    assert_ne!(page["entries"][0]["name"], second["entries"][0]["name"]);
    let files = slot(&lab.home, "a");
    let detached = files.with_file_name("files-detached");
    std::fs::rename(&files, &detached).expect("simulate unavailable sandbox backing directory");
    assert!(
        remote_fail(&lab, "b", &a_fp, &a_addr, &["stat", share, "hello.txt"])["error"].is_object()
    );
    std::fs::rename(&detached, &files).expect("restore sandbox backing directory");
    assert_eq!(
        remote(&lab, "b", &a_fp, &a_addr, &["stat", share, "hello.txt"])["bytes"],
        14
    );

    // An independently authenticated client cancels after the first bounded frame.
    let consumer = orbit_core::Engine::open_profile(&lab.home, Some("b"), true).expect("client");
    let mut session = consumer
        .remote(&a_fp, a_addr.parse().expect("loopback"), false)
        .expect("session");
    let count = std::cell::Cell::new(0);
    let cancelled = session.download(
        share.parse().expect("share"),
        "generated-1m.bin".into(),
        destination.parse().expect("dest"),
        Path::new("cancelled.bin"),
        || {
            count.set(count.get() + 1);
            count.get() == 2
        },
    );
    assert!(matches!(cancelled, Err(orbit_core::Error::Cancelled)));
    drop(session);
    assert!(!slot(&lab.home, "b").join("cancelled.bin").exists());
    assert_eq!(
        std::fs::read_dir(lab.home.join(".orbit-dev/profiles/b/staging"))
            .expect("staging")
            .count(),
        0
    );
    let mut watch = Watch::start(&lab, "b", &a_fp, &a_addr);
    let _ = watch.ping();
    lab.run("a", &["peers", "revoke", &b_fp]);
    watch.again();
    let revoke_error: Value =
        serde_json::from_str(&wait_line(&watch.errors)).expect("revoked ping error JSON");
    assert!(
        revoke_error.get("error").is_some(),
        "revoked session error: {revoke_error}"
    );
    assert!(remote_fail(&lab, "b", &a_fp, &a_addr, &["shares"])["error"].is_object());
    assert_eq!(lab.run("a", &["peers", "list"])[0]["state"], "revoked");

    a.stop();
    b.stop();
    drop(a);
    drop(b);
    let mut a = lab.start("a");
    let mut b = lab.start("b");
    let restarted_addr = a.address();
    assert_eq!(lab.run("a", &["device", "info"])["fingerprint"], a_fp);
    assert_eq!(lab.run("b", &["device", "info"])["fingerprint"], b_fp);
    assert!(
        remote_fail(&lab, "b", &a_fp, &restarted_addr, &["shares"])
            .get("error")
            .is_some()
    );
    assert_eq!(lab.run("a", &["peers", "list"])[0]["state"], "revoked");
    pair(&lab, "a", "b", &restarted_addr);
    assert_eq!(
        remote(&lab, "b", &a_fp, &restarted_addr, &["shares"]),
        serde_json::json!([])
    );
    lab.run("a", &["peers", "remove", &b_fp]);
    assert_eq!(lab.run("a", &["peers", "list"]), serde_json::json!([]));
    a.stop();
    b.stop();
}

#[test]
#[ignore = "loopback"]
fn three_nodes_keep_grants_and_trust_independent_and_recover_after_disconnect() {
    let lab = Lab::new();
    lab.run("a", &["device", "init"]);
    lab.run("b", &["device", "init"]);
    lab.run("c", &["device", "init"]);
    let mut a = lab.start("a");
    let mut b = lab.start("b");
    let mut c = lab.start("c");
    let addr = a.address();
    let (a_fp, b_fp) = pair(&lab, "a", "b", &addr);
    let (_, c_fp) = pair(&lab, "a", "c", &addr);
    // A valid fingerprint at the wrong endpoint must fail TLS without dispatch.
    assert!(remote_fail(&lab, "b", &a_fp, &c.address(), &["ping"])["error"].is_object());
    let b_peers = lab.run("b", &["peers", "list"]);
    assert!(
        !b_peers
            .as_array()
            .expect("B peer list")
            .iter()
            .any(|p| p["fingerprint"] == c_fp)
    );
    let volume = lab.run("a", &["sandbox", "register", "alpha", "--sample"]);
    let share = lab.run(
        "a",
        &[
            "shares",
            "add",
            volume["id"].as_str().expect("volume id"),
            "--write",
        ],
    );
    let sid = share["id"].as_str().expect("share id");
    lab.run("a", &["shares", "grant", sid, &b_fp]);
    lab.run("a", &["shares", "grant", sid, &c_fp, "--write"]);
    let permissions = lab.run("a", &["shares", "permissions", sid]);
    assert!(
        permissions
            .as_array()
            .expect("permissions array")
            .iter()
            .any(|p| p["fingerprint"] == b_fp && p["access"] == "read_only")
    );
    assert!(
        permissions
            .as_array()
            .expect("permissions array")
            .iter()
            .any(|p| p["fingerprint"] == c_fp && p["access"] == "read_write")
    );
    assert_eq!(
        remote(&lab, "b", &a_fp, &addr, &["browse", sid])["entries"][0]["name"],
        "hello.txt"
    );

    assert_eq!(
        remote(&lab, "b", &a_fp, &addr, &["shares"])[0]["access"],
        "read_only"
    );
    assert_eq!(
        remote(&lab, "c", &a_fp, &addr, &["shares"])[0]["access"],
        "read_write"
    );
    assert_eq!(
        remote_fail(&lab, "b", &c_fp, &c.address(), &["shares"])["error"]["code"],
        "denied"
    );
    lab.run("a", &["shares", "ungrant", sid, &b_fp]);
    assert_eq!(
        remote(&lab, "b", &a_fp, &addr, &["shares"]),
        serde_json::json!([])
    );
    assert_eq!(remote(&lab, "c", &a_fp, &addr, &["shares"])[0]["id"], sid);
    lab.run("a", &["shares", "grant", sid, &b_fp]);
    a.child.kill().expect("interrupt provider");
    a.child.wait().expect("reap interrupted provider");
    assert_eq!(a.status()["running"], false);
    assert_eq!(
        remote_fail(&lab, "b", &a_fp, &addr, &["shares"])["error"]["code"],
        "network"
    );
    b.stop();
    drop(b);
    let mut a = lab.start("a");
    let mut b = lab.start("b");
    let addr = a.address();
    assert_eq!(remote(&lab, "b", &a_fp, &addr, &["shares"])[0]["id"], sid);
    assert_eq!(remote(&lab, "c", &a_fp, &addr, &["shares"])[0]["id"], sid);
    a.stop();
    b.stop();
    c.stop();
}

#[test]
#[ignore = "loopback"]
fn pending_exchange_rejects_or_retries_without_implicit_trust() {
    let lab = Lab::new();
    let a = lab.run("a", &["device", "init"]);
    let b = lab.run("b", &["device", "init"]);
    let afp = a["fingerprint"].as_str().expect("a fingerprint");
    let bfp = b["fingerprint"].as_str().expect("b fingerprint");
    let mut node = lab.start("a");
    let endpoint = node.address();
    for reject in [true, false] {
        let card = lab.run("a", &["pair", "invite"]);
        let id = card["id"].as_str().expect("id");
        let reply = lab.run_input("b", &["pair", "accept"], &card);
        let encoded = card.to_string();
        lab.invoke("b", &["pair", "accept"], Some(encoded.as_bytes()), false);
        lab.run_input("a", &["pair", "approve", id, bfp], &reply);
        assert_eq!(lab.run("a", &["peers", "list"]), serde_json::json!([]));
        if reject {
            lab.run("a", &["pair", "reject", id]);
            lab.fail("b", &["pair", "approve", id, afp, "--connect", &endpoint]);
            lab.run("b", &["pair", "cancel", id]);
        } else {
            node.stop();
            lab.fail("b", &["pair", "approve", id, afp, "--connect", &endpoint]);
            assert_eq!(lab.run("b", &["peers", "list"]), serde_json::json!([]));
            node = lab.start("a");
            lab.run(
                "b",
                &["pair", "approve", id, afp, "--connect", &node.address()],
            );
            lab.fail(
                "b",
                &["pair", "approve", id, afp, "--connect", &node.address()],
            );
            assert_eq!(lab.run("a", &["peers", "list"])[0]["fingerprint"], bfp);
        }
    }
    node.stop();
}
