#!/usr/bin/env python3
"""Prepare separate Mac viewer link input from existing core/viewer archives.

Does not build or execute an app. Does not include the combined host archive.
Writes a new archive only; never replaces an existing release artifact.
"""
import argparse
import filecmp
import pathlib
import shutil
import subprocess
import tempfile

INPUTS = ('liboyna_core_ffi.a', 'liboyna_viewer_ffi.a')


def prepare(input_dir, output):
    input_dir, output = input_dir.resolve(), output.resolve()
    if output.exists():
        raise ValueError('Refusing to replace an existing output archive')
    if not output.parent.is_dir():
        raise ValueError('Create the separate output directory first')
    with tempfile.TemporaryDirectory(prefix='oyna-viewer-link-') as scratch:
        scratch = pathlib.Path(scratch)
        unique = scratch / 'unique'
        unique.mkdir()
        seen = duplicates = 0
        for name in INPUTS:
            archive = input_dir / name
            if not archive.is_file():
                raise ValueError(f'Missing existing input archive: {name}')
            extract = scratch / name
            extract.mkdir()
            index_names = {'__.SYMDEF', '__.SYMDEF SORTED', '__.SYMDEF_64', '__.SYMDEF_64 SORTED'}
            members = [member for member in subprocess.check_output(['/usr/bin/ar', '-t', str(archive)], text=True).splitlines() if member not in index_names]
            if not members or any(not member.endswith('.o') or pathlib.Path(member).name != member for member in members):
                raise ValueError(f'Unexpected member names in {name}')
            if len(members) != len(set(members)):
                raise ValueError(f'Duplicate member names in {name}')
            subprocess.run(['/usr/bin/ar', '-x', str(archive)], cwd=extract, check=True)
            entries = [entry for entry in extract.iterdir() if entry.name not in index_names]
            if {entry.name for entry in entries} != set(members) or any(not entry.is_file() or entry.is_symlink() for entry in entries):
                raise ValueError(f'Unexpected extracted archive contents: {name}')
            for obj in sorted(entries):
                seen += 1
                dest = unique / obj.name
                if dest.exists():
                    if not filecmp.cmp(obj, dest, shallow=False):
                        raise ValueError(f'Conflicting archive member: {obj.name}')
                    duplicates += 1
                else:
                    shutil.copy2(obj, dest)
        staged = scratch / 'viewer.a'
        subprocess.run(['/usr/bin/libtool', '-static', '-o', str(staged), *map(str, sorted(unique.iterdir()))], check=True)
        # Exclusive creation ensures a concurrent process cannot overwrite an existing artifact.
        with output.open('xb') as dst, staged.open('rb') as src:
            shutil.copyfileobj(src, dst)
        return seen, duplicates, len(list(unique.iterdir()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('input_dir', type=pathlib.Path)
    parser.add_argument('output', type=pathlib.Path)
    args = parser.parse_args()
    try:
        seen, duplicates, unique = prepare(args.input_dir, args.output)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{error}\n')
    print(f'Viewer link input created: {seen} objects, {duplicates} identical duplicates, {unique} unique')


if __name__ == '__main__':
    main()
