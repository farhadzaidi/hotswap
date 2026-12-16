"""One Codex thread through `codex app-server`, the JSON-RPC server that apps embed, over standard input
and output. It starts a thread, sends one turn, and waits for the turn to end. It writes the thread as
the server described it, with how the turn ended, to the JSON file given, and exits 1 when the turn
never ended.

usage: app-server.py <out.json>
"""
import itertools
import json
import os
import select
import subprocess
import sys
import time

out = sys.argv[1]
work = os.path.join(os.environ["HOME"], "work")
server = subprocess.Popen(["codex", "app-server"], cwd=work, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=open(os.path.join(os.environ["STATE"], "app-server.err"), "wb"))
pending = b""
notifications = []


def send(message):
    server.stdin.write(json.dumps(message).encode() + b"\n")
    server.stdin.flush()


def messages(seconds):
    """Each message the server sends in the next few seconds, as it arrives."""
    global pending
    end = time.time() + seconds
    while time.time() < end:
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


def call(id, method, params):
    """The result of one request. Notifications that arrive meanwhile are kept."""
    send({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    for message in messages(30):
        if message.get("id") == id and "method" not in message:
            if "error" in message:
                raise SystemExit(f"{method} failed: {message['error']}")
            return message["result"]
        notifications.append(message)
    raise SystemExit(f"{method} got no answer")


result = {"thread": None, "turn": None, "errors": []}
try:
    call(1, "initialize", {"clientInfo": {"name": "contract", "title": None, "version": "1.0.0"},
                           "capabilities": {"experimentalApi": False, "requestAttestation": False}})
    send({"jsonrpc": "2.0", "method": "initialized"})
    thread = call(2, "thread/start", {"cwd": work})["thread"]
    result["thread"] = {"id": thread.get("id"), "path": thread.get("path")}
    call(3, "turn/start", {"threadId": thread["id"],
                           "input": [{"type": "text", "text": "say hi", "text_elements": []}]})
    for message in itertools.chain(notifications, messages(60)):
        method = message.get("method")
        if method == "error":
            result["errors"].append(message.get("params"))
        if method == "turn/completed":
            result["turn"] = (message.get("params") or {}).get("turn", {}).get("status")
            break
finally:
    with open(out, "w") as f:
        json.dump(result, f)
    server.terminate()
    try:
        server.wait(5)
    except subprocess.TimeoutExpired:
        server.kill()
sys.exit(0 if result["turn"] else 1)
