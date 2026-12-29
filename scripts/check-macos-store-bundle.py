#!/usr/bin/env python3
"""Read-only, fail-closed packaging checks for Oyna's Mac Store viewer.

This is a local preflight, not Apple validation or approval. Never executes the
app, modifies its signature, changes macOS permissions, or uploads anything.
"""
import argparse
import datetime
import pathlib
import plistlib
import re
import stat
import subprocess
import sys

STORE_ID = "oyna.abugeek.ios"  # existing multiplatform App Store Connect record
TEAM = "JVSN9NMGVQ"
HOST_NAMES = {"oyna-host", "oyna-privileged", "oyna.abugeek.macos.privileged.plist"}
MACH_MAGICS = {bytes.fromhex(value) for value in ("feedface", "cefaedfe", "feedfacf", "cffaedfe", "cafebabe", "bebafeca", "cafebabf", "bfbafeca")}


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)


def inspect(app):
    problems = []
    contents = app / "Contents"
    try:
        with (contents / "Info.plist").open("rb") as source:
            info = plistlib.load(source)
    except (OSError, plistlib.InvalidFileException, ValueError):
        return ["Missing or unreadable application Info.plist"]
    if info.get("CFBundleIdentifier") != STORE_ID:
        problems.append("Bundle ID is not the registered store-viewer ID")
    if not info.get("CFBundleShortVersionString") or not info.get("CFBundleVersion"):
        problems.append("Missing build or marketing version")
    if info.get("CFBundlePackageType") != "APPL":
        problems.append("Bundle type is not a macOS application")
    name = info.get("CFBundleExecutable")
    executable = None
    if not isinstance(name, str) or not name or pathlib.Path(name).name != name or name in {".", ".."}:
        problems.append("Missing or invalid main executable name")
    else:
        executable = contents / "MacOS" / name
    declared_floor = info.get("LSMinimumSystemVersion")
    if not isinstance(declared_floor, str) or not re.fullmatch(r"[0-9]+(?:\.[0-9]+){1,2}", declared_floor):
        problems.append("Missing or invalid declared macOS deployment minimum")
        declared_floor = None
    def version(value):
        return tuple((list(map(int, value.split("."))) + [0, 0])[:3])
    profile_path = contents / "embedded.provisionprofile"
    if not profile_path.is_file():
        problems.append("Missing embedded macOS provisioning profile required by TestFlight")
    else:
        decoded = run("/usr/bin/security", "cms", "-D", "-i", str(profile_path))
        try:
            profile = plistlib.loads(decoded.stdout) if not decoded.returncode else {}
        except (plistlib.InvalidFileException, ValueError):
            profile = {}
        if TEAM not in profile.get("TeamIdentifier", []):
            problems.append("Provisioning profile does not match the intended Apple developer team")
        profile_entitlements = profile.get("Entitlements", {})
        application_id = profile_entitlements.get("com.apple.application-identifier", profile_entitlements.get("application-identifier"))
        if application_id != f"{TEAM}.{STORE_ID}":
            problems.append("Provisioning profile does not match the Store application identifier")
        expiry = profile.get("ExpirationDate")
        if not isinstance(expiry, datetime.datetime) or expiry.replace(tzinfo=datetime.timezone.utc) <= datetime.datetime.now(datetime.timezone.utc):
            problems.append("Provisioning profile is expired or unreadable")
        if profile_entitlements.get("com.apple.security.get-task-allow") or profile_entitlements.get("get-task-allow"):
            problems.append("Development provisioning profile is not a Store distribution profile")
    mach_paths = set()
    for entry in contents.rglob("*"):
        relative = entry.relative_to(contents)
        if entry.name in HOST_NAMES or "LaunchDaemons" in relative.parts:
            problems.append(f"Host-only component in Store bundle: {relative}")
        try:
            mode = entry.lstat().st_mode
            if stat.S_ISLNK(mode):
                # First Store edition is self-contained with no embedded helpers/frameworks.
                problems.append(f"Unexpected symlink in minimal Store bundle: {relative}")
                continue
            if stat.S_ISREG(mode):
                if mode & (stat.S_ISUID | stat.S_ISGID):
                    problems.append(f"Privileged file mode in Store bundle: {relative}")
                with entry.open("rb") as source:
                    if source.read(4) in MACH_MAGICS:
                        mach_paths.add(entry)
            elif not stat.S_ISDIR(mode):
                problems.append(f"Unexpected entry type in Store bundle: {relative}")
        except OSError:
            problems.append(f"Unable to inspect bundle entry: {relative}")
    if not executable or executable not in mach_paths:
        problems.append("Missing or invalid main Mach-O executable")
    for entry in sorted(mach_paths - {executable}):
        problems.append(f"Unexpected embedded executable or library: {entry.relative_to(contents)}")
    if executable in mach_paths and declared_floor:
        build = run("/usr/bin/xcrun", "vtool", "-show-build", str(executable))
        floors = re.findall(r"(?m)^\s*minos\s+([0-9]+(?:\.[0-9]+){1,2})\s*$", build.stdout.decode(errors="replace"))
        if build.returncode or not floors:
            problems.append("Unable to verify executable deployment minimum")
        elif any(version(floor) > version(declared_floor) for floor in floors):
            problems.append("Executable requires newer macOS than its advertised deployment minimum")
    signature = run("/usr/bin/codesign", "--verify", "--deep", "--strict", str(app))
    if signature.returncode:
        problems.append("Strict bundle signature verification failed")
    details = run("/usr/bin/codesign", "-dv", "--verbose=4", str(app))
    metadata = (details.stdout + details.stderr).decode(errors="replace")
    if not any(line.startswith("Authority=Apple Distribution:") or line.startswith("Authority=3rd Party Mac Developer Application:") for line in metadata.splitlines()):
        problems.append("Not signed with a Mac App Store distribution application identity")
    if f"TeamIdentifier={TEAM}" not in metadata.splitlines():
        problems.append("Signing team does not match the intended Apple developer team")
    ent = run("/usr/bin/codesign", "-d", "--entitlements", ":-", str(app))
    try:
        entitlements = plistlib.loads(ent.stdout) if not ent.returncode and ent.stdout else {}
    except (plistlib.InvalidFileException, ValueError):
        entitlements = {}
    if entitlements.get("com.apple.security.app-sandbox") is not True:
        problems.append("App Sandbox is not enabled in the signed executable")
    if entitlements.get("com.apple.security.get-task-allow") or entitlements.get("get-task-allow"):
        problems.append("Development debugging entitlement present in distribution candidate")
    if any(key.startswith("com.apple.security.temporary-exception.") for key in entitlements):
        problems.append("Temporary sandbox exceptions require explicit review before distribution")
    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=pathlib.Path, help="macOS .app bundle, not a ZIP or archive")
    args = parser.parse_args()
    if args.app.suffix != ".app" or not args.app.is_dir():
        parser.error("provide an existing .app directory")
    problems = inspect(args.app)
    if problems:
        print("Mac Store preflight FAILED:")
        for problem in problems:
            print(f"- {problem}")
        return 1
    print("Mac Store packaging checks passed; runtime and Apple upload validation still required.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
