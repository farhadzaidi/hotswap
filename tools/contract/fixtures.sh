#!/usr/bin/env bash
# Both contract modes start with these invented logins, settings and trusted project.
set -euo pipefail
here=/contract
mkdir -p "$STATE" "$HOME/work" "$HOME/.claude" "$CODEX_HOME"
echo "a note" >"$HOME/work/note.txt"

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
