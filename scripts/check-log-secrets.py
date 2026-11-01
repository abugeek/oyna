#!/usr/bin/env python3
"""Refuses log lines that carry a secret (plan 13 rule 8, SEC8).

The rule is narrower than "no interesting words in a message": the *values* are
what leak, and they arrive as a tracing field (`pairing_code = %code`,
`keysym,`) or a Swift interpolation (`log("code \\(code)")`). A message that
merely mentions "delete_keyring_password" is fine.

Run it over the repository (the default) or on named files:

    scripts/check-log-secrets.py
    scripts/check-log-secrets.py --selftest

Exit codes: 0 clean, 1 a secret-looking field was found, 2 usage/I/O error,
3 self-test failed.

An intentional exception needs `// log-ok: <reason>` on the same line, so the
reason is visible where the log is written.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

FORBIDDEN = (
    "pairing_code",
    "password",
    "secret",
    "token",
    "private_key",
    "pkcs8",
    "credential",
    "keysym",
    "pin",
)

SUFFIXES = {".rs", ".swift", ".kt"}
SKIP_DIRS = {"target", ".build", "build", "node_modules", ".git", "DerivedData"}

# A tracing/log call on the line: `tracing::info!(...`, `log(...`,
# `Logger...`, `Log.i(...`. A call may wrap across lines, so a field capture
# line is checked on its own as well when a call is open.
CALL = re.compile(
    r"(?:tracing::(?:trace|debug|info|warn|error)!|(?<![\w.])log\s*\(|"
    r"(?:logger|Logger|Log)\.[a-z]+\s*\()"
)
# Rust field: `name = value` or the shorthand `name,` inside the macro.
RUST_FIELD = re.compile(r"(?<![\w.])(%s)\s*(?:=|,)" % "|".join(FORBIDDEN))
# Swift interpolation carrying a forbidden identifier: `\(token)`.
# Swift logs interpolate the value; "code" is a secret there even though it is
# too generic to flag as a Rust field name.
SWIFT_VALUE = re.compile(
    r"\\\([^)]*\b(%s)\b[^)]*\)" % "|".join((*FORBIDDEN, "code"))
)


def check_line(line: str, open_call: bool, previous: str = "") -> str | None:
    # The exemption may sit above the call as a comment, since a long line would
    # otherwise need it dangling past the closing parenthesis.
    if "log-ok:" in line or "log-ok:" in previous:
        return None
    if not (open_call or CALL.search(line)):
        return None
    match = RUST_FIELD.search(line) or SWIFT_VALUE.search(line)
    if match is None:
        return None
    return match.group(0)


def scan(paths: list[Path]) -> int:
    findings = 0
    for path in paths:
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except (OSError, UnicodeDecodeError) as error:
            print(f"error: {path}: {error}", file=sys.stderr)
            return 2
        open_call = False
        previous = ""
        for number, line in enumerate(lines, start=1):
            finding = check_line(line, open_call, previous)
            if finding is not None:
                print(f"{path}:{number}: log carries a secret field: {finding.strip()}")
                findings += 1
            # A macro may continue on the next lines; keep the state until the
            # closing parenthesis (a cheap, conservative heuristic).
            open_call = (open_call or bool(CALL.search(line))) and ")" not in line
            previous = line
    if findings:
        print(f"{findings} log line(s) carry a secret; remove the value or add a log-ok reason")
        return 1
    print(f"checked {len(paths)} file(s); no secret-bearing log fields")
    return 0


def repository_files(root: Path) -> list[Path]:
    return sorted(
        candidate
        for candidate in root.rglob("*")
        if candidate.is_file()
        and candidate.suffix in SUFFIXES
        and not any(part in SKIP_DIRS for part in candidate.parts)
    )


def selftest() -> int:
    failures = 0

    def check(name: str, condition: bool) -> None:
        nonlocal failures
        print(f"{'ok  ' if condition else 'FAIL'} {name}")
        failures += 0 if condition else 1

    check(
        "a pairing code field is found",
        check_line('tracing::info!(pairing_code = %code.trim(), "pairing code");', False)
        is not None,
    )
    check(
        "a keysym shorthand is found",
        check_line('tracing::debug!(keysym, "no unicode");', False) is not None,
    )
    check(
        "a token field is found",
        check_line("tracing::warn!(%token, \"bad token\");", False) is not None,
    )
    check(
        "a secret in a wrapped call is found",
        check_line("    secret = %value,", open_call=True) is not None,
    )
    check(
        "a message that merely mentions a password is fine",
        check_line(
            'tracing::warn!(?error, "storage::delete_keyring_password failed");', False
        )
        is None,
    )
    check(
        "a key file path is fine",
        check_line(
            'tracing::info!(key_file = path, "pairing enabled");', False
        )
        is None,
    )
    check(
        "an explicit log-ok is honoured",
        check_line(
            'tracing::debug!(token = %fake, "fixture"); // log-ok: test fixture', False
        )
        is None,
    )
    check(
        "a Swift interpolation is found",
        check_line('log("pairing code \\(code)")', False) is not None,
    )
    check(
        "a line outside a log call is fine",
        check_line("let keysym = 0x61;", False) is None,
    )
    return 0 if failures == 0 else 3


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="*", type=Path)
    parser.add_argument("--selftest", action="store_true")
    arguments = parser.parse_args(argv)

    if arguments.selftest:
        return selftest()
    paths = arguments.paths or [Path(".")]
    files = [file for path in paths for file in (repository_files(path) if path.is_dir() else [path])]
    if not files:
        print("error: no source files found", file=sys.stderr)
        return 2
    return scan(files)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
