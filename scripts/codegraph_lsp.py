"""One bounded, local stdio LSP session per query. Positions use UTF-16 units."""

import json
import os
import queue
import shutil
import signal
import subprocess
import threading
import time
from pathlib import Path
from urllib.parse import unquote, urlparse

SERVERS = {
    ".dart": ("dart", ["dart", "language-server", "--protocol=lsp"]),
    ".rs": ("rust", ["rust-analyzer"]),
    ".swift": ("swift", ["sourcekit-lsp"]),
    ".go": ("go", ["gopls", "serve"]),
}


def executable(cmd):
    found = shutil.which(cmd)
    if found:
        return found
    if cmd == "gopls":
        binary = (
            Path(
                os.environ.get("GOBIN")
                or Path(os.environ.get("GOPATH") or Path.home() / "go") / "bin"
            )
            / "gopls"
        )
        if binary.is_file():
            return str(binary)
    raise FileNotFoundError(cmd)


def receive(pipe, messages):
    try:
        while True:
            headers = {}
            while True:
                line = pipe.readline()
                if not line:
                    return
                if line in [b"\r\n", b"\n"]:
                    break
                k, _, v = line.partition(b":")
                headers[k.lower()] = v.strip()
            n = int(headers[b"content-length"])
            if not 0 < n <= 16 * 1024 * 1024:
                return
            messages.put(json.loads(pipe.read(n)))
    except (KeyError, ValueError, OSError):
        pass
    finally:
        messages.put(None)


def navigate(root, path, text, line, column, timeout=15):
    """Return server name, result state, and (kind, relative file, one-based line) tuples."""
    language, command = SERVERS[path.suffix]
    name = command[0]
    env = dict(
        os.environ,
        CARGO_NET_OFFLINE="true",
        GOPROXY="off",
        DART_SUPPRESS_ANALYTICS="true",
    )
    folder = root
    if language == "swift":
        folder = next(
            (
                d
                for d in path.parents
                if d.is_relative_to(root) and (d / "Package.swift").exists()
            ),
            root,
        )
    settings = {
        "rust": {
            "cargo": {"buildScripts": {"enable": False}, "extraArgs": ["--offline"]},
            "procMacro": {"enable": False},
            "checkOnSave": False,
            "diagnostics": {"enable": False},
        },
        "go": {"staticcheck": False, "analyses": {}, "expandWorkspaceToModule": False},
        "dart": {"onlyAnalyzeProjectsWithOpenFiles": True},
        "swift": {"backgroundIndexing": False},
    }.get(language, {})
    try:
        p = subprocess.Popen(
            [executable(name), *command[1:]],
            cwd=folder,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except OSError:
        return name, "unavailable", []
    messages = queue.Queue()
    reader = threading.Thread(target=receive, args=(p.stdout, messages), daemon=True)
    reader.start()
    until = time.monotonic() + timeout

    def send(**payload):
        data = json.dumps(dict(jsonrpc="2.0", **payload)).encode()
        p.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
        p.stdin.flush()

    workspace = {"uri": folder.as_uri(), "name": folder.name}

    def wait(seq):
        while True:
            remaining = until - time.monotonic()
            if remaining <= 0:
                raise queue.Empty
            msg = messages.get(timeout=remaining)
            if not msg:
                raise EOFError
            if "method" in msg:
                if "id" in msg:
                    result = None
                    if msg["method"] == "workspace/configuration":
                        result = [settings for _ in msg["params"]["items"]]
                    elif msg["method"] == "workspace/workspaceFolders":
                        result = [workspace]
                    send(id=msg["id"], result=result)
            elif msg.get("id") == seq:
                if "error" in msg:
                    return []
                return msg.get("result")

    hits = []
    try:
        send(
            id=1,
            method="initialize",
            params={
                "processId": os.getpid(),
                "rootUri": folder.as_uri(),
                "workspaceFolders": [workspace],
                "capabilities": {
                    "workspace": {"workspaceFolders": True},
                    "general": {"positionEncodings": ["utf-16"]},
                },
                "initializationOptions": settings,
            },
        )
        if not wait(1):
            return name, "init failed", []
        send(method="initialized", params={})
        doc = {"uri": path.as_uri()}
        send(
            method="textDocument/didOpen",
            params={
                "textDocument": dict(doc, languageId=language, version=1, text=text)
            },
        )
        prefix = text.splitlines()[line - 1][: column - 1]
        args = {
            "textDocument": doc,
            "position": {
                "line": line - 1,
                "character": len(prefix.encode("utf-16-le")) // 2,
            },
        }
        # Some servers acknowledge initialization before workspace loading finishes.
        for attempt, delay in enumerate([0.05, 0.3, 0.65, 1.1, 1.5, 2, 2, 2, 2, 2, 2]):
            time.sleep(min(delay, max(0, until - time.monotonic())))
            for j, kind in enumerate(["definition", "references"]):
                seq = 2 + 2 * attempt + j
                params = (
                    args if not j else dict(args, context={"includeDeclaration": False})
                )
                send(id=seq, method="textDocument/" + kind, params=params)
                locations = wait(seq) or []
                for loc in [locations] if isinstance(locations, dict) else locations:
                    uri = urlparse(loc.get("uri") or loc["targetUri"])
                    if uri.scheme != "file" or uri.netloc:
                        continue
                    target = Path(unquote(uri.path)).resolve()
                    if not target.is_relative_to(root):
                        continue
                    region = loc.get("range") or loc["targetSelectionRange"]
                    hit = (
                        kind,
                        str(target.relative_to(root)),
                        region["start"]["line"] + 1,
                    )
                    if hit not in hits:
                        hits.append(hit)
            if hits:
                break
        return name, ("ok" if hits else "no result"), hits
    except (OSError, KeyError, EOFError, ValueError, queue.Empty):
        return name, ("partial" if hits else "unavailable"), hits
    finally:
        try:
            send(id=40, method="shutdown", params=None)
            send(method="exit", params=None)
            p.stdin.close()
            p.wait(timeout=0.45)
        except (OSError, subprocess.TimeoutExpired):
            if p.poll() is None:
                try:
                    os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            p.wait()
        # A server can exit before initialize or shutdown. Close its writer
        # here so Python's finalizer never prints a second broken-pipe error.
        try:
            p.stdin.close()
        except OSError:
            pass
        reader.join(timeout=0.2)
        p.stdout.close()
