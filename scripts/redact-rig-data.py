#!/usr/bin/env python3
"""Redacts rig and nightly output before it is committed (plan 14 PR5).

Anything written under `docs/verification/data/` must be safe to publish: no
LAN addresses, machine or owner names, pairing codes, keys, tokens or emails.
This script rewrites the given files (or directories) in place when `--write`
is passed and prints the result otherwise.

Roles are supplied by the machine that captured the data, because only it can
know which address is the Mac and which is the PC:

    scripts/redact-rig-data.py --write \
        --mac-ip 192.168.1.5 --win-ip 192.168.1.9 --phone-ip 192.168.1.10 \
        --mac-name "Abdullahs-Mac-mini" --win-name ABUPC --owner Abdullah \
        docs/verification/data/phase-1/nightly/2026-11-02.json

Without a role map every private address still becomes a stable placeholder
(`LAN_IP_1`, `HOST_1.local`, …), so an unconfigured run leaks nothing either.

Exit codes: 0 clean, 1 usage or I/O error, 2 a secret was detected (nothing is
written), 3 self-test failed.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

# Private, link-local, loopback and CGNAT ranges; every IPv4 is treated as
# personal, so there is no allow-list.
IPV4 = re.compile(r"(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?!\d)(?!\.\d)")
MAC_ADDRESS = re.compile(r"(?i)\b(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\b")
LOCAL_NAME = re.compile(r"(?i)\b[a-z0-9][a-z0-9-]{0,62}\.local\b")
EMAIL = re.compile(r"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b")
# A code shown to a person is the six digits a host displays; only redact when
# the word code/pair is nearby, so ports and frame counts survive.
PAIRING_CODE = re.compile(
    r"(?i)\b((?:pairing|pair|code|comparison)\D{0,24})(\d{3})[\s-]?(\d{3})\b"
)
# Long hex or base64-looking runs are keys or tokens; refuse rather than guess.
LONG_HEX = re.compile(r"(?i)\b[0-9a-f]{32,}\b")
# Pure hex runs are LONG_HEX (which understands a hash context); this catches
# base64-ish tokens that are not plain hex.
LONG_TOKEN = re.compile(r"\b(?![0-9a-fA-F]{40,}\b)[A-Za-z0-9+/_-]{40,}={0,2}\b")
# A JWT has dots, so the single-run pattern above would miss it.
JWT = re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}(?:\.[A-Za-z0-9_-]+)?")
# A file or URL path such as `docs/verification/data/phase-1/soak-2026-11-03`
# also matches LONG_TOKEN, because `/`, `-` and `_` are base64 characters. A
# path is made of short words (lower, UPPER or CamelCase) and numbers; a key
# or token has long runs that mix upper case, lower case and digits. So a run
# with a `/` whose every piece is a short word or number is a path, not a
# secret.
PATH_PIECE = re.compile(r"[a-z]+\d*|[A-Z]+\d*|(?:[A-Z][a-z]+)+\d*|\d+")
PATH_PIECE_MAX = 20
# A UUID with a short label, such as the GPU id `nvidia-smi -L` prints, is an
# identifier, not a key; the bare UUIDs in Android logs are too short to match.
LABELLED_UUID = re.compile(
    r"(?:[A-Za-z]{1,8}-)?[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}"
    r"-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"
)


def is_path_or_identifier(value: str) -> bool:
    """True for a long run that is a path or a labelled UUID, not a token."""
    if LABELLED_UUID.fullmatch(value):
        return True
    if "/" not in value:
        return False
    pieces = [piece for piece in re.split(r"[/_-]", value) if piece]
    return bool(pieces) and all(
        len(piece) <= PATH_PIECE_MAX and PATH_PIECE.fullmatch(piece) for piece in pieces
    )


# Placeholders from the 2026-10-31 redaction that must survive a second run.
KNOWN_PLACEHOLDERS = {
    "mac-host.local",
    "win-pc.local",
    "phone.local",
}

TEXT_SUFFIXES = {".json", ".txt", ".log", ".md", ".csv", ".xml", ".plist"}


class SecretFound(Exception):
    """A key, token or other value that must never be committed."""


class Redactor:
    def __init__(self, roles: dict[str, str] | None = None, names: dict[str, str] | None = None,
                 owner: str | None = None) -> None:
        self.roles = {key: value for key, value in (roles or {}).items() if value}
        self.names = {key: value for key, value in (names or {}).items() if value}
        self.owner = owner
        self.placeholders: dict[str, str] = {}
        self.ips: dict[str, str] = {}
        self.hosts: dict[str, str] = {}

    def redact(self, text: str) -> str:
        self._assert_no_secrets(text)
        text = self._replace_roles(text)
        text = IPV4.sub(self._ip, text)
        text = MAC_ADDRESS.sub("<MAC_ADDRESS>", text)
        text = LOCAL_NAME.sub(self._host, text)
        text = EMAIL.sub("<EMAIL>", text)
        if self.owner:
            text = re.sub(rf"(?i)\b{re.escape(self.owner)}\b", "<OWNER>", text)
        text = PAIRING_CODE.sub(lambda m: f"{m.group(1)}<PAIRING_CODE>", text)
        return text

    def _replace_roles(self, text: str) -> str:
        # Longest first so "Abdullahs-Mac-mini" is replaced before "Abdullah".
        for source, placeholder in sorted(self.names.items(), key=lambda item: -len(item[0])):
            text = re.sub(rf"(?i)\b{re.escape(source)}\b", placeholder, text)
        return text

    def _ip(self, match: re.Match[str]) -> str:
        address = match.group(0)
        # Loopback and the wildcard address say nothing about a person.
        if address.startswith("127.") or address == "0.0.0.0":
            return address
        if address in self.roles:
            return self.roles[address]
        if address not in self.ips:
            self.ips[address] = f"LAN_IP_{len(self.ips) + 1}"
        return self.ips[address]

    def _host(self, match: re.Match[str]) -> str:
        host = match.group(0)
        if host.lower() in KNOWN_PLACEHOLDERS:
            return host
        if host.lower() in {value.lower() for value in self.hosts.values()}:
            return host
        if host not in self.hosts:
            self.hosts[host] = f"HOST_{len(self.hosts) + 1}.local"
        return self.hosts[host]

    # A commit id or a checksum is a public value; a key or token is not.
    # Only a named hash context makes a long hex run acceptable.
    HASH_CONTEXT = re.compile(
        r"(?i)(?:commit|revision|sha-?1|sha-?256|checksum|digest|hash|fingerprint)"
        r"[^\n]{0,24}$"
    )
    # `branch: fix/phase2 @ <commit>`, as the rig-id scripts print it.
    GIT_REF_CONTEXT = re.compile(r"(?i)\bbranch:[ \t]*\S+[ \t]*@[ \t]*$")

    def _assert_no_secrets(self, text: str) -> None:
        for match in LONG_HEX.finditer(text):
            context = text[max(0, match.start() - 60):match.start()]
            if self.HASH_CONTEXT.search(context) or self.GIT_REF_CONTEXT.search(context):
                continue
            raise SecretFound(f"a long hex value (key or token): {match.group(0)[:16]}…")
        match = JWT.search(text)
        if match:
            raise SecretFound(f"a JWT: {match.group(0)[:16]}…")
        for match in LONG_TOKEN.finditer(text):
            if is_path_or_identifier(match.group(0)):
                continue
            raise SecretFound(f"a long token-looking value: {match.group(0)[:16]}…")
        if "-----BEGIN " in text:
            raise SecretFound("a PEM private key")


def files_under(path: Path) -> list[Path]:
    if path.is_file():
        return [path]
    return sorted(
        candidate
        for candidate in path.rglob("*")
        if candidate.is_file() and candidate.suffix.lower() in TEXT_SUFFIXES
    )


def run(paths: list[Path], redactor: Redactor, write: bool) -> int:
    changed = 0
    for path in (file for root in paths for file in files_under(root)):
        try:
            original = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            print(f"skip (not UTF-8): {path}", file=sys.stderr)
            continue
        except OSError as error:
            print(f"error: {path}: {error}", file=sys.stderr)
            return 1
        try:
            redacted = redactor.redact(original)
        except SecretFound as error:
            print(f"refused: {path}: {error}; nothing was written", file=sys.stderr)
            return 2
        if redacted == original:
            continue
        changed += 1
        if write:
            path.write_text(redacted, encoding="utf-8")
            print(f"redacted {path}", file=sys.stderr)
        else:
            print(f"would redact {path}", file=sys.stderr)
            sys.stdout.write(redacted)
    print(
        f"{changed} file(s) {'redacted' if write else 'need redaction'}; "
        f"{len(redactor.ips)} address(es), {len(redactor.hosts)} host name(s)",
        file=sys.stderr,
    )
    return 0


def selftest() -> int:
    failures = 0

    def check(name: str, condition: bool) -> None:
        nonlocal failures
        print(f"{'ok  ' if condition else 'FAIL'} {name}")
        failures += 0 if condition else 1

    redactor = Redactor(
        roles={"192.168.1.5": "MAC_HOST_IP", "192.168.1.9": "WIN_PC_IP",
               "192.168.1.10": "PHONE_IP"},
        names={"Abdullahs-Mac-mini": "mac-host", "ABUPC": "WIN-PC"},
        owner="Abdullah",
    )
    fixture = (
        "Host 192.168.1.5 (Abdullahs-Mac-mini.local), viewer 192.168.1.9 "
        "(ABUPC), phone 192.168.1.10. Owner Abdullah. Pairing code 810 642. "
        "MAC 02:00:5e:10:00:01. mail abdullah@example.com. "
        "Other host 10.0.0.7 and HOST_1.local already redacted."
    )
    output = redactor.redact(fixture)
    check("the Mac address is a role placeholder", "MAC_HOST_IP" in output)
    check("the PC address is a role placeholder", "WIN_PC_IP" in output)
    check("the phone address is a role placeholder", "PHONE_IP" in output)
    check("the Mac name is gone", "Abdullahs-Mac-mini" not in output)
    check("the PC name is gone", "ABUPC" not in output)
    check("the owner name is gone", "Abdullah" not in output)
    check("the pairing code is gone", "810 642" not in output and "810" not in output)
    check("the MAC address is gone", "02:00:5e:10:00:01" not in output)
    check("the email is gone", "abdullah@example.com" not in output)
    check("an unknown address becomes a stable placeholder", "LAN_IP_1" in output)
    check("a known placeholder survives", "HOST_1.local" in output)
    check("idempotent", redactor.redact(output) == output)

    # A run without roles still leaks nothing personal.
    plain = Redactor()
    anonymous = plain.redact("Mac at 192.168.4.4 and pc at 192.168.4.9")
    check("unconfigured addresses are placeholders",
          "192.168.4.4" not in anonymous and "LAN_IP_1" in anonymous)

    for secret in (
        "key 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "token eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0",
        "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----",
        # Tokens that contain `/`, `-` or `_` are still refused, not taken for paths.
        "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "GITHUB_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8S9t0",
        "url https://api.example.com/v1/session/Zk9mQ2xLb3RqVnBzWHlHdE1hUWJmTnJ2Y0tP",
        "slack xoxb-1234567890-0987654321-AbCdEfGhIjKlMnOpQrStUvWx",
        "base64 key: c2VjcmV0LWtleS1mb3ItdGVzdGluZy1vbmx5LWRvLW5vdC11c2U=",
        # A 40-hex value next to "branch" but not as `branch: ref @` is still a key.
        "branch secret 959df247d0ab7472a0af924cf8eacd6aa4d4fa0b",
    ):
        try:
            Redactor().redact(secret)
            check(f"secret is refused: {secret[:24]}", False)
        except SecretFound:
            check(f"secret is refused: {secret[:24]}", True)

    check("a port is not a pairing code", Redactor().redact("port 5901") == "port 5901")
    # Public values named as such are not secrets: commit ids and checksums.
    commit = "Commit: `d119d70eb0a4ad9439cd9317a32cdc7e1c8af811`"
    check("a commit id is not a secret", Redactor().redact(commit) == commit)
    checksum = '{"sha256": "' + "ab" * 32 + '"}'
    check("a checksum is not a secret", Redactor().redact(checksum) == checksum)
    # Harmless long values from the committed rig data must pass unchanged.
    for harmless, why in (
        ("output in docs/verification/data/phase-1/soak-2026-11-03/", "a repo path"),
        ("see https://docs.rs/rustls/latest/rustls/manual/_03_howto/index.html",
         "a documentation URL"),
        ("C:/Users/Public/Documents/OynaCapture/session-2026-11-06/frames", "a Windows path"),
        ("GPU 0: NVIDIA GeForce RTX 5070 (UUID: GPU-4cb3bc65-05a8-af67-3536-14af73597a8b)",
         "a labelled GPU UUID"),
        ("branch: fix/phase2-windows-android @ 959df247d0ab7472a0af924cf8eacd6aa4d4fa0b",
         "a branch and its commit"),
    ):
        try:
            check(f"{why} is not a secret", Redactor().redact(harmless) == harmless)
        except SecretFound:
            check(f"{why} is not a secret", False)
    return 0 if failures == 0 else 3


def role_map(values: list[str] | None) -> dict[str, str]:
    mapping: dict[str, str] = {}
    for value in values or []:
        address, _, placeholder = value.partition("=")
        if not address or not placeholder:
            raise ValueError(f"expected ADDRESS=PLACEHOLDER, got {value!r}")
        mapping[address] = placeholder
    return mapping


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="*", type=Path)
    parser.add_argument("--write", action="store_true", help="rewrite files in place")
    parser.add_argument("--selftest", action="store_true")
    parser.add_argument("--mac-ip", default=None)
    parser.add_argument("--win-ip", default=None)
    parser.add_argument("--phone-ip", default=None)
    parser.add_argument("--mac-name", default=None)
    parser.add_argument("--win-name", default=None)
    parser.add_argument("--phone-name", default=None)
    parser.add_argument("--owner", default=None)
    parser.add_argument("--map", action="append", metavar="IP=PLACEHOLDER",
                        help="extra address, repeatable")
    parser.add_argument("--config", type=Path,
                        help="JSON with ip/name roles (written by the nightly job)")
    arguments = parser.parse_args(argv)

    if arguments.selftest:
        return selftest()
    if not arguments.paths:
        parser.error("no files given (or --selftest)")

    roles = {"192.168.0.0": ""}
    names: dict[str, str] = {}
    if arguments.config:
        try:
            config = json.loads(arguments.config.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            print(f"error: {arguments.config}: {error}", file=sys.stderr)
            return 1
        roles.update({str(k): str(v) for k, v in config.get("addresses", {}).items()})
        names.update({str(k): str(v) for k, v in config.get("names", {}).items()})
        arguments.owner = config.get("owner", arguments.owner)
    for address, placeholder in ((arguments.mac_ip, "MAC_HOST_IP"),
                                 (arguments.win_ip, "WIN_PC_IP"),
                                 (arguments.phone_ip, "PHONE_IP")):
        if address:
            roles[address] = placeholder
    for name, placeholder in ((arguments.mac_name, "mac-host"),
                              (arguments.win_name, "WIN-PC"),
                              (arguments.phone_name, "PHONE")):
        if name:
            names[name] = placeholder
    try:
        roles.update(role_map(arguments.map))
    except ValueError as error:
        parser.error(str(error))

    redactor = Redactor(roles=roles, names=names, owner=arguments.owner)
    return run(arguments.paths, redactor, arguments.write)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
