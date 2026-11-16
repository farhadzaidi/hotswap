#!/usr/bin/env bash
# The contract check, inside its container: invented logins for Claude Code and Codex that point at the
# fake servers, then one line per assumption. Exits 1 when any check fails.
set -uo pipefail

export STATE=/tmp/contract
export ANTHROPIC_BASE_URL=http://127.0.0.1:8787
export CODEX_HOME="$HOME/.codex"
WAKE="[contract] A usage limit may have interrupted your last turn. Continue."
here=/contract
mkdir -p "$STATE" "$HOME/work" "$HOME/.claude" "$CODEX_HOME"
echo "a note" >"$HOME/work/note.txt"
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

# --- invented logins and settings -----------------------------------------------------------------------

expires=$((($(date +%s) + 30 * 86400) * 1000))
cat >"$HOME/.claude/.credentials.json" <<JSON
{"claudeAiOauth": {"accessToken": "sk-ant-oat01-contract", "refreshToken": "sk-ant-ort01-contract",
 "expiresAt": $expires, "scopes": ["user:inference", "user:profile", "user:sessions:claude_code"],
 "subscriptionType": "max"}}
JSON
chmod 600 "$HOME/.claude/.credentials.json"
# The usage-limit note is behind a server-side flag; with no network, Claude Code reads its cached value.
cat >"$HOME/.claude.json" <<JSON
{"hasCompletedOnboarding": true, "numStartups": 5,
 "oauthAccount": {"accountUuid": "11111111-1111-1111-1111-111111111111", "emailAddress": "tester@example.com",
  "organizationUuid": "22222222-2222-2222-2222-222222222222"},
 "projects": {"$HOME/work": {"hasTrustDialogAccepted": true, "allowedTools": []}},
 "cachedGrowthBookFeatures": {"tengu_lantern_wick_mode": "wrap-up"}}
JSON
cat >"$HOME/.claude/settings.json" <<JSON
{"hooks": {
 "StopFailure": [{"matcher": "rate_limit", "hooks": [{"type": "command",
   "command": "bash $here/record-hook.sh stop-failure", "asyncRewake": true, "timeout": 21600}]}],
 "Stop": [{"hooks": [{"type": "command", "command": "bash $here/record-hook.sh stop", "asyncRewake": true,
   "timeout": 21600}]}]}}
JSON

jwt_part() { printf '%s' "$1" | base64 -w0 | tr '+/' '-_' | tr -d '='; }
now=$(date +%s)
header="$(jwt_part '{"alg":"none","typ":"JWT"}')"
id_token="$header.$(jwt_part "{\"email\":\"tester@example.com\",\"exp\":$((now + 864000)),\"iat\":$now,\"sub\":\"user-contract\",\"https://api.openai.com/auth\":{\"chatgpt_plan_type\":\"plus\",\"chatgpt_user_id\":\"user-contract\",\"chatgpt_account_id\":\"account-contract\"}}").sig"
access_token="$header.$(jwt_part "{\"exp\":$((now + 864000)),\"iat\":$now,\"https://api.openai.com/auth\":{\"chatgpt_account_id\":\"account-contract\"}}").sig"
cat >"$CODEX_HOME/auth.json" <<JSON
{"auth_mode": "chatgpt", "OPENAI_API_KEY": null, "last_refresh": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
 "tokens": {"id_token": "$id_token", "access_token": "$access_token", "refresh_token": "cr-contract",
  "account_id": "account-contract"}}
JSON
chmod 600 "$CODEX_HOME/auth.json"
# The built-in provider first asks ChatGPT which backend serves the workspace; a provider of its own that
# uses the ChatGPT login skips that and sends turns straight to the fake.
cat >"$CODEX_HOME/config.toml" <<TOML
chatgpt_base_url = "http://127.0.0.1:8788/backend-api/"
cli_auth_credentials_store = "file"
check_for_update_on_startup = false
model_provider = "contract"

[model_providers.contract]
name = "contract"
base_url = "http://127.0.0.1:8788/backend-api/codex"
wire_api = "responses"
requires_openai_auth = true
TOML

node "$here/fake-anthropic.js" 8787 >"$STATE/fake-anthropic.out" 2>&1 &
node "$here/fake-chatgpt.js" 8788 >"$STATE/fake-chatgpt.out" 2>&1 &
sleep 1

echo "Claude Code $(claude --version 2>/dev/null | cut -d' ' -f1), $(codex --version 2>/dev/null)"

# --- Claude Code ----------------------------------------------------------------------------------------

fresh
claude_p "say hi"
check "Claude Code sends its OAuth login to ANTHROPIC_BASE_URL" \
    grep -qF '"url":"/v1/messages?beta=true","authorization":"Bearer sk-ant-oat01-"' "$STATE/anthropic.log"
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
transcript="$(python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['transcript_path'])" "$(recorded stop json)" 2>/dev/null)"
check "a turn in the grace window gets the usage-limit note: a meta user entry with a uuid and a timestamp" \
    python3 -c "
import json, sys
for line in open(sys.argv[1]):
    e = json.loads(line)
    c = e.get('message', {}).get('content')
    if e.get('type') == 'user' and e.get('isMeta') and isinstance(c, str) and c.startswith('[Usage limit reached') \
            and e.get('uuid') and e.get('timestamp'):
        sys.exit(0)
sys.exit(1)" "$transcript"
check "the usage-limit note carries usageLimitNote wrap_up" \
    python3 -c "
import json, sys
sys.exit(0 if any(json.loads(line).get('usageLimitNote') == 'wrap_up' for line in open(sys.argv[1])) else 1)" \
    "$transcript"

fresh
limit_headers rejected ""
echo status:429 >"$STATE/mode"
printf '2\n%s\n4\n' "$WAKE" >"$STATE/exit-stop-failure"
python3 "$here/interactive.py" "$WAKE"
woke=$?
check "an interactive session wakes when its StopFailure hook exits 2 (asyncRewake)" test "$woke" -eq 0
check "an interactive session's hooks get CLAUDE_CODE_ENTRYPOINT=cli" \
    grep -q '^CLAUDE_CODE_ENTRYPOINT=cli$' "$(recorded stop-failure env)"

# --- Codex ----------------------------------------------------------------------------------------------

fresh
codex_exec
check "Codex with a ChatGPT login sends its turns to the configured backend" \
    grep -q 'Hello from the fake ChatGPT' "$STATE/codex.out"

fresh
echo limit >"$STATE/codex-mode"
codex_exec
rollout="$(find "$CODEX_HOME/sessions" -name 'rollout-*.jsonl' -newer "$STATE/anthropic.log" | sort | tail -1)"
check "a Codex usage limit puts a token_count entry with a timestamp and payload.rate_limits.rate_limit_reached_type in the transcript" \
    python3 -c "
import json, sys
for line in open(sys.argv[1]):
    e = json.loads(line)
    p = e.get('payload') or {}
    if e.get('timestamp') and p.get('type') == 'token_count' \
            and (p.get('rate_limits') or {}).get('rate_limit_reached_type') is not None:
        sys.exit(0)
sys.exit(1)" "$rollout"
check "a Codex thread's rollout is sessions/<year>/<month>/<day>/rollout-<time>-<thread id>.jsonl" \
    python3 -c "
import re, sys
sys.exit(0 if re.search(r'/sessions/\d{4}/\d{2}/\d{2}/rollout-.+-[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\.jsonl$', sys.argv[1]) else 1)" \
    "$rollout"
echo ok >"$STATE/codex-mode"

check "codex queue takes --thread, --message, and --resume" \
    bash -c 'help="$(codex queue --help)" && grep -q -- --thread <<<"$help" && grep -q -- --message <<<"$help" && grep -q -- --resume <<<"$help"'

if [ "$failures" -gt 0 ]; then
    echo "$failures check(s) failed"
    exit 1
fi
echo "every check passed"
