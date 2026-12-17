#!/usr/bin/env bash
# The contract check, inside its container: invented logins for Claude Code and Codex that point at the
# fake servers, then one line per assumption. Exits 1 when any check fails.
set -uo pipefail

export STATE=/tmp/contract
export ANTHROPIC_BASE_URL=http://127.0.0.1:8787
export CODEX_HOME="$HOME/.codex"
WAKE="[contract] A usage limit may have interrupted your last turn. Continue."
here=/contract
bash "$here/fixtures.sh" || exit 1
cd "$HOME/work" || exit 1

failures=0
check() {
    local name="$1"
    shift
    if "$@"; then
        echo "✓ $name"
    else
        echo "✗ $name"
        failures=$((failures + 1))
    fi
}

# Each check starts clean: no recorded hooks or requests, and the fake API answering normally.
fresh() {
    rm -rf "$STATE/hooks" "$STATE/bodies" "$STATE"/exit-* "$STATE/headers.json"
    : >"$STATE/anthropic.log"
    : >"$STATE/chatgpt.log"
    echo ok >"$STATE/mode"
}

# The newest recorded hook file for an event, with the extension given.
recorded() {
    find "$STATE/hooks" -name "*-$1.$2" 2>/dev/null | sort | tail -1
}

# Whether the JSON file $1 satisfies the Python expression $2 about `d`.
json_has() {
    [ -n "$1" ] && python3 -c "import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if ($2) else 1)" "$1"
}

sent_wake() {
    grep -rqF "$WAKE" "$STATE/bodies"
}

limit_headers() {
    local reset=$(($(date +%s) + 3600))
    cat >"$STATE/headers.json" <<JSON
{"anthropic-ratelimit-unified-status": "$1", "anthropic-ratelimit-unified-5h-status": "$1",
 "anthropic-ratelimit-unified-5h-utilization": "1.0", "anthropic-ratelimit-unified-5h-reset": "$reset",
 "anthropic-ratelimit-unified-reset": "$reset", "anthropic-ratelimit-unified-representative-claim": "five_hour",
 "anthropic-ratelimit-unified-overage-status": "rejected",
 "anthropic-ratelimit-unified-overage-disabled-reason": "org_level_disabled"$2}
JSON
}

claude_p() {
    timeout 90 claude -p "$1" >"$STATE/claude.out" 2>&1
}

codex_exec() {
    timeout 90 codex exec --skip-git-repo-check "say hi" >"$STATE/codex.out" 2>&1
}

# One thread through `codex app-server`; the thread it started is in $STATE/app-server.json.
codex_app_server() {
    timeout 120 python3 "$here/app-server.py" "$STATE/app-server.json"
}

sdk_session() {
    timeout 90 node "$here/sdk-session.mjs" "$@" >"$STATE/sdk.err" 2>&1
}

# Check both ends of a wake. A request alone can be a retry that failed or never reached the SDK.
sdk_wake() {
    local event="$1" mode="$2" after=""
    local -a args=()
    if [ "$event" = stop-failure ]; then after=recover; fi
    if [ "$mode" = stream ]; then args+=(--stream); fi
    printf '2\n%s\n2\n%s\n' "$WAKE" "$after" >"$STATE/exit-$event"
    sdk_session "say hi" "${args[@]}" || return 1
    grep -qx '2' "$(recorded "$event" exit)" || return 1
    grep -qx 'CLAUDE_CODE_ENTRYPOINT=sdk-ts' "$(recorded "$event" env)" || return 1
    python3 - "$STATE" "$WAKE" "$event" "$mode" <<'PYTHON'
import json, sys
from pathlib import Path

state, wake, event, mode = sys.argv[1:]
state = Path(state)


def rows(name):
    return [json.loads(line) for line in (state / name).read_text().splitlines()]


results = [m for m in rows("sdk.out") if m.get("type") == "result"]
errors = [m.get("is_error") for m in results]
expected = [event == "stop-failure", False] if mode == "stream" else [False]
if errors != expected:
    sys.exit(f"expected SDK result errors {expected}, got {errors}")
sessions = {result.get("session_id") for result in results}
if len(sessions) != 1 or not all(sessions):
    sys.exit("expected all SDK results to name the same session")

# Count the message requests themselves, excluding diagnostics and token estimates.
requests = [r for r in rows("anthropic.log") if r["url"].split("?")[0] == "/v1/messages"]
if not requests or not all(r["authenticated"] for r in requests):
    sys.exit("missing SDK requests or login")
bodies = [state / "bodies" / f"{r['n']:04d}.json" for r in requests]
wakes = sum(wake in json.dumps(json.loads(body.read_text())["messages"]) for body in bodies)
if wakes != len(expected) - 1:
    sys.exit(f"SDK result errors {errors}, requests carrying the wake {wakes}")
PYTHON
}

# The transcript path a recorded hook's input gives.
transcript_of() {
    python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['transcript_path'])" "$1" 2>/dev/null
}

# Whether the transcript $1 has the usage-limit note hotswap reads: a meta user entry with a uuid and a
# timestamp, whose content starts with "[Usage limit reached".
has_limit_note() {
    [ -n "$1" ] && python3 -c "
import json, sys
for line in open(sys.argv[1]):
    e = json.loads(line)
    c = e.get('message', {}).get('content')
    if e.get('type') == 'user' and e.get('isMeta') and isinstance(c, str) and c.startswith('[Usage limit reached') \
            and e.get('uuid') and e.get('timestamp'):
        sys.exit(0)
sys.exit(1)" "$1"
}

has_wrap_up_tag() {
    [ -n "$1" ] && python3 -c "
import json, sys
sys.exit(0 if any(json.loads(line).get('usageLimitNote') == 'wrap_up' for line in open(sys.argv[1])) else 1)" "$1"
}

tagged_limit_note() {
    has_limit_note "$1" && has_wrap_up_tag "$1"
}

# The newest rollout written since the check started (`fresh` rewrites anthropic.log).
newest_rollout() {
    find "$CODEX_HOME/sessions" -name 'rollout-*.jsonl' -newer "$STATE/anthropic.log" 2>/dev/null | sort | tail -1
}

# Whether the rollout $1 has a limit marker as hotswap reads one: a whole entry with a timestamp, whose
# payload is a token_count with payload.rate_limits.rate_limit_reached_type set to $2.
has_limit_marker() {
    [ -n "$1" ] && python3 -c "
import json, sys
for line in open(sys.argv[1]):
    e = json.loads(line)
    p = e.get('payload') or {}
    if e.get('timestamp') and p.get('type') == 'token_count' \
            and (p.get('rate_limits') or {}).get('rate_limit_reached_type') == sys.argv[2]:
        sys.exit(0)
sys.exit(1)" "$1" "$2"
}

# Whether the rollout $1 is sessions/<year>/<month>/<day>/rollout-<time>-<thread id>[_<anything>].jsonl, with a
# UUID for the thread ID that equals the first entry's session_meta payload.id, and $2 when it's given.
named_for_its_thread() {
    [ -n "$1" ] && python3 -c "
import json, re, sys
uuid = r'[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}'
m = re.search(r'/sessions/\d{4}/\d{2}/\d{2}/rollout-[^_/]+-(' + uuid + r')(?:_[^/]*)?\.jsonl$', sys.argv[1])
with open(sys.argv[1]) as f:
    first = json.loads(f.readline())
meta = first.get('payload', {}).get('id') if first.get('type') == 'session_meta' else None
sys.exit(0 if m and m.group(1) == meta and sys.argv[2] in ('', meta) else 1)" "$1" "${2:-}"
}

# The field $1 of the thread the app server started.
app_thread() {
    python3 -c "import json,sys; print((json.load(open(sys.argv[1]))['thread'] or {}).get(sys.argv[2]) or '')" \
        "$STATE/app-server.json" "$1" 2>/dev/null
}

node "$here/fake-anthropic.js" 8787 >"$STATE/fake-anthropic.out" 2>&1 &
node "$here/fake-chatgpt.js" 8788 >"$STATE/fake-chatgpt.out" 2>&1 &
sleep 1

sdk_package="$SDK_HOME/node_modules/@anthropic-ai/claude-agent-sdk"
sdk_version="$(node -p "require('$sdk_package/package.json').version" 2>/dev/null)"
echo "Claude Code $(claude --version 2>/dev/null | cut -d' ' -f1), $(codex --version 2>/dev/null)," \
    "Claude Agent SDK $sdk_version"

# --- Claude Code ----------------------------------------------------------------------------------------

fresh
claude_p "say hi"
check "Claude Code sends its OAuth login to ANTHROPIC_BASE_URL" \
    grep -qF '"url":"/v1/messages?beta=true","authenticated":true' "$STATE/anthropic.log"
check "the Stop hook's input has session_id, transcript_path, and cwd" \
    json_has "$(recorded stop json)" "all(d.get(k) for k in ('session_id', 'transcript_path', 'cwd'))"
check "a headless session's hooks get CLAUDE_CODE_ENTRYPOINT=sdk-cli and CLAUDE_PID" \
    grep -qzE 'CLAUDE_CODE_ENTRYPOINT=sdk-cli.CLAUDE_PID=[0-9]+' "$(recorded stop env)"

fresh
printf '2\n%s\n0\n' "$WAKE" >"$STATE/exit-stop"
claude_p "say hi"
check "a headless session continues when its Stop hook exits 2" sent_wake

fresh
limit_headers rejected ""
echo status:429 >"$STATE/mode"
claude_p "say hi"
check "a usage-limit 429 runs StopFailure with error rate_limit" \
    json_has "$(recorded stop-failure json)" "d.get('error') == 'rate_limit'"

fresh
limit_headers allowed ', "anthropic-ratelimit-unified-grace-5h-utilization": "0.5"'
echo tool >"$STATE/mode"
claude_p "read note.txt"
transcript="$(transcript_of "$(recorded stop json)")"
check "a turn in the grace window gets the usage-limit note: a meta user entry with a uuid and a timestamp" \
    has_limit_note "$transcript"
check "the usage-limit note carries usageLimitNote wrap_up" has_wrap_up_tag "$transcript"

fresh
limit_headers rejected ""
echo status:429 >"$STATE/mode"
printf '2\n%s\n4\n' "$WAKE" >"$STATE/exit-stop-failure"
python3 "$here/interactive.py" "$WAKE"
woke=$?
check "an interactive session wakes when its StopFailure hook exits 2 (asyncRewake)" test "$woke" -eq 0
check "an interactive session's hooks get CLAUDE_CODE_ENTRYPOINT=cli" \
    grep -q '^CLAUDE_CODE_ENTRYPOINT=cli$' "$(recorded stop-failure env)"

# --- Claude Agent SDK -----------------------------------------------------------------------------------

fresh
sdk_session "say hi"
check "an Agent SDK session sends its OAuth login to ANTHROPIC_BASE_URL" \
    grep -qF '"url":"/v1/messages?beta=true","authenticated":true' "$STATE/anthropic.log"
check "an Agent SDK session runs the user's Stop hook, whose input has session_id, transcript_path, and cwd" \
    json_has "$(recorded stop json)" "all(d.get(k) for k in ('session_id', 'transcript_path', 'cwd'))"
check "an Agent SDK session's transcript is ~/.claude/projects/<folder>/<session id>.jsonl" \
    json_has "$(recorded stop json)" "__import__('re').fullmatch(r'$HOME/\.claude/projects/[^/]+/' + d['session_id'] + r'\.jsonl', d['transcript_path']) and __import__('os').path.isfile(d['transcript_path'])"
entrypoint="$(sed -n 's/^CLAUDE_CODE_ENTRYPOINT=//p' "$(recorded stop env)" 2>/dev/null)"
check "an Agent SDK session's hooks get CLAUDE_CODE_ENTRYPOINT=sdk-ts (got ${entrypoint:-none})" \
    test "$entrypoint" = sdk-ts
check "an Agent SDK session's hooks get CLAUDE_PID" grep -qE '^CLAUDE_PID=[0-9]+$' "$(recorded stop env)"

fresh
check "single-prompt SDK limitation confirmed: delayed Stop feedback does not continue the session" sdk_wake stop single

fresh
check "an open SDK stream continues exactly once when Stop exits 2" sdk_wake stop stream

fresh
limit_headers rejected ""
echo status:429 >"$STATE/mode"
check "an open SDK stream recovers once after a usage limit when StopFailure exits 2" \
    sdk_wake stop-failure stream

fresh
limit_headers rejected ""
echo status:429 >"$STATE/mode"
sdk_session "say hi"
check "a usage-limit 429 in an Agent SDK session runs StopFailure with error rate_limit" \
    json_has "$(recorded stop-failure json)" "d.get('error') == 'rate_limit'"

fresh
limit_headers allowed ', "anthropic-ratelimit-unified-grace-5h-utilization": "0.5"'
echo tool >"$STATE/mode"
sdk_session "read note.txt"
transcript="$(transcript_of "$(recorded stop json)")"
check "an Agent SDK turn in the grace window gets the usage-limit note, tagged usageLimitNote wrap_up" \
    tagged_limit_note "$transcript"

# --- Codex ----------------------------------------------------------------------------------------------

fresh
codex_exec
check "Codex with a ChatGPT login sends its turns to the configured backend" \
    grep -q 'Hello from the fake ChatGPT' "$STATE/codex.out"

fresh
echo limit >"$STATE/codex-mode"
codex_exec
rollout="$(newest_rollout)"
check "a codex exec usage limit puts a token_count entry with a timestamp and payload.rate_limits.rate_limit_reached_type in the transcript" \
    has_limit_marker "$rollout" rate_limit_reached
check "a codex exec thread's rollout is sessions/<year>/<month>/<day>/rollout-<time>-<thread id>[_<anything>].jsonl, and the thread ID is its session_meta payload.id" \
    named_for_its_thread "$rollout"
echo ok >"$STATE/codex-mode"

fresh
codex_app_server
check "codex app-server starts a thread and runs a turn against the configured backend" \
    grep -q '"turn": "completed"' "$STATE/app-server.json"

fresh
echo limit >"$STATE/codex-mode"
codex_app_server
rollout="$(newest_rollout)"
check "an app server turn at a usage limit writes a limit marker with rate_limit_reached to its rollout" \
    has_limit_marker "$rollout" rate_limit_reached
check "an app server thread's rollout is sessions/<year>/<month>/<day>/rollout-<time>-<thread id>[_<anything>].jsonl, and the thread ID is its session_meta payload.id and the one thread/start gave" \
    named_for_its_thread "$rollout" "$(app_thread id)"

fresh
echo credits >"$STATE/codex-mode"
codex_app_server
check "an app server turn refused for spent workspace credits writes a limit marker with workspace_member_credits_depleted" \
    has_limit_marker "$(newest_rollout)" workspace_member_credits_depleted
echo ok >"$STATE/codex-mode"

check "codex queue takes --thread, --message, and --resume" \
    bash -c 'help="$(codex queue --help)" && grep -q -- --thread <<<"$help" && grep -q -- --message <<<"$help" && grep -q -- --resume <<<"$help"'

if [ "$failures" -gt 0 ]; then
    echo "$failures check(s) failed"
    exit 1
fi
echo "every check passed"
