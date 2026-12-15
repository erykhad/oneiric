#!/usr/bin/env bash
# PostToolUse hook: format the Rust file Claude just edited.
# Reads the hook JSON on stdin; needs no jq. Never blocks: formatting
# problems surface later through `just check` and the Stop hook.
input=$(cat)
file=$(printf '%s' "$input" | sed -n 's/.*"file_path"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)
file=${file//\\\\/\/}
case "$file" in
  *.rs) [ -f "$file" ] && rustfmt --edition 2024 "$file" >/dev/null 2>&1 ;;
esac
exit 0
