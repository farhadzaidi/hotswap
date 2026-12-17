"""Drive a Codex app server over standard input and output.

app-server.py <out.json> runs one turn. In a mixed check, --write approves a Stop hook,
runs a turn and hits a limit on a second one. --resume <out.json> resumes by ID in a new server.
--reject <out.json> checks that a server refuses an unreadable history.
"""
import argparse
import itertools
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import time

parser = argparse.ArgumentParser()
parser.add_argument("out", type=Path)
parser.add_argument("--binary", default="codex")
parser.add_argument("--failure", choices=("limit", "credits"), default="limit")
mode = parser.add_mutually_exclusive_group()
mode.add_argument("--write", action="store_true")
mode.add_argument("--resume", type=Path)
mode.add_argument("--reject", type=Path)
args = parser.parse_args()
work = os.path.join(os.environ["HOME"], "work")
state = Path(os.environ["STATE"])
server = subprocess.Popen([args.binary, "app-server"], cwd=work, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=(state / "app-server.err").open("wb"))
pending = b""
notifications = []


def send(message):
    server.stdin.write(json.dumps(message).encode() + b"\n")
    server.stdin.flush()


def messages(seconds):
    """Each message the server sends in the next few seconds, as it arrives."""
    global pending
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        while b"\n" in pending:
            line, pending = pending.split(b"\n", 1)
            if line.strip():
                yield json.loads(line)
        ready, _, _ = select.select([server.stdout], [], [], 0.2)
        if ready:
            chunk = os.read(server.stdout.fileno(), 65536)
            if not chunk:
                return
            pending += chunk


def call(id, method, params, *, expect_error=False):
    """The result of one request. Notifications that arrive meanwhile are kept."""
    send({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    for message in messages(30):
        if message.get("id") == id and "method" not in message:
            if expect_error:
                if "error" not in message:
                    raise SystemExit(f"{method} accepted unreadable history")
                return
            if "error" in message:
                raise SystemExit(f"{method} failed")
            return message["result"]
        notifications.append(message)
    raise SystemExit(f"{method} got no answer")


def check_approval():
    """Only the writer can approve. Codex computes and stores the hash itself."""
    hooks = call(10, "hooks/list", {"cwds": [work]})["data"][0]["hooks"]
    key = os.path.join(os.environ["CODEX_HOME"], "hooks.json") + ":stop:0:0"
    if len(hooks) != 1 or hooks[0]["key"] != key:
        raise SystemExit("missing Stop hook")
    hook = hooks[0]
    if args.write:
        if hook["trustStatus"] != "untrusted" or not hook["currentHash"]:
            raise SystemExit("expected an unapproved Stop hook")
        call(11, "config/value/write", {"keyPath": "hooks.state", "mergeStrategy": "replace",
                                       "value": {key: {"trusted_hash": hook["currentHash"]}}})
        hook = call(12, "hooks/list", {"cwds": [work]})["data"][0]["hooks"][0]
    if hook["trustStatus"] != "trusted":
        raise SystemExit("Codex did not trust the saved approval")


def run_turn(id, thread_id):
    notifications.clear()
    turn_id = call(id, "turn/start", {"threadId": thread_id,
                                      "input": [{"type": "text", "text": "say hi", "text_elements": []}]})["turn"]["id"]
    for message in itertools.chain(notifications, messages(60)):
        method = message.get("method")
        if method == "error":
            result["errors"].append(message.get("params"))
        if method == "turn/completed":
            params = message["params"]
            if params["threadId"] == thread_id and params["turn"]["id"] == turn_id:
                return turn_id, params["turn"]["status"]
    raise SystemExit("no matching turn/completed")


result = {"thread": None, "turn": None, "errors": []}
try:
    name = "contract_reader" if args.resume or args.reject else "contract"
    call(1, "initialize", {"clientInfo": {"name": name, "title": None, "version": "1.0.0"},
                           "capabilities": {"experimentalApi": False, "requestAttestation": False}})
    send({"jsonrpc": "2.0", "method": "initialized"})
    if args.reject:
        thread_id = json.loads(args.reject.read_text())["thread"]["id"]
        call(2, "thread/resume", {"threadId": thread_id}, expect_error=True)
        sys.exit(0)
    if args.write or args.resume:
        check_approval()
    if args.resume:
        prior = json.loads(args.resume.read_text())
        thread_id = prior["thread"]["id"]
        if not any(t["id"] == thread_id for t in call(13, "thread/list", {})["data"]):
            raise SystemExit("thread/list lost the original thread")
        # A host deciding whether to reopen a stalled turn has no live session yet.
        saved = call(14, "thread/read", {"threadId": thread_id})["thread"]
        page = call(15, "thread/turns/list", {"threadId": thread_id, "limit": 1,
                                             "sortDirection": "desc", "itemsView": "summary"})
        if saved.get("id") != thread_id or saved.get("cwd") != work or len(page["data"]) != 1:
            raise SystemExit("could not identify the saved conversation and its latest turn")
        if (saved.get("status") or {}).get("type") not in ("idle", "notLoaded"):
            raise SystemExit("saved thread is not safe to reopen after a limit")
        last = page["data"][0]
        if (last["id"] != prior["limit_id"] or last["status"] != "failed"
                or (last.get("error") or {}).get("codexErrorInfo") != "usageLimitExceeded"):
            raise SystemExit("lost the failed turn or its usage-limit status on restart")
        thread = call(2, "thread/resume", {"threadId": thread_id})["thread"]
        if thread["id"] != thread_id or [t["id"] for t in thread["turns"]] != [prior["turn_id"], prior["limit_id"]]:
            raise SystemExit("thread/resume lost the original turns")
    else:
        thread = call(2, "thread/start", {"cwd": work})["thread"]
    result["thread"] = {"id": thread["id"], "path": thread.get("path")}
    result["turn_id"], result["turn"] = run_turn(3, thread["id"])
    if args.write:
        (state / "codex-mode").write_text(args.failure)
        result["limit_id"], status = run_turn(4, thread["id"])
        if status != "failed":
            raise SystemExit("expected a failed turn at the limit")
except SystemExit as error:
    if error.code:
        result["failure"] = str(error)
    raise
finally:
    if args.write:
        (state / "codex-mode").write_text("ok")
    args.out.write_text(json.dumps(result))
    server.terminate()
    try:
        server.wait(5)
    except subprocess.TimeoutExpired:
        server.kill()
        server.wait()
sys.exit(0 if result["turn"] else 1)
