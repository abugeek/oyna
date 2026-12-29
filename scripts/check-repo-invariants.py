#!/usr/bin/env python3
"""Enforces architectural and code-quality invariants in CI.

Replaces prose rules from AGENTS.md and .agent/rules/engineering-standards.md
with mechanical checks:
1. Crate layering: crates/*/Cargo.toml must not depend on platform UI/windowing crates.
2. No silent error swallowing: zero empty catch {} blocks in .cs/.kt/.swift, and
   zero ignored `let _ =` on I/O calls in Rust library crates.
3. Structured logging: zero println!/eprintln! in Rust library crates outside
   src/bin/ and #[cfg(test)] blocks.
4. Native Mac build entry: the normal command produces the app, not the CLI.
5. Native Mac source plist has no duplicate metadata keys.
6. Mac display/audio code stays independent of the direct host library.

Run over the repository (default) or run self-tests:
    python3 scripts/check-repo-invariants.py
    python3 scripts/check-repo-invariants.py --selftest

Escape hatches (must include a reason on the same or previous line):
    // catch-ok: <reason>
    // ignore-ok: <reason>
    // stdio-ok: <reason>
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
import xml.etree.ElementTree as ET

SKIP_DIRS = {
    "target",
    ".build",
    "build",
    "bin",
    "obj",
    ".gradle",
    "node_modules",
    ".git",
    "DerivedData",
    "Pods",
    "-Xcc",
}

FORBIDDEN_UI_DEPS = (
    "tauri",
    "winit",
    "eframe",
    "iced",
    "gtk",
    "gtk4",
    "fltk",
    "druid",
    "slint",
    "egui",
)

# Lower-layer crates must never depend on upper-layer engine/FFI crates.
LOWER_LAYER_CRATES = ("protocol", "stream-policy", "core", "oyna-transport", "pairing", "drop")
UPPER_LAYER_DEPS = (
    "oyna-host-engine",
    "oyna-viewer",
    "oyna-windows-host",
    "oyna-host-macos",
    "oyna-win-ffi",
    "oyna-host-ffi",
    "oyna-viewer-ffi",
)

EMPTY_CATCH_RE = re.compile(r"\bcatch\b(?:\s*\([^)]*\))?\s*\{\s*\}")
LET_IGNORE_IO_RE = re.compile(
    r"\blet\s+_\s*=.*\.(?:write_all|write|flush|read_exact|read)\s*\("
)
STDIO_PRINT_RE = re.compile(r"\b(?:println|eprintln)!\s*\(")


def check_crate_layering(root: Path) -> list[str]:
    errors: list[str] = []
    for cargo_toml in sorted(root.glob("crates/*/Cargo.toml")):
        text = cargo_toml.read_text(encoding="utf-8")
        crate_dir = cargo_toml.parent.name
        for dep in FORBIDDEN_UI_DEPS:
            if re.search(rf"(?m)^\s*{re.escape(dep)}\s*=", text):
                errors.append(
                    f"{cargo_toml}: forbidden UI/windowing dependency '{dep}' in crates/*"
                )
        if crate_dir in LOWER_LAYER_CRATES:
            # Strip [dev-dependencies] so integration tests may still use upper crates.
            prod_section = re.split(r"(?m)^\[dev-dependencies\]", text, maxsplit=1)[0]
            for dep in UPPER_LAYER_DEPS:
                if re.search(rf"(?m)^\s*{re.escape(dep)}\s*=", prod_section):
                    errors.append(
                        f"{cargo_toml}: lower-layer crate '{crate_dir}' must not depend on '{dep}'"
                    )
    return errors


def check_empty_catches_in_text(path: str, text: str) -> list[str]:
    errors: list[str] = []
    lines = text.splitlines()
    for match in EMPTY_CATCH_RE.finditer(text):
        line_no = text.count("\n", 0, match.start()) + 1
        cur = lines[line_no - 1] if line_no <= len(lines) else ""
        prev = lines[line_no - 2] if line_no >= 2 else ""
        if "catch-ok:" in cur or "catch-ok:" in prev:
            continue
        errors.append(f"{path}:{line_no}: empty catch block (log or add // catch-ok: <reason>)")
    return errors


def check_rust_lib_text(path: str, text: str) -> list[str]:
    errors: list[str] = []
    lines = text.splitlines()
    in_cfg_test = False
    prev = ""
    for line_no, line in enumerate(lines, start=1):
        stripped = line.strip()
        if "#[cfg(test)]" in stripped:
            in_cfg_test = True
        if in_cfg_test:
            prev = line
            continue
        if stripped.startswith("//"):
            prev = line
            continue
        if LET_IGNORE_IO_RE.search(line) and "ignore-ok:" not in line and "ignore-ok:" not in prev:
            errors.append(
                f"{path}:{line_no}: ignored I/O result (`let _ =`); propagate or log (or add // ignore-ok: <reason>)"
            )
        if STDIO_PRINT_RE.search(line) and "stdio-ok:" not in line and "stdio-ok:" not in prev:
            errors.append(
                f"{path}:{line_no}: println!/eprintln! in library crate; use tracing::* (or add // stdio-ok: <reason>)"
            )
        prev = line
    return errors


NATIVE_MAC_BUILD_SCRIPTS = {
    "build:macos": "macos-host/App/build.sh",
    "build:macos:cli": "macos-host/build.sh",
}


def check_mac_build_scripts(scripts: dict) -> list[str]:
    return [
        f"package.json: {name} must point to {expected}"
        for name, expected in NATIVE_MAC_BUILD_SCRIPTS.items()
        if scripts.get(name) != expected
    ]


def check_native_mac_entry(root: Path) -> list[str]:
    try:
        scripts = json.loads((root / "package.json").read_text(encoding="utf-8"))["scripts"]
    except (OSError, ValueError, KeyError):
        return ["package.json: native build scripts are missing or unreadable"]
    if not isinstance(scripts, dict):
        return ["package.json: scripts must be an object"]
    errors = check_mac_build_scripts(scripts)
    for expected in NATIVE_MAC_BUILD_SCRIPTS.values():
        if not (root / expected).is_file():
            errors.append(f"Missing native Mac build entry: {expected}")
    return errors


def check_plist_duplicate_keys(path: str, text: str) -> list[str]:
    errors: list[str] = []
    try:
        root = ET.fromstring(text)
    except ET.ParseError:
        return [f"{path}: invalid XML plist"]
    for mapping in root.iter("dict"):
        seen: set[str] = set()
        for child in mapping:
            if child.tag != "key" or child.text is None:
                continue
            if child.text in seen:
                errors.append(f"{path}: duplicate plist key '{child.text}'")
            seen.add(child.text)
    return errors


def check_mac_media_imports(name: str, text: str) -> list[str]:
    errors: list[str] = []
    if re.search(r"(?m)^\s*import\s+OynaHost(?:Kit|Ffi)\b", text):
        errors.append(f"{name}: viewer media must not import the direct host libraries")
    if name == "ViewerRenderer.swift" and re.search(r"(?m)^\s*(?:final\s+)?class\s+ViewerVideoView\b", text):
        errors.append(f"{name}: direct input view belongs in ViewerVideoView.swift")
    return errors


def scan(root: Path) -> int:
    errors: list[str] = []
    errors.extend(check_crate_layering(root))
    errors.extend(check_native_mac_entry(root))
    mac_plist = root / "macos-host/App/Resources/Info.plist"
    if mac_plist.is_file():
        errors.extend(check_plist_duplicate_keys(str(mac_plist), mac_plist.read_text(encoding="utf-8")))
    media_dir = root / "macos-host/App/Sources/HostApp"
    for name in ("ViewerRenderer.swift", "ViewerAudio.swift"):
        path = media_dir / name
        if not path.is_file():
            errors.append(f"Missing shared Mac media source: {path}")
        else:
            errors.extend(check_mac_media_imports(name, path.read_text(encoding="utf-8")))
    if not (media_dir / "ViewerVideoView.swift").is_file():
        errors.append("Missing separate native Mac direct input view")

    for ext in ("*.cs", "*.kt", "*.swift"):
        for path in sorted(root.rglob(ext)):
            if any(part in SKIP_DIRS for part in path.parts):
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            errors.extend(check_empty_catches_in_text(str(path), text))

    for path in sorted(root.glob("crates/*/src/**/*.rs")):
        if any(part in SKIP_DIRS for part in path.parts):
            continue
        if "bin" in path.parts or path.name == "main.rs" or "test" in path.name:
            continue
        text = path.read_text(encoding="utf-8", errors="ignore")
        errors.extend(check_rust_lib_text(str(path), text))

    if errors:
        for err in errors:
            print(err)
        print(f"{len(errors)} repo invariant violation(s) found")
        return 1
    print("repo invariants OK (crate layering, native Mac build entry, unique plist keys, independent Mac media, empty catch, ignored I/O, library stdio)")
    return 0


def selftest() -> int:
    failures = 0

    def check(name: str, condition: bool) -> None:
        nonlocal failures
        print(f"{'ok  ' if condition else 'FAIL'} {name}")
        if not condition:
            failures += 1

    check(
        "detects empty catch block",
        len(check_empty_catches_in_text("Foo.cs", "try { a(); } catch (Exception) { }")) == 1,
    )
    check(
        "allows catch-ok annotation",
        len(
            check_empty_catches_in_text(
                "Foo.cs", "// catch-ok: best effort cleanup\ntry { a(); } catch { }"
            )
        )
        == 0,
    )
    check(
        "detects ignored I/O write_all",
        len(check_rust_lib_text("lib.rs", "fn f() { let _ = sock.write_all(buf); }")) == 1,
    )
    check(
        "allows ignore-ok on I/O",
        len(
            check_rust_lib_text(
                "lib.rs", "fn f() { let _ = sock.flush(); // ignore-ok: shutting down\n}"
            )
        )
        == 0,
    )
    check(
        "detects println! in library code",
        len(check_rust_lib_text("lib.rs", 'fn f() { println!("hi"); }')) == 1,
    )
    check(
        "allows println! inside #[cfg(test)]",
        len(check_rust_lib_text("lib.rs", '#[cfg(test)]\nmod t { fn x() { println!("ok"); } }'))
        == 0,
    )
    check("native Mac app and CLI commands stay distinct", not check_mac_build_scripts(NATIVE_MAC_BUILD_SCRIPTS))
    check("detects a CLI accidentally exposed as the native app", len(check_mac_build_scripts({**NATIVE_MAC_BUILD_SCRIPTS, "build:macos": "macos-host/build.sh"})) == 1)
    check("detects a missing separate CLI command", len(check_mac_build_scripts({"build:macos": "macos-host/App/build.sh"})) == 1)
    check("detects shadowed plist permission metadata", len(check_plist_duplicate_keys("Info.plist", "<plist><dict><key>NSLocalNetworkUsageDescription</key><string>one</string><key>NSLocalNetworkUsageDescription</key><string>two</string></dict></plist>")) == 1)
    check("allows distinct plist dictionaries", not check_plist_duplicate_keys("Info.plist", "<plist><dict><key>A</key><dict><key>A</key><string>one</string></dict></dict></plist>"))
    check("detects a host dependency inside viewer media", len(check_mac_media_imports("ViewerAudio.swift", "import OynaHostKit\n")) == 1)
    check("keeps direct input view separate from display renderer", len(check_mac_media_imports("ViewerRenderer.swift", "final class ViewerVideoView {}")) == 1)
    check("allows standalone native renderer imports", not check_mac_media_imports("ViewerRenderer.swift", "import OynaRender\nimport OynaStreamCore\n"))
    return 0 if failures == 0 else 3


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--selftest", action="store_true")
    parser.add_argument("root", nargs="?", default=".", type=Path)
    args = parser.parse_args(argv)
    if args.selftest:
        return selftest()
    return scan(args.root)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
