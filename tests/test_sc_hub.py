# /// script
# requires-python = ">=3.11"
# dependencies = ["cryptography==50.0.2", "websockets==15.0.1"]
# ///
"""Exercise sc-read on loopback with temporary identities and, if asked, bacnet-stack in Docker."""

import asyncio
import contextlib
import ipaddress
import json
import logging
import os
import ssl
import struct
import subprocess
import tempfile
import unittest
import uuid
from datetime import UTC, datetime, timedelta
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID
from websockets.asyncio.client import connect
from websockets.asyncio.server import serve
from websockets.exceptions import ConnectionClosed

KIT = Path(__file__).resolve().parents[1] / "target/debug/bacnet-kit"
HUB_PROTOCOL = "hub.bsc.bacnet.org"
FIELD = bytes.fromhex("020000001234")
HUB = bytes.fromhex("020000000001")
POINT = "analog-input:1/present-value"
PEM = serialization.Encoding.PEM


def uri(p):
    return f"wss://127.0.0.1:{p}/"


def issue(folder, label, issuer=None, host=None):
    k = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, label)])
    ca = issuer is None
    signer, authority = (k, subject) if ca else issuer
    now = datetime.now(UTC)
    builder = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(authority)
        .public_key(k.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - timedelta(days=1))
        .not_valid_after(now + timedelta(days=7))
        .add_extension(x509.BasicConstraints(ca=ca, path_length=None), True)
        .add_extension(
            x509.KeyUsage(True, False, False, False, False, ca, ca, False, False), True
        )
        .add_extension(x509.SubjectKeyIdentifier.from_public_key(k.public_key()), False)
        .add_extension(
            x509.AuthorityKeyIdentifier.from_issuer_public_key(signer.public_key()),
            False,
        )
    )
    if host:
        builder = builder.add_extension(
            x509.SubjectAlternativeName(
                [
                    x509.DNSName(host),
                    x509.IPAddress(ipaddress.ip_address("127.0.0.1")),
                ]
            ),
            False,
        )
    (folder / f"{label}.pem").write_bytes(
        builder.sign(signer, hashes.SHA256()).public_bytes(PEM)
    )
    (folder / f"{label}.key").write_bytes(
        k.private_bytes(
            PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
        )
    )
    return k, subject


class HubReads(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        # Expected TLS alert rejections are ordinary connection outcomes.
        asyncio.get_running_loop().set_debug(False)

    def setUp(self):
        stage = tempfile.TemporaryDirectory()
        self.addCleanup(stage.cleanup)
        self.stage = Path(stage.name)
        self.id = str(uuid.uuid4())
        self.site = issue(self.stage, "site")
        issue(self.stage, "node", self.site)
        issue(self.stage, "hub", self.site)
        issue(self.stage, "other", issue(self.stage, "untrusted"))
        self.received = []
        self.invokes = []
        self.peer_errors = []
        self.addCleanup(lambda: self.assertEqual(self.peer_errors, []))
        self.logger = logging.getLogger("test_sc_hub.websocket")
        self.logger.propagate = False
        if not self.logger.handlers:
            self.logger.addHandler(logging.NullHandler())

    def context(self, identity="hub", require_client=True):
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ssl.TLSVersion.TLSv1_3
        ctx.load_cert_chain(
            self.stage / f"{identity}.pem", self.stage / f"{identity}.key"
        )
        ctx.load_verify_locations(self.stage / "site.pem")
        ctx.verify_mode = ssl.CERT_REQUIRED if require_client else ssl.CERT_NONE
        return ctx

    async def run_read(self, primary, *extra, station="020000001234", ok=True):
        proc = await asyncio.create_subprocess_exec(
            KIT,
            "sc-read",
            primary,
            station,
            POINT,
            "--uuid",
            self.id,
            "--cert",
            "node.pem",
            "--key",
            "node.key",
            "--issuers",
            "site.pem",
            *extra,
            cwd=self.stage,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            out, err = await asyncio.wait_for(proc.communicate(), 13)
        finally:
            if proc.returncode is None:
                proc.kill()
                await proc.wait()
        self.assertEqual(proc.returncode == 0, ok, (out, err))
        return (out + err).decode()

    async def fixture(self, handler, ctx=None, protocol=HUB_PROTOCOL):
        async def checked(ws):
            try:
                await handler(ws)
            except ConnectionClosed:
                pass
            except Exception as exc:
                self.peer_errors.append(str(exc))
                raise

        server = await serve(
            checked,
            "127.0.0.1",
            0,
            logger=self.logger,
            ssl=ctx or self.context(),
            subprotocols=[protocol],
            open_timeout=3,
            close_timeout=1,
        )

        async def cleanup():
            server.close()
            await server.wait_closed()

        self.addAsyncCleanup(cleanup)
        return uri(server.sockets[0].getsockname()[1])

    async def accept(self, ws):
        req = await ws.recv()
        self.assertEqual(req[:2], b"\x06\0")
        self.assertEqual(len(req), 30)
        self.received.append(req[4:26])
        await ws.send(
            b"\x07\0"
            + req[2:4]
            + HUB
            + uuid.uuid4().bytes
            + struct.pack(">HH", 5705, 1497)
        )
        frame = await ws.recv()
        self.invokes.append(frame[14])
        return frame

    async def answer(self, ws):
        frame = await self.accept(ws)
        self.assertEqual(frame[4:10], FIELD)
        invoke = frame[14]
        self.assertEqual(frame[15], 12)
        prefix = b"\x01\x08\0\x16"
        reply = (
            bytes([1, 0, 0x30, invoke, 12])
            + frame[16:]
            + bytes.fromhex("3e4441bc00003f")
        )
        # The first two responses have the right invoke ID but the wrong source or reference.
        other = reply.replace(bytes.fromhex("41bc0000"), bytes.fromhex("42c60000"))
        await ws.send(prefix + HUB + other)
        await ws.send(bytes.fromhex("010c0016") + FIELD + bytes([255]) * 6 + other)
        wrong_invoke = other[:3] + bytes([invoke ^ 1]) + other[4:]
        await ws.send(prefix + FIELD + wrong_invoke)
        await ws.send(
            prefix + FIELD + other.replace(bytes.fromhex("1955"), bytes.fromhex("1956"))
        )
        await ws.send(prefix + FIELD + reply)
        await self.disconnect(ws)

    async def disconnect(self, ws):
        with contextlib.suppress(ConnectionClosed):
            end = await ws.recv()
            if end[:2] == b"\x08\0":
                await ws.send(b"\x09\0" + end[2:4])

    async def test_mutual_auth(self):
        async def unexpected(ws):
            self.fail("peer admitted before mutual authentication")

        for ctx, diagnosis in (
            (self.context("other"), "TLS peer authentication"),
            (self.context(require_client=False), "did not request"),
        ):
            endpoint = await self.fixture(unexpected, ctx)
            self.assertIn(diagnosis, await self.run_read(endpoint, ok=False))

        async def unused(ws):
            await ws.wait_closed()

        endpoint = await self.fixture(unused, protocol="dc.bsc.bacnet.org")
        self.assertIn("WebSocket upgrade", await self.run_read(endpoint, ok=False))
        endpoint = await self.fixture(self.answer)
        self.assertIn("23.5", await self.run_read(endpoint))

    async def test_correlated_reply_and_terminal_error(self):
        endpoint = await self.fixture(self.answer)
        self.assertIn("23.5", await self.run_read(endpoint))

        async def error(ws):
            frame = await self.accept(ws)
            await ws.send(
                b"\x01\x08\0\x04"
                + FIELD
                + bytes([1, 0, 0x50, frame[14], 12, 0x91, 2, 0x91, 32])
            )
            await self.disconnect(ws)

        failed = await self.fixture(error)
        self.assertIn(
            "unknown-property (property error)",
            await self.run_read(failed, "--failover", endpoint, ok=False),
        )
        self.assertEqual(len(self.received), 2)

    async def test_failover_and_deadline(self):
        async def lost(ws):
            await self.accept(ws)
            await ws.close()

        primary = await self.fixture(lost)
        backup = await self.fixture(self.answer)
        result = await self.run_read(primary, "--failover", backup)
        self.assertIn("property read outstanding", result)
        self.assertIn("failover", result)
        self.assertIn("23.5", result)
        self.assertEqual(self.received[0], self.received[1])
        self.assertNotEqual(self.invokes[0], self.invokes[1])
        rejected = await self.fixture(self.answer, self.context("other"))
        self.assertIn(
            "failover: TLS peer authentication",
            await self.run_read(primary, "--failover", rejected, ok=False),
        )

        async def unrelated(ws):
            req = await ws.recv()
            # A mismatched Connect-Accept cannot release a ReadProperty request.
            await ws.send(b"\x07\0\xff\xff" + req[4:])
            await ws.wait_closed()

        slow = await self.fixture(unrelated)
        self.assertIn("Connect-Accept", await self.run_read(slow, ok=False))

    async def test_hub_control_messages(self):
        """A taken address is replaced once, a heartbeat answered, a refusal reported."""

        def refuse(req, code):
            # BVLC-Result, NAK for Connect-Request: class communication.
            detail = bytes([6, 1, 0]) + struct.pack(">HH", 7, code)
            return b"\0\0" + req[2:4] + detail

        addresses = []

        async def taken(ws):
            req = await ws.recv()
            addresses.append(req[4:10])
            # NODE_DUPLICATE_VMAC
            await ws.send(refuse(req, 151))
            frame = await self.accept(ws)
            addresses.append(self.received[-1][:6])
            await ws.send(bytes.fromhex("0a000777"))
            self.assertEqual(await ws.recv(), bytes.fromhex("0b000777"))
            await ws.send(
                b"\x01\x08\0\x16"
                + FIELD
                + bytes([1, 0, 0x30, frame[14], 12])
                + frame[16:]
                + bytes.fromhex("3e4441bc00003f")
            )
            await self.disconnect(ws)

        self.assertIn("23.5", await self.run_read(await self.fixture(taken)))
        self.assertNotEqual(*addresses)

        async def refused(ws):
            req = await ws.recv()
            # Any other code ends the attempt.
            await ws.send(refuse(req, 0))
            await ws.wait_closed()

        result = await self.run_read(await self.fixture(refused), ok=False)
        self.assertIn("refused", result)

    async def test_receive_bounds(self):
        async def silent(ws):
            frame = await self.accept(ws)
            unrelated = (
                bytes.fromhex("01080016")
                + HUB
                + bytes([1, 0, 0x30, frame[14], 12])
                + frame[16:]
                + bytes.fromhex("3e4441bc00003f")
            )
            while True:
                await ws.send(unrelated)
                await asyncio.sleep(0.15)

        silent_uri = await self.fixture(silent)
        start = asyncio.get_running_loop().time()
        self.assertIn(
            "deadline during property read outstanding",
            await self.run_read(silent_uri, ok=False),
        )
        self.assertLess(asyncio.get_running_loop().time() - start, 7)

        async def oversized(ws):
            await ws.recv()
            await ws.send([bytes(3000), bytes(3000)])
            await ws.wait_closed()

        huge = await self.fixture(oversized)
        self.assertIn("Connect-Accept", await self.run_read(huge, ok=False))
        for uri_text in (
            "ws://127.0.0.1/",
            "wss://127.0.0.1:99999/",
            "wss://u@127.0.0.1/",
        ):
            self.assertIn("invalid hub", await self.run_read(uri_text, ok=False))

    async def test_revoked_hub(self):
        ca, subject = self.site
        leaf = x509.load_pem_x509_certificate((self.stage / "hub.pem").read_bytes())
        now = datetime.now(UTC)
        entry = (
            x509.RevokedCertificateBuilder()
            .serial_number(leaf.serial_number)
            .revocation_date(now)
            .build()
        )
        crl = (
            x509.CertificateRevocationListBuilder()
            .issuer_name(subject)
            .last_update(now - timedelta(hours=1))
            .next_update(now + timedelta(days=1))
            .add_extension(x509.CRLNumber(1), False)
            .add_extension(
                x509.AuthorityKeyIdentifier.from_issuer_public_key(ca.public_key()),
                False,
            )
            .add_revoked_certificate(entry)
            .sign(ca, hashes.SHA256())
        )
        (self.stage / "hub.crl").write_bytes(crl.public_bytes(PEM))
        endpoint = await self.fixture(self.answer)
        self.assertIn(
            "revoked",
            await self.run_read(endpoint, "--peer-crl", "hub.crl", ok=False),
        )
        self.assertEqual(self.received, [])

    async def locate_field(self, hub):
        """Ask only the local fixture Device 4200 for its binding."""
        ctx = ssl.create_default_context(cafile=self.stage / "site.pem")
        ctx.minimum_version = ssl.TLSVersion.TLSv1_3
        ctx.load_cert_chain(self.stage / "observer.pem", self.stage / "observer.key")
        last = None
        for _ in range(30):
            try:
                async with (
                    asyncio.timeout(2),
                    connect(
                        hub,
                        ssl=ctx,
                        subprotocols=[HUB_PROTOCOL],
                        proxy=None,
                        close_timeout=0.1,
                    ) as ws,
                ):
                    await ws.send(
                        b"\x06\0\0\x01"
                        + bytes.fromhex("0200a0b0c0d0")
                        + uuid.uuid4().bytes
                        + struct.pack(">HH", 5705, 1478)
                    )
                    accepted = await ws.recv()
                    if accepted[:4] != bytes.fromhex("07000001"):
                        raise ValueError("observer Connect-Accept pending")
                    # Directed instance range, sent on the test hub's local link.
                    await ws.send(
                        bytes.fromhex("01040002ffffffffffff010010080a10681a1068")
                    )
                    async for frame in ws:
                        if frame[0] != 1 or frame[1] not in (8, 12):
                            continue
                        offset = 16 if frame[1] == 12 else 10
                        if frame[offset:].startswith(
                            bytes.fromhex("01001000c402001068")
                        ):
                            return frame[4:10].hex()
            except (OSError, ConnectionClosed, TimeoutError, ValueError) as exc:
                last = exc
            await asyncio.sleep(0.2)
        raise AssertionError(f"Device 4200 did not announce on {hub}: {last}")

    @unittest.skipUnless(
        os.environ.get("BACNET_SC_PEERS"),
        "set BACNET_SC_PEERS=1 to run bacnet-stack hubs and a device in Docker",
    )
    async def test_independent_hubs(self):
        peers = json.loads(
            Path(__file__).with_name("peers").joinpath("peers.json").read_text()
        )
        issue(self.stage, "observer", self.site)
        network = f"bacnet-kit-sc-{os.getpid()}"

        def docker(*args):
            done = subprocess.run(["docker", *args], capture_output=True, text=True)
            self.assertEqual(done.returncode, 0, done.stderr)
            return done.stdout.strip()

        def start(name, *command, options=()):
            """Start a peer whose certificate carries its host name."""
            issue(self.stage, name, self.site, host=name)
            certs = self.stage / f"{name}-certs"
            certs.mkdir()
            for source, target in (
                ("site.pem", "ca.pem"),
                (f"{name}.pem", "cert.pem"),
                (f"{name}.key", "key.pem"),
            ):
                (certs / target).write_bytes((self.stage / source).read_bytes())
                # The image runs as another user.
                (certs / target).chmod(0o644)
            certs.chmod(0o755)
            container = f"{network}-{name}"
            docker(
                *("run", "-d", "--name", container, "--network", network),
                *("--network-alias", name, "-v", f"{certs}:/certs:ro", *options),
                *(peers["secure_connect"], *command),
            )
            self.addCleanup(
                subprocess.run, ["docker", "rm", "-f", container], capture_output=True
            )
            return container

        def hub_uri(container):
            shown = docker("port", container, "4443/tcp")
            return uri(int(shown.splitlines()[0].rsplit(":", 1)[1]))

        docker("network", "create", network)
        self.addCleanup(
            subprocess.run, ["docker", "network", "rm", network], capture_output=True
        )
        publish = ("-p", "127.0.0.1::4443")
        primary = start("primary", "hub", "4001", options=publish)
        backup = start("backup", "hub", "4002", options=publish)
        first, second = hub_uri(primary), hub_uri(backup)
        hubs = (
            *("-e", "BACNET_SC_PRIMARY_HUB_URI=wss://primary:4443/"),
            *("-e", "BACNET_SC_FAILOVER_HUB_URI=wss://backup:4443/"),
        )
        field = start("field", "device", "4200", options=hubs)
        try:
            station = await self.locate_field(first)
            result = await self.run_read(first, "--failover", second, station=station)
            self.assertNotIn("failover", result)
            self.assertIn("analog-input:1/present-value  0\n", result)
            docker("kill", primary)
            self.assertEqual(await self.locate_field(second), station)
            recovered = await self.run_read(
                first, "--failover", second, station=station
            )
            self.assertIn("used the failover hub", recovered)
            self.assertIn("analog-input:1/present-value  0\n", recovered)
        except Exception:
            for container in (primary, backup, field):
                print(docker("logs", "--tail", "15", container))
            raise


if __name__ == "__main__":
    unittest.main(verbosity=2)
