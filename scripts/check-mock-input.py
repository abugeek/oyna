#!/usr/bin/env python3
"""Assert the wire-side effects of StreamingUITests in a mock-host log."""

import re
import sys
from pathlib import Path

log = Path(sys.argv[1]).read_text()
mouse = [
    tuple(map(int, row))
    for row in re.findall(r"MOUSE x=(\d+) y=(\d+) buttons=(\d+) action=(\d+)", log)
]
keys = [
    (down == "True", int(key, 16))
    for down, key in re.findall(r"KEY down=(True|False) keysym=0x([0-9a-f]+)", log)
]

assert any(
    abs(x - 640) <= 2 and abs(y - 360) <= 2 and buttons == 1 and action == 1
    for x, y, buttons, action in mouse
), "missing center touch down"
assert len({x for x, _, buttons, action in mouse if buttons == 1 and action == 0}) > 3, (
    "missing held-button drag"
)
assert mouse and mouse[-1][2:] == (0, 2), "mouse button was not released"

expected = []
for key in [*map(ord, "hello"), 0xFF09, 0xFF1B]:
    expected.extend([(True, key), (False, key)])
expected.extend([(True, 0xFFE3), (True, ord("a")), (False, ord("a")), (False, 0xFFE3)])
cursor = 0
held = set()
for event in keys:
    if cursor < len(expected) and event == expected[cursor]:
        cursor += 1
    if event[0]:
        held.add(event[1])
    else:
        held.discard(event[1])
assert cursor == len(expected), f"missing keyboard sequence at event {cursor}: {expected[cursor:]}"
assert not held, f"keys still held: {held}"
print("PASS: center touch, drag, button release, hello, Tab, Escape, Control+A, key releases")
