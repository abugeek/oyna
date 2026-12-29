#!/usr/bin/env python3
"""Read-only Mach-O static archive minimum macOS check (thin native archives).

The build intentionally fails instead of silently shipping a library built for
newer macOS than the selected application floor. No archive is changed.
"""
import argparse
import collections
import pathlib
import re
import subprocess

INDEXES = {'__.SYMDEF', '__.SYMDEF SORTED', '__.SYMDEF_64', '__.SYMDEF_64 SORTED'}
VERSION = r'[0-9]+(?:\.[0-9]+){1,2}'


def version(value):
    if not re.fullmatch(VERSION, value):
        raise ValueError(f'Invalid macOS version: {value}')
    return tuple((list(map(int, value.split('.'))) + [0, 0])[:3])


def inspect_load_commands(member_names, text, floor):
    expected = collections.Counter(member for member in member_names if member not in INDEXES)
    reports = []
    current = None
    for line in text.splitlines():
        match = re.fullmatch(r'.*\.a\(([^()]+)\):', line.strip())
        if match:
            current = (match.group(1), [])
            reports.append(current)
        elif current is not None:
            current[1].append(line)
    actual = collections.Counter(name for name, _ in reports)
    if not expected or actual != expected:
        raise ValueError(f'Archive member accounting mismatch: expected {sum(expected.values())}, inspected {sum(actual.values())}; verify a supported thin archive')
    values = []
    for name, lines in reports:
        blocks = re.split(r'(?m)^Load command [0-9]+\s*$', '\n'.join(lines))
        minima = []
        for block in blocks:
            if re.search(r'(?m)^\s*cmd LC_BUILD_VERSION\s*$', block):
                platform = re.search(r'(?m)^\s*platform (\w+)\s*$', block)
                minimum = re.search(r'(?m)^\s*minos ('+VERSION+r')\s*$', block)
                if not platform or platform.group(1).lower() not in {'1','macos'} or not minimum:
                    raise ValueError(f'{name}: missing or non-macOS build version')
                minima.append(minimum.group(1))
            elif re.search(r'(?m)^\s*cmd LC_VERSION_MIN_MACOSX\s*$', block):
                minimum = re.search(r'(?m)^\s*version ('+VERSION+r')\s*$', block)
                if not minimum:
                    raise ValueError(f'{name}: unreadable macOS minimum version')
                minima.append(minimum.group(1))
        if len(minima) != 1:
            raise ValueError(f'{name}: expected exactly one macOS minimum version')
        values.append(minima[0])
    violations = sum(version(value) > version(floor) for value in values)
    counts = collections.Counter(values)
    return violations, dict(sorted(counts.items(), key=lambda pair: version(pair[0])))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--floor', required=True)
    parser.add_argument('archives', nargs='+', type=pathlib.Path)
    args = parser.parse_args()
    failed = False
    try: version(args.floor)
    except ValueError as error: parser.error(str(error))
    for archive in args.archives:
        try:
            members = subprocess.check_output(['/usr/bin/ar','-t',str(archive)],text=True).splitlines()
            commands = subprocess.check_output(['/usr/bin/otool','-arch','all','-l',str(archive)],text=True)
            violations, counts = inspect_load_commands(members, commands, args.floor)
            print(f'{archive.name}: {sum(counts.values())} objects, minima {counts}, {violations} above {args.floor}')
            failed = failed or bool(violations)
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            print(f'{archive.name}: {error}')
            failed = True
    if failed:
        print('macOS archive floor check FAILED. Rebuild incompatible objects with the intended floor; do not ship stale cached archives.')
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
