#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "Usage: bash scripts/generate-app-token.sh /secure/path/app-token" >&2
  exit 2
fi

umask 077
set -o noclobber
openssl rand -hex 6 > "$1"
echo "Token written to $1. Store it securely and configure the same token in GitHub and the app."
