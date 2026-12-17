#!/usr/bin/env bash
# The hook every check installs: it keeps the hook's input and the variables hotswap reads in
# $STATE/hooks. When $STATE/exit-<event> exists, it waits the seconds on its third line, writes its second
# line to standard error, and exits with the code on its first line, once. An optional fourth line
# of 'recover' lifts the fake usage limit just before the hook answers.
event="$1"
dir="$STATE/hooks"
mkdir -p "$dir"
name="$dir/$(date +%s%N)-$event"
cat >"$name.json"
printf 'CLAUDE_CODE_ENTRYPOINT=%s\nCLAUDE_PID=%s\n' "${CLAUDE_CODE_ENTRYPOINT:-}" "${CLAUDE_PID:-}" >"$name.env"
answer="$STATE/exit-$event"
if [ -f "$answer" ]; then
    code="$(sed -n 1p "$answer")"
    message="$(sed -n 2p "$answer")"
    delay="$(sed -n 3p "$answer")"
    after="$(sed -n 4p "$answer")"
    rm -f "$answer"
    sleep "${delay:-0}"
    if [ "$after" = recover ]; then
        rm -f "$STATE/headers.json"
        echo ok >"$STATE/mode"
    fi
    echo "$message" >&2
    echo "$code" >"$name.exit"
    exit "$code"
fi
exit 0
