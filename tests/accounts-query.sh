#!/bin/sh
set -eu
a="$ROOT/.gemini/antigravity-cli"
profiles="$ROOT/Library/Application Support/Seren/profiles"
active=$(cat "$ROOT/server")
profile=A
if [ "$HOME" != "$ROOT" ]; then
  profile=$(basename "$HOME")
fi
case "$*" in
 "login --status")
  if [ -f "$ROOT/out-$profile" ]; then
    echo "Error: not signed in; run 'agy login' to sign in" >&2
    exit 1
  fi
  if [ -f "$ROOT/user-$profile" ]; then
    email=$(cat "$ROOT/user-$profile")
  else
    email="user-${profile}@example.org"
  fi
  if [ -f "$ROOT/drifted-$profile" ]; then
    email="other-${profile}@example.org"
  fi
  echo "Signed in as $email (Google OAuth)." ;;
 "login")
  if [ -f "$ROOT/login-email-$profile" ]; then
    cat "$ROOT/login-email-$profile" > "$ROOT/user-$profile"
  else
    echo "user-${profile}@example.org" > "$ROOT/user-$profile"
  fi
  rm -f "$ROOT/out-$profile"
  exit 0 ;;
 "models")
  if [ -f "$ROOT/slow-models" ]; then sleep 0.2; fi
  if [ -f "$ROOT/fail-models-$profile" ]; then exit 9; fi
  if [ -f "$ROOT/empty-models-$profile" ]; then
    echo "Fetching available models..."
    exit 0
  fi
  if [ -f "$ROOT/drift-after-models-$profile" ]; then
    touch "$ROOT/drifted-$profile"
  fi
  echo "Fetching available models..."
  printf 'gemini-4-neon-medium\tGemini Neon (Medium)\n'
  printf 'gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n' ;;
 "usage --json")
  if [ -f "$ROOT/fail-quota-$profile" ]; then exit 9; fi
  printf '{"status":"SUCCESS","command":{"data":{"description":"Pool rules","groups":[{"name":"Gemini Models","description":"Gemini group","buckets":[{"id":"gemini-5h","name":"Five Hour Limit","description":"Refreshes soon","window":"5h","remaining_fraction":0.8,"reset_time":"2027-01-01T00:00:00Z"},{"id":"gemini-weekly","name":"Weekly Limit","window":"weekly","remaining_fraction":0.9}]}]}}}\n' ;;
 "server status")
  if [ -f "$ROOT/fail-server-$profile" ]; then exit 9; fi
  if [ "$profile" = A ] && [ -L "$a/daemon" ]; then
    target_link=$(readlink "$a/daemon")
    profile=$(echo "$target_link" | sed -n 's|.*/profiles/\([^/]*\)/\.gemini/.*|\1|p')
    [ -z "$profile" ] && profile=A
  fi
  if [ "$profile" != "$active" ]; then
    echo "Status: inactive"
    exit
  fi
  echo "Status: running"
  echo "PID: 701"
  echo "Address: http://127.0.0.1:55555"
  if [ -f "$ROOT/unauth" ]; then echo "Auth: missing"; else echo "Auth: ok"; fi
  turns=0
  if [ -f "$ROOT/busy" ]; then turns=1; fi
  echo "Active turns: $turns" ;;
 *) exit 2 ;;
esac
