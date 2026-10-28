#!/usr/bin/env python3
"""Pairing v2 interop matrix: Rust <-> Swift (and Kotlin, later).

Every participant speaks the same contract on stdout, one JSON object per line:

  host:    {"event":"listening","port":54321,"fingerprint_hex":"..."}
           {"event":"result","ok":true,"protocol":"v2","client_id":"...","token_hex":"..."}
           {"event":"result","ok":false,"error":"confirm_mismatch"}
  client:  {"event":"result","ok":true,"protocol":"v2","fingerprint_hex":"..."}
           {"event":"result","ok":false,"error":"confirm_mismatch"}

Hosts print `token_hex`, and clients print it, only when told to
(`--print-token`), because a token is a credential. Neither side ever prints the
PIN.

Usage (from the repository root, on a machine where the binaries are built):

  cargo build -p orchardpane-pairing --examples --release
  swift build -c release --package-path apple-client-core --product pairing-interop

  python3 scripts/pairing-interop.py --all
  python3 scripts/pairing-interop.py --direction rust-host/swift-client --cases happy,wrong-pin,mitm
  python3 scripts/pairing-interop.py --direction swift-host/rust-client --cases happy

Cases:
  happy     correct PIN pairs; protocols, fingerprints and tokens agree
  wrong-pin the client gets a confirmation failure and the host does not accept
  mitm      a certificate-swapping TLS proxy sits in the middle; both sides fail

Kotlin: implement a binary/launcher with the same `host` / `client` subcommands
and output lines, pass it as `--kotlin-interop`, and add the direction to
`DIRECTIONS`. Nothing else in this script needs to change.
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import json
import os
import queue
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PIN = "482190"
WRONG_PIN = "000000"
CLIENT_ID = "client-interop-0001"
EXE = ".exe" if os.name == "nt" else ""

# direction name -> (host role, client role)
DIRECTIONS = {
    "rust-host/rust-client": ("rust", "rust"),
    "rust-host/swift-client": ("rust", "swift"),
    "swift-host/rust-client": ("swift", "rust"),
    "rust-host/kotlin-client": ("rust", "kotlin"),
    "kotlin-host/rust-client": ("kotlin", "rust"),
}


def default_rust_example(name: str) -> Path:
    return ROOT / "target" / "release" / "examples" / f"{name}{EXE}"


def default_swift_interop() -> Path:
    return ROOT / "apple-client-core" / ".build" / "release" / f"pairing-interop{EXE}"


def resolve_kotlin_prefix(explicit_binary: Path | None) -> list[str] | None:
    if explicit_binary is not None:
        return [str(explicit_binary)] if explicit_binary.is_file() else None
    debug_dir = ROOT / "android-client" / "app" / "build" / "tmp" / "kotlin-classes" / "debug"
    test_dir = (
        ROOT / "android-client" / "app" / "build" / "tmp" / "kotlin-classes" / "debugUnitTest"
    )
    if not (debug_dir.is_dir() and test_dir.is_dir()):
        return None
    gradle_cache = (
        Path.home()
        / ".gradle"
        / "caches"
        / "modules-2"
        / "files-2.1"
        / "org.jetbrains.kotlin"
        / "kotlin-stdlib"
    )
    stdlib_jars = sorted(gradle_cache.rglob("kotlin-stdlib-*.jar")) if gradle_cache.is_dir() else []
    stdlib_jars = [
        j
        for j in stdlib_jars
        if not j.name.endswith("-sources.jar") and not j.name.endswith("-javadoc.jar")
    ]
    if not stdlib_jars:
        return None
    java_candidates = [
        Path(os.environ["JAVA_HOME"]) / "bin" / f"java{EXE}" if "JAVA_HOME" in os.environ else None,
        Path("/Applications/Android Studio.app/Contents/jbr/Contents/Home/bin/java"),
        Path(shutil.which("java")) if shutil.which("java") else None,
    ]
    java_bin = next((c for c in java_candidates if c is not None and c.is_file()), None)
    if java_bin is None:
        return None
    classpath = os.pathsep.join([str(test_dir), str(debug_dir), str(stdlib_jars[-1])])
    return [str(java_bin), "-cp", classpath, "dev.orchardpane.mobile.PairingInteropCli"]


class Participant:
    """One side of a pairing: a subprocess speaking the JSON line contract."""

    def __init__(self, name: str, argv: list[str]):
        self.name = name
        self.argv = argv
        self.lines: queue.Queue[dict | None] = queue.Queue()
        self.tail: list[str] = []
        self.proc = subprocess.Popen(
            argv,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        threading.Thread(target=self._read_stdout, daemon=True).start()
        threading.Thread(target=self._read_stderr, daemon=True).start()

    def _read_stdout(self) -> None:
        assert self.proc.stdout is not None
        for line in self.proc.stdout:
            line = line.strip()
            if not line:
                continue
            self.tail.append(line)
            try:
                self.lines.put(json.loads(line))
            except json.JSONDecodeError:
                self.lines.put(None)

    def _read_stderr(self) -> None:
        assert self.proc.stderr is not None
        for line in self.proc.stderr:
            self.tail.append(line.rstrip())

    def next_event(self, event: str, timeout: float = 30.0) -> dict:
        deadline = time.time() + timeout
        while time.time() < deadline:
            remaining = max(0.05, deadline - time.time())
            try:
                item = self.lines.get(timeout=remaining)
            except queue.Empty:
                break
            if item is None:
                continue
            if item.get("event") == event:
                return item
        raise TimeoutError(f"{self.name}: no {event!r} event (output: {self.tail[-4:]})")

    def wait(self, timeout: float = 30.0) -> int:
        try:
            return self.proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)
            raise

    def stop(self) -> None:
        if self.proc.poll() is None:
            self.proc.kill()
        with contextlib.suppress(subprocess.TimeoutExpired):
            self.proc.wait(timeout=5)

    def output(self) -> str:
        return "\n".join(self.tail)


def der_to_pem(path: Path, label: str) -> str:
    body = base64.encodebytes(path.read_bytes()).decode("ascii")
    return f"-----BEGIN {label}-----\n{body}-----END {label}-----\n"


class CertificateSwapProxy:
    """Terminates TLS with its own certificate and relays application bytes.

    That is exactly the MITM the channel binding defends against: the client
    sees the proxy's certificate, the host sees its own, so the PAKE context and
    the confirmations differ.
    """

    def __init__(self, cert_der: Path, key_der: Path, upstream_port: int):
        directory = tempfile.mkdtemp(prefix="orchardpane-mitm-")
        cert_pem = Path(directory) / "mitm.cert.pem"
        key_pem = Path(directory) / "mitm.key.pem"
        cert_pem.write_text(der_to_pem(cert_der, "CERTIFICATE"), encoding="ascii")
        key_pem.write_text(der_to_pem(key_der, "PRIVATE KEY"), encoding="ascii")
        self.directory = directory
        self.upstream_port = upstream_port
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.minimum_version = ssl.TLSVersion.TLSv1_3
        self.context.load_cert_chain(certfile=str(cert_pem), keyfile=str(key_pem))
        self.client_context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.client_context.minimum_version = ssl.TLSVersion.TLSv1_3
        self.client_context.check_hostname = False
        self.client_context.verify_mode = ssl.CERT_NONE
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        self.failures: list[str] = []
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.thread.start()

    def _serve(self) -> None:
        try:
            client_socket, _ = self.listener.accept()
        except OSError:
            return
        client_socket.settimeout(30)
        try:
            with (
                self.client_context.wrap_socket(
                    socket.create_connection(("127.0.0.1", self.upstream_port), timeout=30),
                    server_hostname="orchardpane-paired-host",
                ) as upstream,
                self.context.wrap_socket(client_socket, server_side=True) as inbound,
            ):
                pump = threading.Thread(target=self._pump, args=(upstream, inbound), daemon=True)
                pump.start()
                self._pump(inbound, upstream)
                pump.join(timeout=10)
        except (OSError, ssl.SSLError) as error:
            self.failures.append(f"{type(error).__name__}: {error}")

    @staticmethod
    def _pump(source: ssl.SSLSocket, target: ssl.SSLSocket) -> None:
        try:
            while True:
                data = source.recv(65536)
                if not data:
                    break
                target.sendall(data)
        except (OSError, ssl.SSLError):
            pass

    def close(self) -> None:
        with contextlib.suppress(OSError):
            self.listener.close()
        shutil.rmtree(self.directory, ignore_errors=True)


def host_argv(
    role: str,
    commands: dict[str, Path | list[str] | None],
    key_file: Path,
    clients_file: Path,
    pin: str,
    print_token: bool,
) -> list[str]:
    shared = [
        "--port",
        "0",
        "--pin",
        pin,
        "--key-file",
        str(key_file),
        "--clients-file",
        str(clients_file),
    ]
    if print_token:
        shared.append("--print-token")
    if role == "swift":
        return [str(commands["swift"]), "host", *shared]
    if role == "kotlin":
        prefix = commands["kotlin"]
        assert isinstance(prefix, list)
        return [*prefix, "host", *shared]
    return [str(commands["rust-host"]), *shared]


def client_argv(
    role: str, commands: dict[str, Path | list[str] | None], port: int, pin: str, print_token: bool
) -> list[str]:
    shared = ["--host", "127.0.0.1", "--port", str(port), "--pin", pin, "--client-id", CLIENT_ID]
    if print_token:
        shared.append("--print-token")
    if role == "swift":
        return [str(commands["swift"]), "client", *shared]
    if role == "kotlin":
        prefix = commands["kotlin"]
        assert isinstance(prefix, list)
        return [*prefix, "client", *shared]
    return [str(commands["rust-client"]), *shared]


def role_available(role: str, side: str, commands: dict[str, Path | list[str] | None]) -> bool:
    if role == "rust":
        binary = commands[f"rust-{side}"]
        return isinstance(binary, Path) and binary.is_file()
    if role == "swift":
        binary = commands["swift"]
        return isinstance(binary, Path) and binary.is_file()
    if role == "kotlin":
        prefix = commands.get("kotlin")
        return isinstance(prefix, list) and len(prefix) > 0
    return False


def run_case(
    commands: dict[str, Path | list[str] | None], direction: str, case: str
) -> tuple[bool, str]:
    host_role, client_role = DIRECTIONS[direction]
    if not role_available(host_role, "host", commands):
        return False, f"missing host interop runner for {host_role}"
    if not role_available(client_role, "client", commands):
        return False, f"missing client interop runner for {client_role}"
    if case == "mitm" and not ssl.HAS_TLSv1_3:
        return False, (
            "this Python has no TLS 1.3 (Apple's system python3.9 uses LibreSSL); "
            "run the driver with a TLS 1.3-capable interpreter, e.g. "
            "/opt/homebrew/bin/python3.13"
        )

    workdir = Path(tempfile.mkdtemp(prefix="orchardpane-interop-"))
    key_file = workdir / "host.key"
    clients_file = workdir / "clients.txt"
    pin = WRONG_PIN if case == "wrong-pin" else PIN
    compare_tokens = case == "happy"

    host = None
    proxy = None
    try:
        if host_role in {"swift", "kotlin"}:
            # The Swift and Kotlin harnesses load the Rust HostIdentity files rather than
            # generating a certificate of their own; create them first.
            created = subprocess.run(
                [str(commands["rust-host"]), "--identity-only", "--key-file", str(key_file)],
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
            if created.returncode != 0:
                return False, f"identity creation failed: {created.stderr[-400:]}"

        host = Participant(
            "host",
            host_argv(host_role, commands, key_file, clients_file, PIN, compare_tokens),
        )
        listening = host.next_event("listening")
        target_port = int(listening["port"])

        if case == "mitm":
            created = subprocess.run(
                [
                    str(commands["rust-host"]),
                    "--identity-only",
                    "--key-file",
                    str(workdir / "mitm.key"),
                ],
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
            if created.returncode != 0:
                return False, f"mitm identity failed: {created.stderr[-400:]}"
            identity = json.loads(created.stdout.strip().splitlines()[-1])
            proxy = CertificateSwapProxy(
                Path(identity["cert_der"]), Path(identity["key_der"]), target_port
            )
            target_port = proxy.port

        client = Participant(
            "client",
            client_argv(client_role, commands, target_port, pin, compare_tokens),
        )
        try:
            client_result = client.next_event("result")
        finally:
            client_code = client.wait(timeout=30)
        host_result = host.next_event("result")
        host_code = host.wait(timeout=30)

        detail = f"client={client_result} host={host_result} exit={client_code}/{host_code}"

        if case == "happy":
            ok = (
                client_result.get("ok") is True
                and host_result.get("ok") is True
                and client_result.get("protocol") == "v2"
                and host_result.get("protocol") == "v2"
                and client_result.get("fingerprint_hex") is not None
                and client_result.get("fingerprint_hex") == listening.get("fingerprint_hex")
                and host_result.get("client_id") == CLIENT_ID
            )
            if ok and compare_tokens:
                ok = client_result.get("token_hex") is not None and client_result.get(
                    "token_hex"
                ) == host_result.get("token_hex")
            return ok, detail

        if case == "wrong-pin":
            ok = (
                client_result.get("ok") is False
                and host_result.get("ok") is False
                and client_result.get("error")
                in {"confirm_mismatch", "authentication_rejected", "tls"}
            )
            return ok, detail

        if case == "mitm":
            ok = client_result.get("ok") is False and host_result.get("ok") is False
            if proxy is not None:
                detail += f" proxy={proxy.failures}"
            return ok, detail

        return False, f"unknown case {case}"
    except (TimeoutError, subprocess.TimeoutExpired) as error:
        detail = f"{type(error).__name__}: {error}"
        if host is not None:
            detail += f"\nhost output:\n{host.output()[-1500:]}"
        return False, detail
    finally:
        if host is not None:
            host.stop()
        if proxy is not None:
            proxy.close()
        shutil.rmtree(workdir, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--direction", action="append", default=[], help="one of: " + ", ".join(DIRECTIONS)
    )
    parser.add_argument(
        "--cases", default="happy,wrong-pin,mitm", help="comma separated: happy,wrong-pin,mitm"
    )
    parser.add_argument("--all", action="store_true", help="every direction")
    parser.add_argument("--rust-host", type=Path, default=default_rust_example("interop_host"))
    parser.add_argument("--rust-client", type=Path, default=default_rust_example("interop_client"))
    parser.add_argument("--swift-interop", type=Path, default=default_swift_interop())
    parser.add_argument(
        "--kotlin-interop",
        type=Path,
        default=None,
        help="optional launcher for the Kotlin participant",
    )
    options = parser.parse_args()

    kotlin_prefix = resolve_kotlin_prefix(options.kotlin_interop)
    commands: dict[str, Path | list[str] | None] = {
        "rust-host": options.rust_host,
        "rust-client": options.rust_client,
        "swift": options.swift_interop,
        "kotlin": kotlin_prefix,
    }
    if not options.rust_host.is_file() or not options.rust_client.is_file():
        print(
            "Rust interop binaries not found. Build them first:\n"
            "  cargo build -p orchardpane-pairing --examples --release",
            file=sys.stderr,
        )
        return 2
    if options.kotlin_interop is not None and kotlin_prefix is None:
        print(f"Kotlin interop binary not found: {options.kotlin_interop}", file=sys.stderr)
        return 2

    cases = [case for case in options.cases.split(",") if case]
    if options.direction:
        directions = options.direction
    elif options.all:
        directions = list(DIRECTIONS)
    else:
        directions = [
            name
            for name in DIRECTIONS
            if role_available(DIRECTIONS[name][0], "host", commands)
            and role_available(DIRECTIONS[name][1], "client", commands)
        ]

    failures = 0
    ran = 0
    for direction in directions:
        if direction not in DIRECTIONS:
            print(f"unknown direction {direction}", file=sys.stderr)
            return 2
        for case in cases:
            started = time.time()
            ok, detail = run_case(commands, direction, case)
            elapsed = time.time() - started
            ran += 1
            print(f"[{'PASS' if ok else 'FAIL'}] {direction:26s} {case:10s} {elapsed:5.1f}s")
            if not ok:
                failures += 1
                print(f"       {detail}")

    print()
    print(f"{ran - failures}/{ran} cases passed")
    if not options.swift_interop.is_file():
        print(
            f"NOTE: Swift interop binary missing ({options.swift_interop}); "
            "Swift directions were skipped or failed."
        )
    if kotlin_prefix is None:
        print(
            "NOTE: Kotlin classes missing "
            "(run ./gradlew compileDebugUnitTestKotlin in android-client); "
            "Kotlin directions were skipped or failed."
        )
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
