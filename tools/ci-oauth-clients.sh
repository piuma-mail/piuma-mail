#!/usr/bin/env bash
# Hands the build's OAuth clients to the compile steps that follow, as
# PIUMA_OAUTH_CLIENTS in GITHUB_ENV. CLIENTS holds the entries as
# CONTRIBUTING.md > "Giving a build its clients" describes them, separated
# by ";" or new lines; nothing is set when it is empty. Prints only which
# keys are there, never their values.
set -euo pipefail

entries=$(printf '%s' "${CLIENTS:-}" | tr -d '\r' | tr '\n' ';')
[ -n "${entries//[; ]/}" ] || { echo "No OAuth clients: people enter their own."; exit 0; }

keys=""
IFS=';' read -ra list <<< "$entries"
for entry in "${list[@]}"; do
  [ -n "${entry// /}" ] || continue
  key=$(printf '%s' "${entry%%=*}" | tr -d ' ')
  if ! [[ "$entry" == *=* && "$key" =~ ^(microsoft|google)(\.(secret|tenant|android|ios|macos))?$ ]]; then
    echo "::error::PIUMA_OAUTH_CLIENTS has an entry that is not <provider>=<value> (see CONTRIBUTING.md)."
    exit 1
  fi
  keys="$keys $key"
done
echo "PIUMA_OAUTH_CLIENTS=$entries" >> "$GITHUB_ENV"
echo "OAuth clients:$keys"
