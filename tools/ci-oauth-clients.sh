#!/usr/bin/env bash
# Hands the build's OAuth clients to the compile steps that follow, as
# PIUMA_OAUTH_CLIENTS in GITHUB_ENV. CLIENTS holds the entries as
# CONTRIBUTING.md > "Giving a build its clients" describes them, separated
# by ";" or new lines; nothing is set when it is empty. Prints only which
# keys are there, never their values.
set -euo pipefail

trim() {
  local s=$1
  s="${s#"${s%%[![:space:]]*}"}"
  printf '%s' "${s%"${s##*[![:space:]]}"}"
}

entries=$(printf '%s' "${CLIENTS:-}" | tr -d '\r' | tr '\n' ';')
clean=""
keys=""
while [ -n "$entries" ]; do
  entry=$(trim "${entries%%;*}")
  case "$entries" in *";"*) entries=${entries#*;} ;; *) entries="" ;; esac
  [ -n "$entry" ] || continue
  key=$(trim "${entry%%=*}")
  value=$(trim "${entry#*=}")
  if ! [[ "$entry" == *=* && -n "$value" && "$key" =~ ^(microsoft|google)(\.(secret|tenant|android|ios|macos))?$ ]]; then
    echo "::error::PIUMA_OAUTH_CLIENTS has an entry that is not <provider>=<value> (see CONTRIBUTING.md)."
    exit 1
  fi
  clean="$clean${clean:+;}$key=$value"
  keys="$keys $key"
done
[ -n "$clean" ] || { echo "No OAuth clients: people enter their own."; exit 0; }

printf 'PIUMA_OAUTH_CLIENTS=%s\n' "$clean" >> "$GITHUB_ENV"
echo "OAuth clients:$keys"
