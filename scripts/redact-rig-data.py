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
        --mac-name "Jordans-Mac-mini" --win-name JORDANPC --owner Jordan \
        docs/verification/data/phase-1/nightly/2026-11-02.json

Without a role map every private address still becomes a stable placeholder
(`LAN_IP_1`, `HOST_1.local`, …), so an unconfigured run leaks nothing either.

Exit codes: 0 clean, 1 usage or I/O error, 2 a secret was detected (nothing is
written), 3 self-test failed, 4 `--check` found a file that needs redaction.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

# Private, link-local, loopback and CGNAT ranges; every IPv4 is treated as
# personal, so there is no allow-list.
# Octets are 0-255 without leading zeros, so Android version strings such as
# `PNP-SystemUI-10.0.19.308` or `EV031.32.02.16` are left alone.
_OCTET = r"(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)"
IPV4 = re.compile(rf"(?<![\d.])(?:{_OCTET}\.){{3}}{_OCTET}(?!\d)(?!\.\d)")
MAC_ADDRESS = re.compile(r"(?i)\b(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\b")
# Not inside a dotted name: `com.example.grs.local.model` is a Java package.
LOCAL_NAME = re.compile(r"(?i)(?<![\w.-])[a-z0-9][a-z0-9-]{0,62}\.local\b(?!\.\w)")
EMAIL = re.compile(r"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b")
# Hardware ids name one physical device: a phone's serial or udid, a Windows
# product id, a GPU UUID. They are replaced before the secret check, which
# would otherwise refuse the long hex ones.
DEVICE_ID = re.compile(
    r"(?i)\b(udid|dev(?:ice)?_?id|network_?id|serial(?:_?no| number)?|product id|uuid"
    r"|account_name|(?<=info is null, )key)([ \t]*[:=][ \t]*\[?)"
    r"(?!<DEVICE_ID>)([0-9A-Za-z][0-9A-Za-z_-]{7,}\**)"
)
# Android names each app install folder with random base64, such as
# `/data/app/~~sjzkATvg==/com.google.android.gms-hK5u0i_jTNG3m8wjhA4Qvw==/`.
# The names are per phone, so they are replaced, not refused.
APK_DIR = re.compile(r"~~[A-Za-z0-9_-]{16,}={0,2}")
APK_PACKAGE_DIR = re.compile(r"(/[a-z][A-Za-z0-9_.]+)-[A-Za-z0-9_-]{22}={0,2}(?=/)")
# Google Play logs which app was installed as a hash; it says which apps the
# phone has, so it goes too.
PACKAGE_HASH = re.compile(r"(PACKAGE_[A-Z]+, \[)[A-Za-z0-9_-]{30,}={0,2}(\])")
# Wi-Fi network names say where the rig was (the owner's and neighbours'
# networks), so `SSID: "home"` and `SSID 'home'` keep only the quotes. Android
# also prints a hashed name as `mCurrentSSID = ab41BF1B38`.
SSID_QUOTED = re.compile(r"""(?i)(SSID[ :=]{0,4})(["'])([^"'\n]+)\2""")
SSID_BARE = re.compile(r"(?i)(SSID ?= ?)(?!<SSID>)([A-Za-z0-9_-]{4,})")
# Android also names the network in a URL-encoded `configKey` ("\"home\"WPA_PSK").
SSID_CONFIG_KEY = re.compile(r"(?i)(configKey%22%3A%22%5C%22)(?!%3CSSID%3E)([^%]+)(%5C%22)")
# `adb devices -l` prints the phone's serial number first on its line.
ADB_SERIAL = re.compile(r"(?m)^[A-Za-z0-9]{8,}(?=[ \t]+(?:device|unauthorized|offline)\b)")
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
# also matches LONG_TOKEN, because `/`, `-` and `_` are base64 characters, and
# so do the long class and method names in Android logs, such as
# `NetmgrNetdClientAddInterfaceToOemNetwork`. Those are made of plain words; a
# key or token mixes digits into its letters and puts capitals anywhere.
#
# A piece (split on `/`, `_` and `-`) is a word when it is a number, a short
# lower- or upper-case word (`legacy2aidl` too), or camelCase: words that each
# start with one to four capitals followed by lower case, with digits only at
# either end, and long enough on average to be words (`AbCdEf` is not).
SHORT_WORD = re.compile(
    r"\d*(?:[a-z]{1,40}(?:\d+[a-z]{1,40})?|[A-Z]{1,20}|[A-Z][A-Z0-9]{1,11})\d*|\d+"
)
CAMEL_WORDS = re.compile(r"\d*[a-z]*(?:[A-Z]{1,4}[a-z]+\d*|[A-Z]\d+)+[A-Z]{0,4}\d*")
# A content hash used as a folder name (`app_dg_cache/<sha1>/`,
# `pytorch_<sha256>/`) is a cache key, not a secret.
HASH_DIR = re.compile(r"[0-9a-fA-F]{32,}")
# A UUID with a short label, such as the GPU id `nvidia-smi -L` prints, is an
# identifier, not a key; the bare UUIDs in Android logs are too short to match.
LABELLED_UUID = re.compile(
    r"(?:[A-Za-z]{1,8}-)?[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}"
    r"-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"
)


def is_path_or_identifier(value: str) -> bool:
    """True for a long run that is a path, a code identifier or a labelled
    UUID, not a token.

    Words joined only by `-` or `_` with no capitals inside a word (a
    passphrase such as `correct-horse-battery-staple`) are still refused,
    because nothing about their shape says they are harmless.
    """
    if LABELLED_UUID.fullmatch(value):
        return True
    value = value.rstrip("=")
    pieces = [piece for piece in re.split(r"[/_+-]", value) if piece]
    if not pieces:
        return False
    camel = [piece for piece in pieces if _is_camel_words(piece)]
    hash_dirs = [piece for piece in pieces if "/" in value and HASH_DIR.fullmatch(piece)]
    if not all(
        piece in camel or piece in hash_dirs or SHORT_WORD.fullmatch(piece) for piece in pieces
    ):
        return False
    if len(hash_dirs) == len(pieces):
        return False
    # A path, a snake_case name, or a camelCase name; hyphenated lower-case
    # words alone are refused.
    return "/" in value or "_" in value or any(
        len(re.findall(r"[A-Z]{1,4}[a-z]+", piece)) >= 2 for piece in camel
    )


def _is_camel_words(piece: str) -> bool:
    if not CAMEL_WORDS.fullmatch(piece):
        return False
    words = re.findall(r"[A-Z]{0,4}[a-z]+|[A-Z]+", re.sub(r"\d+", "", piece))
    return sum(len(word) for word in words) / len(words) >= 4


# Placeholders from the 2026-10-31 redaction that must survive a second run.
KNOWN_PLACEHOLDERS = {
    "mac-host.local",
    "win-pc.local",
    "phone.local",
}

TEXT_SUFFIXES = {".json", ".txt", ".log", ".logcat", ".md", ".csv", ".xml", ".plist"}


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
        text = DEVICE_ID.sub(lambda m: f"{m.group(1)}{m.group(2)}<DEVICE_ID>", text)
        text = APK_DIR.sub("~~<APK_DIR>", text)
        text = APK_PACKAGE_DIR.sub(lambda m: f"{m.group(1)}-<APK_DIR>", text)
        text = PACKAGE_HASH.sub(lambda m: f"{m.group(1)}<PACKAGE_HASH>{m.group(2)}", text)
        self._assert_no_secrets(text)
        text = self._replace_roles(text)
        text = IPV4.sub(self._ip, text)
        text = MAC_ADDRESS.sub("<MAC_ADDRESS>", text)
        text = LOCAL_NAME.sub(self._host, text)
        text = EMAIL.sub("<EMAIL>", text)
        text = SSID_QUOTED.sub(lambda m: f"{m.group(1)}{m.group(2)}<SSID>{m.group(2)}", text)
        text = SSID_BARE.sub(lambda m: f"{m.group(1)}<SSID>", text)
        text = SSID_CONFIG_KEY.sub(lambda m: f"{m.group(1)}%3CSSID%3E{m.group(3)}", text)
        text = ADB_SERIAL.sub("<DEVICE_ID>", text)
        if self.owner:
            text = re.sub(rf"(?i)\b{re.escape(self.owner)}\b", "<OWNER>", text)
        text = PAIRING_CODE.sub(lambda m: f"{m.group(1)}<PAIRING_CODE>", text)
        return text

    def _replace_roles(self, text: str) -> str:
        # Longest first so "Jordans-Mac-mini" is replaced before "Jordan".
        for source, placeholder in sorted(self.names.items(), key=lambda item: -len(item[0])):
            text = re.sub(rf"(?i)\b{re.escape(source)}\b", placeholder, text)
        return text

    def _ip(self, match: re.Match[str]) -> str:
        address = match.group(0)
        # Loopback and the wildcard address say nothing about a person.
        if address.startswith(("127.", "255.")) or address == "0.0.0.0":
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
        r"(?i)(?:commit|revision|sha-?1|sha-?256|checksum|digest|hash|fingerprint"
        r"|retraceme|slices: \[[0-9a-f, ]*|binarypb:[\w-]*)"
        r"[^\n]{0,24}$"
    )
    # `branch: fix/phase2 @ <commit>`, as the rig-id scripts print it.
    GIT_REF_CONTEXT = re.compile(r"(?i)\bbranch:[ \t]*\S+[ \t]*@[ \t]*$")
    # Android analytics print request ids as `reqID=2(<hex>-<time>-4,<hex>-4-…)`.
    REQUEST_ID_CONTEXT = re.compile(r"(?i)\breq(?:uest)?_?id=\d*\([^)\n]*$")

    def _public_context(self, text: str, start: int) -> bool:
        context = text[max(0, start - 120):start]
        return bool(
            self.HASH_CONTEXT.search(context)
            or self.GIT_REF_CONTEXT.search(context[-60:])
            or self.REQUEST_ID_CONTEXT.search(context)
        )

    def _assert_no_secrets(self, text: str) -> None:
        for match in LONG_HEX.finditer(text):
            if self._public_context(text, match.start()):
                continue
            # A content hash as a folder or file name inside a path:
            # `app_dg_cache/<sha1>/`, `dex/prog-<sha1>.dex`.
            if (
                text[match.start() - 1:match.start()] in ("/", "_", "-")
                and re.match(r"/|\.[a-z]{1,5}\b", text[match.end():match.end() + 6])
                and re.search(r"/[\w.-]*$", text[max(0, match.start() - 200):match.start()])
            ):
                continue
            raise SecretFound(f"a long hex value (key or token): {match.group(0)[:16]}…")
        match = JWT.search(text)
        if match:
            raise SecretFound(f"a JWT: {match.group(0)[:16]}…")
        for match in LONG_TOKEN.finditer(text):
            if is_path_or_identifier(match.group(0)) or self._public_context(
                text, match.start()
            ):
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


def run(paths: list[Path], redactor: Redactor, write: bool, check: bool = False) -> int:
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
        elif check:
            print(f"needs redaction: {path}", file=sys.stderr)
        else:
            print(f"would redact {path}", file=sys.stderr)
            sys.stdout.write(redacted)
    print(
        f"{changed} file(s) {'redacted' if write else 'need redaction'}; "
        f"{len(redactor.ips)} address(es), {len(redactor.hosts)} host name(s)",
        file=sys.stderr,
    )
    return 4 if check and changed else 0


def selftest() -> int:
    failures = 0

    def check(name: str, condition: bool) -> None:
        nonlocal failures
        print(f"{'ok  ' if condition else 'FAIL'} {name}")
        failures += 0 if condition else 1

    redactor = Redactor(
        roles={"192.168.1.5": "MAC_HOST_IP", "192.168.1.9": "WIN_PC_IP",
               "192.168.1.10": "PHONE_IP"},
        names={"Jordans-Mac-mini": "mac-host", "JORDANPC": "WIN-PC"},
        owner="Jordan",
    )
    fixture = (
        "Host 192.168.1.5 (Jordans-Mac-mini.local), viewer 192.168.1.9 "
        "(JORDANPC), phone 192.168.1.10. Owner Jordan. Pairing code 810 642. "
        "MAC 02:00:5e:10:00:01. mail jordan@example.com. "
        "Other host 10.0.0.7 and HOST_1.local already redacted."
    )
    output = redactor.redact(fixture)
    check("the Mac address is a role placeholder", "MAC_HOST_IP" in output)
    check("the PC address is a role placeholder", "WIN_PC_IP" in output)
    check("the phone address is a role placeholder", "PHONE_IP" in output)
    check("the Mac name is gone", "Jordans-Mac-mini" not in output)
    check("the PC name is gone", "JORDANPC" not in output)
    check("the owner name is gone", "Jordan" not in output)
    check("the pairing code is gone", "810 642" not in output and "810" not in output)
    check("the MAC address is gone", "02:00:5e:10:00:01" not in output)
    check("the email is gone", "jordan@example.com" not in output)
    check("an unknown address becomes a stable placeholder", "LAN_IP_1" in output)
    check("a known placeholder survives", "HOST_1.local" in output)
    check("idempotent", redactor.redact(output) == output)

    wifi = ('wifi SSID: "maple_home" UnderlyingNetworks: Null], '
            "Scan probed for SSID 'NEIGHBOUR1995', mCurrentSSID = ab41BF1B38, SSID ''")
    wifi_out = Redactor().redact(wifi)
    check("Wi-Fi names are gone",
          "maple_home" not in wifi_out and "NEIGHBOUR1995" not in wifi_out
          and "ab41BF1B38" not in wifi_out)
    check("Wi-Fi redaction is idempotent", Redactor().redact(wifi_out) == wifi_out)
    check("a bare SSID= is gone", "maple_home" not in Redactor().redact("  * SSID=maple_home"))
    encoded = "id_str=%7B%22configKey%22%3A%22%5C%22maple_home%5C%22WPA_PSK%22%7D"
    encoded_out = Redactor().redact(encoded)
    check("a URL-encoded network name is gone",
          "maple_home" not in encoded_out and Redactor().redact(encoded_out) == encoded_out)
    check("an adb serial is gone",
          "XQ7TEST" not in Redactor().redact("XQ7TEST000000042  device usb:2-1.2 product:X"))
    package = "com.example.framework.grs.local.model.CountryCodeBean"
    check("a Java package is not a host name", Redactor().redact(package) == package)
    check("Android logs are scanned", ".logcat" in TEXT_SUFFIXES)
    apk = ("/data/app/~~sjzkATvgQ1mN0pL2kX8yZw==/com.google.android.gms-hK5u0i_jTNG3m8wjhA4Qvw==/"
           "base.apk PACKAGE_ADDED, [_2XN0qkUIooBS_nDKt664j0ocB5514MRzxBrj4msZ9w]")
    try:
        apk_out = Redactor().redact(apk)
    except SecretFound:
        apk_out = apk
    check("Android install folders and app hashes are gone",
          "sjzkATvg" not in apk_out and "hK5u0i" not in apk_out and "2XN0qk" not in apk_out)
    ids = ("udid:41BB722E93256EB97E2EE907B2BB918A14B86E18057FB8C36817A3843A9E "
           "deviceId: 655B78FAAA316C74BC48489FF315A5B6***, serial: XQ7TEST000000042 "
           "Product ID:   00330-80000-00000-AA194 "
           "(UUID: GPU-4cb3bc65-05a8-af67-3536-14af73597a8b)")
    try:
        ids_out = Redactor().redact(ids)
    except SecretFound:
        ids_out = ids
    check("hardware ids are gone",
          ids_out.count("<DEVICE_ID>") == 5 and "41BB722E" not in ids_out
          and "XQ7TEST" not in ids_out and "4cb3bc65" not in ids_out)
    check("hardware id redaction is idempotent", Redactor().redact(ids_out) == ids_out)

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
        # Letters only, but capitals anywhere: a token, not a camelCase name.
        "session AbCdEfGhIjKlMnOpQrStUvWxYzAbCdEfGhIjKlMn",
        "passphrase correct-horse-battery-staple-orange-river-lamp",
        "api_key=sk_live_51HxQz8KjT2mVbN9pLwR4sYc7FgD3eA6uJ0oI",
        # A key used as a file name is not a content hash in a path.
        "secret: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.txt",
    ):
        try:
            Redactor().redact(secret)
            check(f"secret is refused: {secret[:24]}", False)
        except SecretFound:
            check(f"secret is refused: {secret[:24]}", True)

    check("a port is not a pairing code", Redactor().redact("port 5901") == "port 5901")
    version = "I/PNP-SystemUI-10.0.19.308-23832263 Shader Compiler Version: EV031.32.02.16"
    check("a version number is not an address", Redactor().redact(version) == version)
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
        ("branch: fix/phase2-windows-android @ 959df247d0ab7472a0af924cf8eacd6aa4d4fa0b",
         "a branch and its commit"),
        ("I/QC-NETMGR-LIB( 1697): NetmgrNetdClientAddInterfaceToOemNetwork done",
         "an Android method name"),
        ("I/HSC_SEC_AI_PLUGIN_VirusLibUpdateListenerImpl: start", "an Android log tag"),
        ("Dex file: /data/data/com.example/modules/pytorch_7fca18f98ae940411f69e9aec9b44453"
         "698d7be1f0cad05fb5a57c0874732291/dex/prog-9c37b64887fca54bcd5cba284300eec51ab73289.dex",
         "content hashes in a path"),
        ("ReachabilityV2ProviderAppLayerUpcallsImpl started", "a class name with a version"),
        ("product_h/special_cust/TFY-L31CQ/def/meafnaf", "a path with a model number"),
        ("ExpiredElapsedMillis: 49333534mNextJobExpiredElapsedMillis49333534",
         "a name with numbers at the ends"),
        ("reqID=2(7da500e9f55843059fc2692042059e6c-20261107110651-4,"
         "f5b4014577b34b78bfb679b2895bddc2-4-default_config_tag-1-106-2)",
         "an analytics request id"),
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
    parser.add_argument("--check", action="store_true",
                        help="exit 4 when any file still needs redaction (CI)")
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
    return run(arguments.paths, redactor, arguments.write, arguments.check)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
