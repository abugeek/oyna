"""Batch local implementation, callers and matching tests into a short live-source view."""

import argparse
import re
import sqlite3
import subprocess
from functools import lru_cache
from pathlib import Path

from codegraph_lsp import SERVERS, navigate

ROOT = Path.cwd().resolve()
IDENT = re.compile(r"[A-Za-z_]\w*")
POSITION = re.compile(r"(.+):(\d+):(\d+)$")
RANGE = re.compile(r"(.+):(\d+)(?:-(\d+))?$")
EXTENSIONS = (
    ".dart",
    ".swift",
    ".rs",
    ".go",
    ".kt",
    ".java",
    ".templ",
    ".sql",
    ".h",
    ".cpp",
    ".c",
    ".m",
    ".mm",
    ".ts",
    ".js",
    ".py",
)
TEST = re.compile(
    r"(^|/)(tests?|[^/]+Tests)/|(_test\.(go|dart)|Tests\.swift)$", re.IGNORECASE
)


@lru_cache(maxsize=60)
def source(file):
    path = (ROOT / file).resolve()
    if (
        not path.is_relative_to(ROOT)
        or path.suffix not in EXTENSIONS
        or any(p.startswith(".") for p in path.relative_to(ROOT).parts)
    ):
        return []
    try:
        if not path.is_file() or path.stat().st_size > 2_500_000:
            return []
        return path.read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeError):
        return []


def get(file, n):
    lines = source(file)
    return lines[n - 1] if 1 <= n <= len(lines) else ""


def matches(name, line):
    return bool(re.search(r"\b" + re.escape(name) + r"\b", line))


def test(file, n):
    if TEST.search(file):
        return True
    if file.endswith(".rs"):
        return any(line.strip() == "#[cfg(test)]" for line in source(file)[:n])
    return False


def search(term, word):
    cmd = [
        "rg",
        "--no-config",
        "-n",
        "-F",
        "--no-heading",
        "--color=never",
        "-M",
        "270",
        "-m",
        "12",
        "-g",
        "*.{" + ",".join(ext[1:] for ext in EXTENSIONS) + "}",
        "-g",
        "!*.{g,freezed,mocks}.dart",
        "-g",
        "!*_templ.go",
        "-g",
        "!**/target/**",
        "-g",
        "!**/node_modules/**",
    ]
    if word:
        cmd.append("-w")
    try:
        # Stream only a bounded number of hits, even for a common identifier.
        with subprocess.Popen(
            cmd + ["--", term, "."], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
        ) as p:
            found = []
            try:
                for line in p.stdout:
                    m = re.match(r"^\./(.+?):(\d+):", line.decode(errors="replace"))
                    if m:
                        found.append((m[1], int(m[2])))
                    if len(found) >= 100:
                        break
            finally:
                if p.poll() is None:
                    p.terminate()
            return found
    except OSError:
        return []


def connect():
    try:
        db = sqlite3.connect(
            (ROOT / ".codegraph/codegraph.db").as_uri() + "?mode=ro",
            uri=True,
            timeout=0.15,
        )
        db.execute("pragma trusted_schema=off")
        db.execute("pragma query_only=on")
        return db
    except sqlite3.Error:
        return None


def graph(db, name):
    if not db:
        return [], []
    try:
        rows = db.execute(
            """select id,file_path,start_line,end_line,kind from nodes
            where name=? and kind in ('function','method','class','enum','struct','interface','trait','type_alias','constant','type','constructor')
            order by file_path,start_line limit 32""",
            (name,),
        ).fetchall()
        defs = []
        for key, f, start, end, kind in rows:
            if test(f, start):
                continue
            # Swift attributes and Dart annotations can precede a declaration.
            line = next(
                (
                    n
                    for n in range(start, min(start + 5, end + 1))
                    if matches(name, get(f, n))
                    and not get(f, n).lstrip().startswith("//")
                ),
                None,
            )
            if line:
                defs.append((f, line, end, key, kind))
        hits = []
        for f, n, end, key, kind in defs[:3]:
            for file, line in db.execute(
                """select s.file_path,e.line from edges e join nodes s on s.id=e.source
                  where e.target=? and e.kind in ('calls','references','instantiates') and e.line>0 limit 60""",
                (key,),
            ):
                if matches(name, get(file, line)):
                    hits.append((file, line))
        return defs, hits
    except sqlite3.Error:
        return [], []


def excerpt(f, start, end, budget):
    lines = source(f)
    if not 1 <= start <= len(lines) or end < start:
        return ""
    end = min(end, len(lines))
    rows = []
    for n in range(start, end + 1):
        line = lines[n - 1].rstrip()
        if not line.strip() or line.strip().startswith(("///", "// ")):
            continue
        rows.append(f"{n} {line[:200]}" + ("…" if len(line) > 200 else ""))
    if sum(len(s) + 1 for s in rows) > budget:
        # For large types give a compact declaration map and the opening lines.
        rest = [
            r
            for r in rows[5:]
            if re.search(
                r"\b(fn|func|class|static|get|struct|enum|init|pub)\b|\w+\([^;]*\).*\{",
                r,
            )
        ]
        rows = rows[:5] + ["…"] + (rest or rows[5:])
    chosen = []
    for row in rows:
        if len(row) + 1 > budget:
            chosen.append("…")
            break
        chosen.append(row)
        budget -= len(row) + 1
    return "\n".join(chosen)


def context(db, item, budget, mode):
    pos = POSITION.fullmatch(item)
    span = RANGE.fullmatch(item)
    anchor = None
    if pos:
        f, n, col = pos[1], int(pos[2]), int(pos[3])
        token = next(
            (m for m in IDENT.finditer(get(f, n)) if m.start() < col <= m.end()), None
        )
        if not token:
            return "No identifier at that position (1-based)."
        name = token[0]
        anchor = (f, n, col)
    elif span:
        f, n = span[1], int(span[2])
        return (
            "[file] "
            + f
            + "\n"
            + (excerpt(f, n, int(span[3] or n + 18), budget) or "No readable range.")
        )
    else:
        name = item
    word = bool(IDENT.fullmatch(name))
    defs, hits = graph(db, name) if word else ([], [])
    routes = ["graph"] if defs else []
    if not defs or not hits or not any(test(f, n) for f, n in hits):
        hits += search(name, word)
        routes.append("text")
    hits = list(dict.fromkeys((f, n) for f, n in hits if get(f, n)))
    if not anchor and defs:
        f, n, _, _, kind = defs[0]
        anchor = (f, n, get(f, n).index(name) + 1)
    if not anchor and word and hits:
        f, n = hits[0]
        anchor = (f, n, get(f, n).index(name) + 1)
    # Spend a server startup only on precise positions or ambiguous/sparse symbols.
    use_lsp = mode == "always" or (
        mode == "auto"
        and (pos or len(defs) > 1 or (not defs and 0 < len(hits) <= 6 and word))
    )
    semantic = []
    if use_lsp and anchor and Path(anchor[0]).suffix in SERVERS:
        f, n, col = anchor
        server, state, locations = navigate(
            ROOT,
            ROOT / f,
            "\n".join(source(f)),
            n,
            col,
            timeout=60 if mode == "always" or pos else 5,
        )
        routes.append(server + " " + state)
        for kind, file, line in locations:
            if not matches(name, get(file, line)):
                continue
            if kind == "definition" and (len(defs) == 1 or pos or not defs):
                found = next(
                    (d for d in defs if d[:2] == (file, line)),
                    (file, line, line + 14, None, "definition"),
                )
                defs = [found]
            else:
                semantic.append((file, line))
    elif mode == "always" or pos:
        routes.append("no supported LSP position")
    header = f"[{'+'.join(routes)}] {name}"
    if not defs and not hits and not semantic:
        return header + " — no verified lines"
    out = [header]
    if defs:
        f, n, end, _, _ = defs[0]
        if len(defs) > 1:
            out.append("Ambiguous: " + ", ".join(f"{d[0]}:{d[1]}" for d in defs[:4]))
        out += [f"{f}:{n}-{end}", excerpt(f, n, end, int(budget * 0.65))]
    refs = []
    tests = []
    for file, line in dict.fromkeys(semantic + hits):
        if any(d[0] == file and d[1] == line for d in defs):
            continue
        text = get(file, line).strip()
        if text.startswith(("//", "import ", "use ")):
            continue
        dest = tests if test(file, line) else refs
        if (
            dest is refs
            and defs
            and file == defs[0][0]
            and defs[0][1] < line <= defs[0][2]
            and (file, line) not in semantic
        ):
            continue
        dest.append((file, line, text))
    for title, rows, limit in [("Uses", refs, 4 if defs else 8), ("Tests", tests, 2)]:
        if not rows:
            continue
        out.append(title + " (sample)")
        last = None
        for f, n, text in rows[:limit]:
            prefix = "" if f == last else f + ":"
            out.append(f"{prefix}{n} {text[:108]}" + ("…" if len(text) > 108 else ""))
            last = f
    return "\n".join(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "items", nargs="+", metavar="NAME|TEXT|FILE:START-END|FILE:LINE:COLUMN"
    )
    group = parser.add_mutually_exclusive_group()
    group.add_argument(
        "--lsp",
        action="store_const",
        const="always",
        dest="mode",
        help="request semantic definition and references",
    )
    group.add_argument(
        "--no-lsp",
        action="store_const",
        const="never",
        dest="mode",
        help="avoid server startup",
    )
    parser.set_defaults(mode="auto")
    args = parser.parse_args()
    items = list(dict.fromkeys(args.items))
    if len(items) > 5 or any(not x or len(x) > 300 or "\n" in x for x in items):
        parser.error("provide 1 to 5 symbols, ranges or short search strings")
    db = connect()
    try:
        budget = 4400 // len(items)
        for item in items:
            text = context(db, item, budget, args.mode)
            print(text if len(text) <= budget else text[: budget - 2] + "…")
    finally:
        if db:
            db.close()


if __name__ == "__main__":
    main()
