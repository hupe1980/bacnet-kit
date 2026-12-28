#![cfg(feature = "cli")]
mod common;
use serde_json::Value as Json;
use std::{
    io::{BufRead, BufReader},
    net::UdpSocket,
    process::{Child, Command, Output, Stdio},
};

fn kit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bacnet-kit"))
        .args(args)
        .output()
        .unwrap()
}
fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

struct Simulator {
    child: Child,
    address: String,
}
impl Simulator {
    fn start(extra: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_bacnet-kit"))
            .args(["--json", "serve", "127.0.0.1:0"])
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Json = serde_json::from_str(&line).unwrap();
        let address = ready["address"].as_str().unwrap().to_owned();
        Self { child, address }
    }
    fn run(&self, command: &str, args: &[&str]) -> Output {
        kit(&[&[command, &self.address], args].concat())
    }
    /// Run with --json and parse every line.
    fn json(&self, command: &str, args: &[&str]) -> Vec<Json> {
        let output = self.run(command, &[args, &["--json"]].concat());
        text(&output.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}
impl Drop for Simulator {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_demo_needs_no_arguments() {
    let output = kit(&["demo"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let shown = text(&output.stdout);
    assert!(shown.contains("Supply temperature  21.5 degrees-celsius"));
    assert!(shown.contains("Temperature setpoint  23.5 degrees-celsius"));
}

#[test]
fn a_reading_shows_the_fault_next_to_the_value() {
    let sim = Simulator::start(&["--fault"]);
    let output = sim.run("read", &["ai:1"]);
    assert_eq!(
        text(&output.stdout),
        "analog-input:1  Supply temperature  21.5 degrees-celsius  [fault]\n"
    );
    let row = &sim.json("read", &["ai:1"])[0];
    assert_eq!(row["value"], 21.5);
    assert_eq!(row["units"], "degrees-celsius");
    assert_eq!(row["status"], serde_json::json!(["fault"]));
}

#[test]
fn one_refused_row_fails_the_command_and_keeps_the_others() {
    let sim = Simulator::start(&[]);
    let output = sim.run("read", &["ai:9", "ai:1/units", "bi:1"]);
    assert_eq!(output.status.code(), Some(3));
    let lines: Vec<_> = text(&output.stdout).lines().collect();
    assert_eq!(
        lines,
        [
            "analog-input:9  unknown-object (object error)",
            "analog-input:1/units  degrees-celsius",
            "binary-input:1  Filter alarm  inactive (Clean)",
        ]
    );
    let rows = sim.json("read", &["ai:9"]);
    assert_eq!(rows[0]["error"], "unknown-object (object error)");
}

#[test]
fn writes_report_slot_and_effective_value() {
    let sim = Simulator::start(&["--writable"]);
    let output = sim.run("write", &["av:1", "25"]);
    assert_eq!(output.status.code(), Some(2), "a priority is required");
    assert!(text(&output.stderr).contains("--priority"));
    assert!(
        sim.run("write", &["av:1", "25", "--priority", "8"])
            .status
            .success()
    );
    let row = &sim.json("write", &["av:1", "-3.5", "--priority", "10"])[0];
    assert_eq!(row["acknowledged"], true);
    assert_eq!(
        (&row["slot"], &row["effective"]),
        (&(-3.5).into(), &25.0.into())
    );
    let output = sim.run("write", &["av:1", "-3.5", "--priority", "10"]);
    assert_eq!(
        text(&output.stdout),
        "analog-value:1\nAcknowledged  yes\nPriority 10   -3.5\n\
         Effective     25  (another priority or the device decides)\n"
    );
    let row = &sim.json("write", &["av:1", "null", "--priority", "8"])[0];
    assert_eq!(
        (&row["slot"], &row["effective"]),
        (&Json::Null, &(-3.5).into())
    );
    let row = &sim.json("write", &["bo:1", "active", "--priority", "8"])[0];
    assert_eq!(row["effective"], 1);
    let output = sim.run("write", &["av:1", "warm", "--priority", "8"]);
    assert_eq!(output.status.code(), Some(2));
    let output = sim.run("write", &["av:1", "null"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_read_only_device_refuses_the_command() {
    let sim = Simulator::start(&[]);
    let output = sim.run("write", &["av:1", "25", "--priority", "8"]);
    assert_eq!(output.status.code(), Some(3));
    assert!(text(&output.stderr).contains("write-access-denied"));
}

#[test]
fn every_result_is_one_json_object_per_line() {
    let sim = Simulator::start(&[]);
    let rows = sim.json("inspect", &[]);
    assert_eq!(rows[0]["device"], 1234);
    assert_eq!(rows.len(), 8);
    let rows = sim.json("inspect", &["--values"]);
    assert_eq!(rows[2]["object"], "analog-input:1");
    assert_eq!(rows[2]["value"], 21.5);
    let rows = sim.json("discover", &["--wait", "0.3"]);
    assert_eq!(rows[0]["instance"], 1234);
    assert_eq!(rows[0]["target"], *sim.address);
    let rows = sim.json("watch", &["ai:1", "--seconds", "0.3"]);
    assert_eq!(rows[0]["event"], "read");
    let output = kit(&["demo", "--json"]);
    assert!(
        text(&output.stdout)
            .lines()
            .all(|l| serde_json::from_str::<Json>(l).is_ok())
    );
    let output = kit(&["mstp-frame", "55ff000102000040", "--json"]);
    let row: Json = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(row["frame"], "TOKEN");
}

#[test]
fn failures_have_distinct_statuses() {
    // Bound but silent.
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = silent.local_addr().unwrap().to_string();
    let quick = ["--timeout", "0.05"];
    let run = |args: &[&str]| kit(&[args, &quick].concat()).status.code();
    assert_eq!(run(&["read", &address, "ai:1"]), Some(4));
    assert_eq!(run(&["discover", &address, "--wait", "0.1"]), Some(4));
    // With a type and no priority, only the write itself goes unanswered.
    let write = [
        "write",
        &address,
        "ai:1/description",
        "x",
        "--type",
        "string",
    ];
    assert_eq!(run(&write), Some(5));
    assert_eq!(run(&["read", "nonsense", "ai:1"]), Some(2));
    assert_eq!(run(&["read", &address, "ai:1/nonsense"]), Some(2));
    assert_eq!(run(&["mstp-frame", "55ff"]), Some(1));
}

#[test]
fn an_existing_file_is_not_replaced() {
    let path = std::env::temp_dir().join(format!("bacnet-kit-{}", std::process::id()));
    std::fs::write(&path, "mine").unwrap();
    // The check comes before any request: nothing listens on port 9.
    let output = kit(&[
        "file",
        "127.0.0.1:9",
        "file:1",
        "-o",
        path.to_str().unwrap(),
    ]);
    let content = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("already exists"));
    assert_eq!(content, "mine");
}

#[test]
fn a_hostile_name_stays_on_its_line() {
    use bacnet_kit::{
        EngineeringUnits,
        device::{Device, Point, REPLY_CAPACITY},
    };
    let peer = common::peer(|datagram| {
        let name = "Zone\x1b[2J\nanalog-input:2  Fake";
        let mut points = [Point::analog_input(1, name, 1.0, EngineeringUnits::PERCENT)];
        let mut device = Device::new(common::info(), &mut points).unwrap();
        let mut out = [0; REPLY_CAPACITY];
        let from = "127.0.0.1:1".parse().unwrap();
        let reply = device.respond(datagram, from, &mut out).unwrap();
        reply.map(|r| out[..r.len].to_vec()).into_iter().collect()
    });
    let address = peer.address.to_string();
    for options in [&[][..], &["--json"]] {
        let output = kit(&[&["read", &address, "ai:1"], options].concat());
        let shown = text(&output.stdout).strip_suffix('\n').unwrap();
        assert!(!shown.contains(char::is_control), "{shown:?}");
    }
}
