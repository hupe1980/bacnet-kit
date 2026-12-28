#!/usr/bin/env python3
"""Run bacnet-kit against independent BACnet implementations in containers.

Needs Docker and nothing else. Every image is pinned by digest in peers.json.
Each job gets its own network without address translation, so broadcasts are
real and nothing answers from outside. The kit is built inside a container too, which makes the result
the same on macOS and Linux.

    run.py                      run everything
    run.py bacnet4j             only this peer
    run.py --page FILE          also write the results into a documentation page
    run.py --check-page FILE    also fail if that page shows other results
"""

import argparse
import json
import os
import re
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
CONFIG = json.loads((HERE / "peers.json").read_text())
PREFIX = f"bacnet-kit-{os.getpid()}"
FIXTURE = "/fixtures/device/device-baseline-v{}.json"
STREAM = b"hello-world-stream-file-data"
RECORDS = [b"record-0001", b"record-0002", b"record-0003"]

# Failures that are the peer's: (peer, suite, check) -> reason with its clause.
KNOWN = {
    ("bacnet-stack", "Commands", "priority slot"): (
        "its Analog Value has no Priority_Array, so the slot cannot be read. "
        "The kit then reports the slot as unknown (clause 12.4)"
    ),
    ("sysiobacnet", "Commands", "priority slot"): (
        "its Priority_Array holds text; clause 21 requires BACnetPriorityValue, here a Real"
    ),
    ("bacnet4j", "Behind a router", "discovery across networks"): (
        "the packaged device listens only to 255.255.255.255, while the router "
        "sends to the broadcast address of the subnet, as Annex J defines it"
    ),
}


def docker(*args, check=True, timeout=60):
    done = subprocess.run(
        ["docker", *args], capture_output=True, text=True, timeout=timeout, check=False
    )
    if check and done.returncode:
        raise RuntimeError(f"docker {args[0]}: {done.stderr.strip()[-600:]}")
    return done


class Lab:
    """One isolated network with a kit container and any number of peers."""

    def __init__(self, name):
        self.name = f"{PREFIX}-{name}"
        self.containers, self.networks = [], []

    def __enter__(self):
        self.network()
        self.run("kit", CONFIG["builder"], "sleep", "infinity", mounts=KIT_MOUNTS)
        return self

    def __exit__(self, *_):
        if self.containers:
            docker("rm", "-f", "-v", *self.containers, check=False)
        for network in self.networks:
            docker("network", "rm", network, check=False)

    def network(self):
        name = f"{self.name}-{len(self.networks)}"
        # Not --internal: Docker then drops frames to 255.255.255.255.
        quiet = "com.docker.network.bridge.enable_ip_masquerade=false"
        docker("network", "create", "-o", quiet, name)
        self.networks.append(name)
        return name

    def run(self, role, image, *command, env=(), mounts=(), network=None, start=True):
        name = f"{self.name}-{role}"
        options = [x for e in env for x in ("-e", e)]
        options += [x for m in mounts for x in ("-v", m)]
        self.containers.append(name)
        docker(
            *("run", "-d") if start else ("create",),
            *("--name", name, "--network", network or self.networks[0]),
            *options,
            image,
            *command,
        )
        return name

    def address(self, role, network=0):
        shown = docker(
            "inspect",
            "-f",
            "{{json .NetworkSettings.Networks}}",
            f"{self.name}-{role}",
        )
        return json.loads(shown.stdout)[self.networks[network]]["IPAddress"]

    def ready(self, role):
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            logs = docker("logs", f"{self.name}-{role}", check=False).stdout
            if '"ready"' in logs:
                return
            state = docker("inspect", "-f", "{{.State.Running}}", f"{self.name}-{role}")
            if state.stdout.strip() == "false":
                break
            time.sleep(0.2)
        logs = docker("logs", f"{self.name}-{role}", check=False)
        raise RuntimeError(
            f"{role} did not start: {(logs.stdout + logs.stderr)[-600:]}"
        )

    def device(self, peer, fixture, env=(), network=None):
        """Start the peer with one of its own fixtures, or with a local file."""
        mounts = ()
        name, path = f"device-baseline-v{fixture}", FIXTURE.format(fixture)
        if isinstance(fixture, Path):
            name, path = "device-baseline-v2", "/large.json"
            mounts = (f"{fixture}:{path}:ro",)
        self.run(
            "peer",
            CONFIG["peers"][peer]["image"],
            env=[f"FIXTURE={name}", f"DEVICE_FIXTURE_FILE={path}", *env],
            mounts=mounts,
            network=network,
        )
        self.ready("peer")

    def kit(self, *args, code=0):
        """Run the CLI, expect this exit status, and return its JSON rows."""
        command = ("exec", f"{self.name}-kit", "/target/debug/bacnet-kit", "--json")
        done = docker(*command, *args, check=False)
        if done.returncode != code:
            detail = (done.stderr or done.stdout).strip()[-300:]
            raise AssertionError(f"{args[0]}: exit {done.returncode}: {detail}")
        return [json.loads(line) for line in done.stdout.splitlines()]


KIT_MOUNTS = ("bacnet-kit-peers-target:/target:ro",)


def equal(actual, expected):
    if actual != expected:
        raise AssertionError(f"expected {expected!r}, got {actual!r}")


def rows_by(rows, key):
    return {row[key]: row for row in rows}


# Our client against a peer's device. Each suite yields (check, function).


def core(lab, peer):
    lab.device(peer, 2)
    ip = lab.address("peer")

    def discover():
        found = lab.kit("discover", "--wait", "2")
        equal([(d["instance"], d["target"]) for d in found], [(1234, ip)])

    def by_instance():
        equal(lab.kit("read", "1234", "av:1")[0]["value"], 21.5)

    def inspect():
        rows = rows_by(lab.kit("inspect", ip, "--values")[1:], "object")
        equal(rows["analog-value:1"]["value"], 21.5)
        equal(rows["analog-value:1"]["object_name"], "AV-1")
        equal(rows["binary-value:1"]["name"], "inactive")

    def refusals():
        rows = lab.kit(
            "read", ip, "av:999/units", "av:1/9999", "av:1/object-name", code=3
        )
        shown = [r.get("error", r.get("value")) for r in rows]
        expected = [
            "unknown-object (object error)",
            "unknown-property (property error)",
            "AV-1",
        ]
        equal(shown, expected)

    yield "broadcast discovery", discover
    yield "lookup by instance", by_instance
    yield "inventory with values", inspect
    yield "refusals next to values", refusals


def command(lab, peer):
    lab.device(peer, 2)
    ip = lab.address("peer")

    def priority():
        row = lab.kit("write", ip, "av:1", "42.5", "--priority", "8")[0]
        equal((row["acknowledged"], row["effective"]), (True, 42.5))

    def release():
        row = lab.kit("write", ip, "av:1", "null", "--priority", "8")[0]
        equal((row["acknowledged"], row["slot"]), (True, None))

    def slot():
        equal(lab.kit("read", ip, "av:1/priority-array/8")[0]["value"], 42.5)

    yield "command at priority 8", priority
    yield "priority slot", slot
    yield "release with Null", release


def changes(lab, peer):
    lab.device(peer, 2)
    ip = lab.address("peer")

    def watch(*options):
        name = f"{lab.name}-kit"
        tool = "/target/debug/bacnet-kit"
        watch = f"{tool} --json watch {ip} av:1 --seconds 3 {' '.join(options)}"
        write = f"{tool} write {ip} av:1 33 --priority 8 >/dev/null"
        restore = f"{tool} write {ip} av:1 21.5 --priority 8 >/dev/null"
        script = f"{watch} & sleep 1; {write}; wait; {restore}; true"
        done = docker("exec", name, "sh", "-c", script)
        rows = [json.loads(line) for line in done.stdout.splitlines()]
        got = [r["value"] for r in rows if r["event"] == "notification"]
        if not got or got[-1] != 33:
            raise AssertionError(f"no notification with the new value: {rows}")

    yield "unconfirmed notifications", watch
    yield "confirmed notifications", lambda: watch("--confirmed")


def trend(lab, peer):
    lab.device(peer, 2)
    ip = lab.address("peer")

    def records(last):
        rows = lab.kit("trend", ip, "trend-log:0", "--last", str(last))
        return [r["value"] for r in rows if "value" in r]

    def complete():
        values = records(1000)
        if len(values) < 3 or any(type(v) not in (int, float) for v in values):
            raise AssertionError(f"unexpected records {values}")

    def newest():
        equal(records(2), records(1000)[-2:])

    yield "all records", complete
    yield "newest records", newest


def alarms(lab, peer):
    lab.device(peer, 3)
    ip = lab.address("peer")

    def trigger():
        lab.kit("write", ip, "av:1", "90", "--priority", "8")
        for _ in range(15):
            active = [a for a in lab.kit("alarms", ip) if a["state"] != "normal"]
            if active:
                equal(active[0]["state"], "high-limit")
                return
            time.sleep(0.4)
        raise AssertionError("no active alarm after the limit was exceeded")

    yield "high-limit alarm", trigger


def files(lab, peer):
    lab.device(peer, 4)
    ip = lab.address("peer")

    def fetch(file):
        path = f"/tmp/{file.replace(':', '-')}"
        lab.kit("file", ip, file, "-o", path)
        return docker("exec", f"{lab.name}-kit", "cat", path).stdout.encode()

    def records():
        # bacnet-stack keeps the line end of each record.
        content = fetch("file:2")
        if content not in (b"".join(RECORDS), b"".join(r + b"\n" for r in RECORDS)):
            raise AssertionError(f"unexpected content {content!r}")

    yield "stream access", lambda: equal(fetch("file:1"), STREAM)
    yield "record access", records


def life_safety(lab, peer):
    lab.device(peer, 8)
    ip = lab.address("peer")

    def inspect():
        rows = rows_by(lab.kit("inspect", ip, "--values")[1:], "object")
        for name in ("life-safety-point:1", "life-safety-zone:1"):
            equal(rows[name]["type"], "enumerated")
            if "name" not in rows[name]:
                raise AssertionError(f"{name} has no state name: {rows[name]}")

    def properties():
        names = ("tracking-value", "mode", "silenced", "operation-expected")
        rows = lab.kit("read", ip, *(f"life-safety-point:1/{n}" for n in names))
        equal([r["type"] for r in rows], ["enumerated"] * 4)

    yield "states", inspect
    yield "mode and silencing", properties


def large(lab, peer):
    """More objects than one reply can list: the answer needs segments, or
    the client has to ask for each element."""
    lab.device(peer, HERE / "large.json")
    ip = lab.address("peer")

    def inspect():
        rows = rows_by(lab.kit("inspect", ip, "--values")[1:], "object")
        points = {
            o: r["value"] for o, r in rows.items() if o.startswith("analog-value:")
        }
        equal(points, {f"analog-value:{i}": i / 2 for i in range(1, 401)})

    def segments():
        rows = lab.kit("read", ip, "dev:1234/object-list")
        equal(len(rows[0]["value"]), 401 + (peer == "bacpypes3"))

    yield "400 objects with values", inspect
    if peer != "bacnet-js":  # Its device cannot send segments.
        yield "one segmented reply", segments


def second_interface(lab, peer):
    """A laptop: the default route leads to the office, the plant is on the
    other port. BACnet4J hears only 255.255.255.255."""
    plant = lab.network()
    lab.device(peer, 2, network=plant)
    docker("network", "connect", plant, f"{lab.name}-kit")
    ip = lab.address("peer", 1)
    route = docker("exec", f"{lab.name}-kit", "cat", "/proc/net/route").stdout
    # Column 1 is the destination; the default route must use the office port.
    default = [r.split()[0] for r in route.splitlines()[1:] if r.split()[1] == "0" * 8]

    def discover():
        equal(default, ["eth0"])
        found = lab.kit("discover", "--wait", "2")
        equal([(d["instance"], d["target"]) for d in found], [(1234, ip)])

    yield "discovery beside the default route", discover


def bbmd(lab, peer):
    lab.device(peer, 2, env=["BACNET_BBMD=1"])
    ip = lab.address("peer")

    def discover():
        found = lab.kit("discover", "--bbmd", ip, "--wait", "2")
        equal([d["instance"] for d in found], [1234])

    yield "foreign device registration", discover


def routed(lab, peer):
    far = lab.network()
    lab.device(peer, 2, network=far)
    device = lab.address("peer", 1)
    # Both addresses must be known before the router starts.
    def subnet(n):
        shown = "{{(index .IPAM.Config 0).Subnet}}"
        return docker("network", "inspect", "-f", shown, lab.networks[n]).stdout

    near_ip, far_ip = (re.sub(r"\d+/.*\s", "77", subnet(n)) for n in (0, 1))
    name = f"{lab.name}-router"
    lab.containers.append(name)
    env = [f"BACNET_ADDR_NET1={near_ip}", f"BACNET_ADDR_NET2={far_ip}"]
    docker(
        *("create", "--name", name, "--network", lab.networks[0], "--ip", near_ip),
        *(x for e in env for x in ("-e", e)),
        CONFIG["router"],
    )
    docker("network", "connect", "--ip", far_ip, far, name)
    docker("start", name)
    lab.ready("router")
    octets = [*map(int, device.split(".")), 0xBA, 0xC0]
    station = f"2:0x{bytes(octets).hex()}@{near_ip}"

    def read():
        equal(lab.kit("read", station, "av:1")[0]["value"], 21.5)

    def discover():
        found = lab.kit("discover", "--global", "--wait", "2")
        equal([(d["instance"], d["target"]) for d in found], [(1234, station)])

    yield "read through a router", read
    yield "discovery across networks", discover


def responder(lab, peer):
    """The peer's client against our device."""
    tool = "/target/debug/bacnet-kit"
    serve = (tool, "--json", "serve", "0.0.0.0", "--writable")
    lab.run("device", CONFIG["builder"], *serve, mounts=KIT_MOUNTS)
    image = CONFIG["peers"][peer]["image"]
    name = f"{lab.name}-client"
    lab.containers.append(name)
    done = docker(
        *("run", "--name", name, "--network", lab.networks[0]),
        *("-v", f"{HERE / 'scenarios.json'}:/kit.json:ro"),
        *(image, "client", "--target", f"{lab.address('device')}:47808"),
        *("--device", "1234", "--scenarios", "/kit.json"),
        timeout=120,
    )
    rows = [json.loads(line) for line in done.stdout.splitlines() if line[:1] == "{"]
    results = rows_by([r for r in rows if r.get("event") == "result"], "scenario")

    def check(scenario):
        result = results.get(scenario, {"outcome": "missing"})
        if result["outcome"] != "pass":
            raise AssertionError(json.dumps(result))

    for scenario in json.loads((HERE / "scenarios.json").read_text())["scenarios"]:
        name = scenario["id"]
        yield name, lambda name=name: check(name)


DEVICES = (
    "bacnet-stack",
    "bacnet4j",
    "sysiobacnet",
    "bacpypes3",
    "bacpypes",
    "bacnet-js",
)
SUITES = {
    "Discovery and reading": (core, DEVICES),
    "Commands": (command, DEVICES),
    "Change of value": (changes, DEVICES),
    "Large device": (large, tuple(p for p in DEVICES if p != "bacnet-stack")),
    "Trend logs": (trend, ("bacnet-stack", "bacnet4j", "sysiobacnet")),
    "Alarms": (alarms, ("bacnet-stack", "bacnet4j", "sysiobacnet")),
    "Files": (files, ("bacnet-stack", "bacnet4j", "sysiobacnet")),
    "Life safety": (life_safety, ("bacnet-stack", "bacnet4j")),
    "Second interface": (second_interface, ("bacnet4j",)),
    "Broadcast manager": (bbmd, ("bacnet-stack", "bacnet4j", "bacpypes3", "bacpypes")),
    "Behind a router": (routed, DEVICES),
    "Our device, their client": (
        responder,
        ("bacnet-stack", "bacnet4j", "bacpypes3", "bacpypes", "bacnet-js"),
    ),
}


def job(suite, peer):
    """Outcome of every check: None for a pass, otherwise the message."""
    run, _ = SUITES[suite]
    outcomes = {}
    try:
        with Lab(f"{peer}-{run.__name__.replace('_', '-')}") as lab:
            for name, check in run(lab, peer):
                try:
                    check()
                    outcomes[name] = None
                except (AssertionError, KeyError, IndexError) as error:
                    outcomes[name] = f"{type(error).__name__}: {error}"
    except (RuntimeError, subprocess.TimeoutExpired) as error:
        outcomes["setup"] = str(error)
    return outcomes


def table(results):
    """Markdown for the documentation page."""
    lines = ["| | " + " | ".join(CONFIG["peers"][p]["name"] for p in DEVICES) + " |"]
    lines.append("|---" * (len(DEVICES) + 1) + "|")
    for suite in SUITES:
        cells = []
        for peer in DEVICES:
            outcomes = results.get((peer, suite))
            if outcomes is None:
                cells.append("–")
                continue
            passed = sum(message is None for message in outcomes.values())
            cells.append(f"{passed}/{len(outcomes)}")
        lines.append(f"| {suite} | " + " | ".join(cells) + " |")
    notes = [
        f"- **{CONFIG['peers'][peer]['name']}, {suite.lower()}, {check}:** {reason}"
        for (peer, suite, check), reason in KNOWN.items()
    ]
    return "\n".join([*lines, *(["", *notes] if notes else [])])


def on_page(path, text):
    """The page as it is, and with this text between its two markers."""
    page = Path(path).read_text()
    start, end = "<!-- peers:begin -->", "<!-- peers:end -->"
    before, rest = page.split(start)
    _, after = rest.split(end)
    return page, f"{before}{start}\n{text}\n{end}{after}"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("peers", nargs="*", metavar="PEER", choices=[[], *DEVICES])
    page = parser.add_mutually_exclusive_group()
    page.add_argument("--page", metavar="FILE")
    page.add_argument("--check-page", metavar="FILE")
    options = parser.parse_args()
    if options.peers and (options.page or options.check_page):
        parser.error("a documentation page needs the results of all peers")

    docker(
        *("run", "--rm", "-v", f"{ROOT}:/src:ro", "-w", "/src"),
        *("-v", "bacnet-kit-peers-target:/target", "-e", "CARGO_TARGET_DIR=/target"),
        *("-v", "bacnet-kit-peers-cargo:/usr/local/cargo/registry"),
        *(CONFIG["builder"], "cargo", "build", "--locked"),
        timeout=600,
    )
    jobs = [
        (peer, suite)
        for suite, (_, peers) in SUITES.items()
        for peer in peers
        if not options.peers or peer in options.peers
    ]
    # Few enough for a small CI runner and for Docker's address pools.
    with ThreadPoolExecutor(min(8, 2 * (os.cpu_count() or 2))) as pool:
        outcomes = pool.map(lambda j: job(j[1], j[0]), jobs)
        results = {}
        for (peer, suite), outcome in zip(jobs, outcomes, strict=True):
            results[peer, suite] = outcome
            passed = sum(message is None for message in outcome.values())
            print(f"{passed}/{len(outcome)}  {peer}  {suite}", flush=True)
    wrong = 0
    for (peer, suite), outcome in results.items():
        for check, message in outcome.items():
            known = KNOWN.get((peer, suite, check))
            if message and known:
                print(f"known  {peer}, {suite}, {check}: {known}")
            elif message or known:
                wrong += 1
                print(f"WRONG  {peer}, {suite}, {check}: {message or 'passes now'}")
    if options.page:
        Path(options.page).write_text(on_page(options.page, table(results))[1])
    if options.check_page:
        old, new = on_page(options.check_page, table(results))
        if old != new:
            wrong += 1
            print(f"WRONG  {options.check_page} shows other results; use --page")
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
