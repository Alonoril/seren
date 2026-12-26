#!/bin/sh
set -eu
root=$(dirname "$0")
if [ "$HOME" = "$root/B" ]; then
  [ "$XDG_CONFIG_HOME" = "$HOME/config" ] || exit 15
  if [ "$*" = 'login' ]; then
    echo bob > "$HOME/user"
    if [ -f "$root/overwrite" ]; then echo bob > "$root/primary"; fi
    exit 0
  fi
  if [ -f "$root/ambiguous" ]; then
    echo 'Signed in as bob@example.org (Google OAuth).'
    echo "Error: not signed in; run 'agy login' to sign in" >&2
    exit 1
  fi
  [ -f "$HOME/user" ] || { echo "Error: not signed in; run 'agy login' to sign in" >&2; exit 1; }
  user=$(cat "$HOME/user")
else
  user=alice
  if [ -f "$root/primary" ]; then user=$(cat "$root/primary"); fi
fi
case "$*" in
 --no-server*)
    id=28cda94d-b09d-4434-af47-7722d572bdd9
    resume=
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --conversation) resume=$2; shift 2 ;;
        -p) prompt=$2; shift 2 ;;
        *) shift ;;
      esac
    done
    echo "$user" >> "$root/turn-log"
    if [ -z "$resume" ]; then
      echo "$prompt" | cut -d' ' -f2 > "$root/first"
      response=READY
    else
      test "$resume" = "$id"
      if [ "$user" = bob ]; then
        echo "$prompt" | cut -d' ' -f2 > "$root/second"
        response=$(cat "$root/first")
        if [ -f "$root/fork" ]; then id=bc99cc86-5db0-4bc9-a119-559dc640d704; fi
      else
        response=$(cat "$root/second")
      fi
    fi
    printf '{"event":"init","conversation_id":"%s"}\n' "$id"
    printf '{"event":"result","result":{"conversation_id":"%s","status":"SUCCESS","response":"%s"}}\n' "$id" "$response" ;;
 'login --status') echo "Signed in as $user@example.org (Google OAuth)." ;;
 'server status')
    echo 'Status: running'
    echo 'PID: 777'
    echo 'Address: http://127.0.0.1:55555'
    echo 'Auth: ok'
    echo "Active turns: $(cat "$root/turns")" ;;
 'usage --json')
    echo "$user" >> "$root/queries"
    if [ -f "$root/end-turn" ]; then echo 0 > "$root/turns"; fi
    if [ -f "$root/drift" ]; then echo eve > "$root/B/user"; fi
    echo '{"status":"SUCCESS","command":{"data":{"groups":[{"name":"Gemini","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.42,"reset_time":"2027-01-01T00:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.0}]}]}}}' ;;
 *) exit 19 ;;
esac
