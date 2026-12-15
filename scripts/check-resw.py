#!/usr/bin/env python3
"""Keeps the Windows app's four Resources.resw files in step.

Every language has exactly the English keys, no value is empty, and each
value uses the same {n} placeholders as English, so String.Format never
throws on a translation. Run from the repository root.
"""
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent / "windows-app" / "Oyna.WinUI" / "Strings"
LANGS = ["en", "uz", "ru", "es"]
PLACEHOLDER = re.compile(r"\{(\d+)(?:[,:][^}]*)?\}")


def load(lang):
    path = ROOT / lang / "Resources.resw"
    table = {}
    for data in ET.parse(path).getroot().findall("data"):
        name = data.get("name")
        if name in table:
            raise SystemExit(f"{lang}: duplicate key {name}")
        value = data.findtext("value")
        table[name] = value if value is not None else ""
    return table


def main():
    tables = {lang: load(lang) for lang in LANGS}
    english = tables["en"]
    problems = []
    for lang in LANGS:
        table = tables[lang]
        for key in sorted(set(english) - set(table)):
            problems.append(f"{lang}: missing {key}")
        for key in sorted(set(table) - set(english)):
            problems.append(f"{lang}: extra {key}")
        for key, value in table.items():
            if not value.strip():
                problems.append(f"{lang}: empty {key}")
            elif key in english:
                want = sorted(set(PLACEHOLDER.findall(english[key])))
                have = sorted(set(PLACEHOLDER.findall(value)))
                if want != have:
                    problems.append(f"{lang}: {key} uses {have}, English uses {want}")
    if problems:
        print("\n".join(problems))
        return 1
    print(f"resw: {len(english)} keys in {len(LANGS)} languages agree")
    return 0


if __name__ == "__main__":
    sys.exit(main())
