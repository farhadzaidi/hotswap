"""Check both directions of a shared-home upgrade inside the offline contract container."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time
import tomllib

HERE = Path("/contract")
INSTALLS = (Path("/usr/local/bin"), Path("/other/bin"))


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(*command, env, stdin=None, include_stderr=False):
    # Keep CLI diagnostics and model output out of the test report.
    process = subprocess.run(command, env=env, cwd=env["HOME"] / "work", capture_output=True, text=True,
                             input=stdin, timeout=180)
    if process.returncode:
        if command[1] == HERE / "app-server.py" and command[2].is_file():
            problem = json.loads(command[2].read_text()).get("failure")
            if problem:
                raise RuntimeError(problem)
        raise RuntimeError(f"{Path(command[0]).name} {Path(command[1]).name} exited {process.returncode}")
    return process.stdout + process.stderr if include_stderr else process.stdout


def lines(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


@contextmanager
def fake(env, name, port):
    with subprocess.Popen(["node", HERE / name, str(port)], env=env, stderr=subprocess.DEVNULL) as server:
        try:
            deadline = time.monotonic() + 10
            while True:
                require(server.poll() is None and time.monotonic() < deadline, "fake server failed to start")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1):
                        break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            yield
        finally:
            server.terminate()


def claude(env, writer, reader):
    state = env["STATE"]
    login = env["HOME"] / ".claude/.credentials.json"
    original = json.loads(login.read_text())["claudeAiOauth"]
    first, second = "contract-first", "contract-second"
    with fake(env, "fake-anthropic.js", 8787):
        for index, binary in enumerate((writer, reader)):
            require(json.loads(run(binary, "auth", "status", env=env))["loggedIn"], "OAuth login unreadable")
            prompt = [first] if not index else ["--resume", session, second]
            run(binary, "-p", *prompt, env=env)
            hooks = sorted((state / "hooks").glob("*-stop.json"))
            require(len(hooks) == index + 1, "expected one Stop hook per turn")
            hook = json.loads(hooks[-1].read_text())
            if not index:
                session = hook["session_id"]
                transcript = Path(hook["transcript_path"])
            require(hook["session_id"] == session and Path(hook["transcript_path"]) == transcript,
                    "resume changed the session or transcript")
            required = (first,) if not index else (first, second)
            require(all(text in transcript.read_text() for text in required), "missing transcript history")
            requests = [r for r in lines(state / "anthropic.log") if r["url"].startswith("/v1/messages?")]
            require(any(r["authenticated"] and all(text in (state / f"bodies/{r['n']:04}.json").read_text()
                                                   for text in required) for r in requests),
                    "fake did not receive the OAuth login with the expected history")
    require(json.loads(login.read_text())["claudeAiOauth"] == original, "OAuth login changed")


def rollout(home, thread_id, turns, marker):
    """Check the same turn IDs and limit marker that a rollout watcher would see."""
    paths = list((home / "sessions").rglob("rollout-*"))
    require(len(paths) == 1 and re.fullmatch(r"rollout-.+-" + re.escape(thread_id) + r"(?:_.*)?\.jsonl", paths[0].name),
            "missing, extra or unsupported rollout")
    entries = lines(paths[0])
    metadata = [item["payload"] for item in entries if item["type"] == "session_meta"]
    require(len(metadata) == 1 and metadata[0]["id"] == thread_id and metadata[0]["originator"] == "contract",
            "rollout lost or changed the thread's original creator")
    events = []
    for entry in entries:
        payload = entry.get("payload") or {}
        if payload.get("type") == "task_started":
            events.append(payload["turn_id"])
        if payload.get("type") == "token_count" and (payload.get("rate_limits") or {}).get("rate_limit_reached_type"):
            require(entry.get("timestamp"), "limit has no timestamp")
            events.append(payload["rate_limits"]["rate_limit_reached_type"])
    require(len(set(turns)) == len(turns), "reused turn ID")
    require(events == [*turns[:2], marker, *turns[2:]], "turn IDs or limit order changed")
    return paths[0]


def codex(env, writer, reader, failure):
    state, home = env["STATE"], env["CODEX_HOME"]
    marker = {"limit": "rate_limit_reached", "credits": "workspace_member_credits_depleted"}[failure]
    original = json.loads((home / "auth.json").read_text())["tokens"]
    command = {"type": "command", "command": "bash /contract/record-hook.sh codex", "timeout": 60}
    (home / "hooks.json").write_text(json.dumps({"hooks": {"Stop": [{"hooks": [command]}]}}))
    prior = state / "writer.json"
    turns = []
    hook_key = f"{home}/hooks.json:stop:0:0"
    with fake(env, "fake-chatgpt.js", 8788):
        for index, binary in enumerate((writer, reader)):
            out = prior if not index else state / "reader.json"
            mode = ["--write", "--failure", failure] if not index else ["--resume", prior]
            run("python3", HERE / "app-server.py", out, "--binary", binary, *mode, env=env)
            result = json.loads(out.read_text())
            require(result["turn"] == "completed", "no successful turn")
            config = tomllib.loads((home / "config.toml").read_text())
            approval = config["hooks"]["state"][hook_key]["trusted_hash"]
            if not index:
                original_hash = approval
                thread_id = result["thread"]["id"]
                turns.extend([result["turn_id"], result["limit_id"]])
            else:
                turns.append(result["turn_id"])
            require(approval and approval == original_hash, "changed or missing approval in config.toml")
            require(any(home.glob("state_*.sqlite")), "missing state database")
            path = rollout(home, thread_id, turns, marker)
            hooks = [json.loads(file.read_text()) for file in sorted((state / "hooks").glob("*-codex.json"))]
            require([(h["session_id"], h["turn_id"]) for h in hooks] == [(thread_id, t) for t in turns[::2]],
                    "approved Stop hook missing, duplicated or run at a limit")
            responses = [r for r in lines(state / "chatgpt.log") if r["url"].endswith("/codex/responses")]
            require([r["mode"] for r in responses] == ["ok", failure, "ok"][:len(turns)]
                    and all(r["authenticated"] for r in responses), "wrong login or unexpected backend requests")

        # A stale index must not turn a missing or unreadable rollout into a new conversation.
        path.rename(state / "saved-rollout")
        for contents in (None, b'{"type":"future_session","payload":{}}\n'):
            if contents:
                path.write_bytes(contents)
            run("python3", HERE / "app-server.py", state / "rejected.json", "--binary", reader, "--reject", prior, env=env)
            require((path.read_bytes() if path.exists() else None) == contents, "resume rewrote unreadable history")
    require(json.loads((home / "auth.json").read_text())["tokens"] == original, "ChatGPT login changed")

    # The interactive OAuth flow requires a real service. Also exercise Codex's own offline login writer.
    key_home = env["HOME"] / "api-key"
    key_home.mkdir()
    (key_home / "config.toml").write_text('cli_auth_credentials_store = "file"\n')
    key_env = dict(env, CODEX_HOME=key_home)
    run(writer, "login", "--with-api-key", env=key_env, stdin="sk-contract\n")
    status = run(reader, "login", "status", env=key_env, include_stderr=True)
    require("api key" in status.lower(), "reader did not recognize the API key")
    require(json.loads((key_home / "auth.json").read_text())["OPENAI_API_KEY"] == "sk-contract", "API key lost")


@contextmanager
def clean_home():
    with tempfile.TemporaryDirectory() as directory:
        home = Path(directory)
        (home / "work").mkdir()
        yield dict(os.environ, HOME=home, CODEX_HOME=home / ".codex", STATE=home / "state",
                   ANTHROPIC_BASE_URL="http://127.0.0.1:8787")


def case(app, writer, reader):
    # Even a version probe can initialize the home. Keep the reader out until the writer has finished.
    with clean_home() as env:
        versions = [run(path, "--version", env=env).strip() for path in (writer, reader)]
        print(f"{app} on {sys.platform} {os.uname().machine}  {versions[0]} → {versions[1]}", flush=True)
        require(all(versions) and versions[0] != versions[1], "expected distinct installed versions")
    cases = ("limit", "credits") if app == "codex" else (None,)
    for failure in cases:
        with clean_home() as env:
            run("bash", HERE / "fixtures.sh", env=env)
            if failure:
                print(f"  checking {failure} across restart", flush=True)
                codex(env, writer, reader, failure)
            else:
                claude(env, writer, reader)


parser = argparse.ArgumentParser()
parser.add_argument("apps", nargs="+", choices=("claude", "codex"))
args = parser.parse_args()
require({name for _, name in socket.if_nameindex()} == {"lo"}, "use the offline contract container")
failed = False
for app in args.apps:
    for writer, reader in (INSTALLS, INSTALLS[::-1]):
        try:
            case(app, writer / app, reader / app)
            print(f"✓ {app} shared login, hooks and history")
        except (OSError, RuntimeError, subprocess.SubprocessError, ValueError, KeyError) as error:
            reason = str(error) if isinstance(error, RuntimeError) else type(error).__name__
            print(f"✗ {app} {writer} → {reader} failed ({reason})", flush=True)
            failed = True
sys.exit(int(failed))
