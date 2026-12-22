"""Local verification. Hooks parse files only. Full checks run solely on explicit request."""
import ast
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CHECKS = [('.', ['python3', 'scripts/check-repo-invariants.py']),
 ('.', ['python3', 'scripts/check-log-secrets.py']),
 ('.', ['cargo', 'fmt', '--all', '--', '--check']),
 ('.',
  ['cargo', 'clippy', '--workspace', '--all-targets', '--', '-D', 'warnings']),
 ('.', ['cargo', 'test', '--workspace'])]


def inspect_file(path):
    path = path.resolve()
    if ROOT not in path.parents or not path.is_file():
        return
    if path.stat().st_size > 2_000_000 or path.suffix not in {
        '.json', '.py', '.md', '.swift', '.dart', '.ts', '.tsx', '.js', '.rs',
        '.go', '.yaml', '.yml', '.sql', '.sh', '.css', '.templ', '.html', '.toml'
    }:
        return
    text = path.read_text(encoding='utf-8-sig')
    if re.search(r'^(?:<<<<<<< |>>>>>>> )', text, re.M):
        raise ValueError('unresolved merge marker')
    if path.name == 'SKILL.md':
        parts = text.split('---', 2)
        if len(parts) < 3 or parts[0].strip() or not all(
                re.search(r'^' + key + r':\s*\S', parts[1], re.M) for key in ('name', 'description')):
            raise ValueError('missing skill name or description in front matter')
    if path.suffix == '.py':
        ast.parse(text)
    if path.suffix == '.json' and path.name != 'tsconfig.json' and '.vscode' not in path.parts:
        json.loads(text)


def check(paths):
    errors = []
    for path in paths:
        try:
            inspect_file(path)
        except (ValueError, SyntaxError, OSError, RecursionError) as exc:
            errors.append(f'{path.name}: {type(exc).__name__} at line {getattr(exc, "lineno", "?")} ({getattr(exc, "msg", "check file or merge markers")})')
    if errors:
        print('\n'.join(errors[:8]), file=sys.stderr)
    return bool(errors)


def hook():
    event = json.load(sys.stdin)
    session = event.get('session_id')
    if not session:
        return 0
    key = hashlib.sha256((str(ROOT) + session).encode()).hexdigest()
    cache = Path(tempfile.gettempdir()) / ('claude-check-' + key)
    cache.mkdir(mode=0o700, exist_ok=True)
    if cache.is_symlink() or (hasattr(os, 'getuid') and
            (cache.stat().st_uid != os.getuid() or cache.stat().st_mode & 0o077)):
        return 1
    if event['hook_event_name'] == 'PostToolUse':
        name = event.get('tool_input', {}).get('file_path')
        if name:
            path = (Path(event.get('cwd', str(ROOT))) / name).resolve()
            if ROOT in path.parents:
                flag = cache / hashlib.sha256(str(path).encode()).hexdigest()
                try:
                    with flag.open('x') as handle:
                        handle.write(str(path))
                except FileExistsError:
                    pass
        return 0
    paths = []
    for flag in cache.iterdir():
        if flag.is_file() and not flag.is_symlink():
            paths.append(Path(flag.read_text()))
            flag.unlink()
    try:
        cache.rmdir()
    except OSError:
        pass
    if check(paths):
        print('Fix the edited files or report remaining failures. Full checks: python3 -I .claude/verify.py --full', file=sys.stderr)
        return 0 if event.get('stop_hook_active') else 2
    return 0


def main():
    if sys.argv[1:] == ['--hook']:
        return hook()
    if sys.argv[1:] not in (['--quick'], ['--full']):
        print('Usage: python3 -I .claude/verify.py --quick | --full')
        return 1
    paths = [ROOT / '.claude/settings.json', Path(__file__)]
    for folder in []:
        paths.extend((ROOT / folder).glob('*/SKILL.md'))
    if check(paths):
        return 1
    if sys.argv[1] == '--full':
        for folder, args in CHECKS:
            print(folder, *args, flush=True)
            subprocess.run(args, cwd=ROOT / folder, check=True)
    print(sys.argv[1], 'passed')
    return 0


if __name__ == '__main__':
    sys.exit(main())
