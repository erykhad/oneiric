#!/usr/bin/env bash
# Stop hook: before Claude finishes, require clippy to pass if Rust changed.
# Exit code 2 sends Claude back to work with stderr as the reason.
input=$(cat)
# If this stop was itself caused by this hook, let it through (avoids loops).
if printf '%s' "$input" | grep -q '"stop_hook_active"[[:space:]]*:[[:space:]]*true'; then
  exit 0
fi
cd "${CLAUDE_PROJECT_DIR:-.}" || exit 0
changed=$( { git diff --name-only HEAD 2>/dev/null; git ls-files --others --exclude-standard 2>/dev/null; } | grep -E '\.rs$|Cargo\.toml$' )
[ -z "$changed" ] && exit 0
if ! output=$(cargo clippy --workspace --all-targets --message-format=short -- -D warnings 2>&1); then
  details=$(printf '%s' "$output" | grep -E ': (error|warning)' | head -n 40)
  [ -z "$details" ] && details=$(printf '%s' "$output" | tail -n 40)
  printf 'clippy failed; fix these before finishing:\n%s\n' "$details" >&2
  exit 2
fi
exit 0
