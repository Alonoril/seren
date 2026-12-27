#!/bin/sh
set -eu
a="$ROOT/.gemini/antigravity-cli"
profiles="$ROOT/Library/Application Support/Seren/profiles"
active=$(cat "$ROOT/server")
case "$active" in
  A) data=$a; pid=701 ;;
  B) data="$profiles/B/.gemini/antigravity-cli"; pid=702 ;;
  C) data="$profiles/C/.gemini/antigravity-cli"; pid=703 ;;
  D) data="$profiles/D/.gemini/antigravity-cli"; pid=704 ;;
  *) data=$a; pid=700 ;;
esac
case "${0##*/}" in
 ps)
  case "$*" in
   *tty=*)
    if [ -f "$ROOT/sessions" ]; then
      n=0
      while IFS= read -r sid; do
        [ -n "$sid" ] || continue
        n=$((n + 1))
        echo "80$n ttys00$n Sat Dec 26 22:57:08 2026 agy"
      done < "$ROOT/sessions"
    else
      echo "801 ttys001 Sat Dec 26 22:57:08 2026 agy"
    fi
    if [ -f "$ROOT/unexpected" ] && [ "$2" != 801 ]; then
      echo "809 ttys009 Sat Dec 26 22:57:08 2026 agy"
    fi ;;
   *)
    if [ -f "$ROOT/reused" ]; then
      echo "$pid Sun Dec 27 07:05:01 2026 agy"
    else
      echo "$pid Sat Dec 26 22:57:08 2026 agy"
    fi ;;
  esac
  exit ;;
 lsof)
  if [ "$active" != A ] && [ ! -L "$a/daemon" ] && [ ! -f "$ROOT/unexpected" ]; then
    case "$*" in
      *-sTCP:ESTABLISHED*) exit 1 ;;
      *-iTCP*) printf 'p%s\ncagy\nn127.0.0.1:55555\nTST=LISTEN\n' "$pid" ;;
      *) echo "n$data/conversation_summaries.db" ;;
    esac
    exit
  fi
  case "$*" in
   *-iTCP*)
    if [ -f "$ROOT/unexpected" ]; then
      printf 'p809\ncagy\nn127.0.0.1:41009->127.0.0.1:55555\np%s\ncagy\nn127.0.0.1:55555->127.0.0.1:41009\n' "$pid"
    fi
    if [ -f "$ROOT/closed" ]; then
      case "$*" in *-sTCP:ESTABLISHED*) exit 1 ;; esac
      printf 'p%s\ncagy\nn127.0.0.1:55555\nTST=LISTEN\n' "$pid"
      exit
    fi
    if [ -f "$ROOT/sessions" ]; then
      n=0
      while IFS= read -r sid; do
        [ -n "$sid" ] || continue
        n=$((n + 1))
        printf 'p80%s\ncagy\nn127.0.0.1:4100%s->127.0.0.1:55555\np%s\ncagy\nn127.0.0.1:55555->127.0.0.1:4100%s\n' "$n" "$n" "$pid" "$n"
      done < "$ROOT/sessions"
    else
      printf 'p801\ncagy\nn127.0.0.1:41000->127.0.0.1:55555\np%s\ncagy\nn127.0.0.1:55555->127.0.0.1:41000\n' "$pid"
    fi ;;
   *)
    echo "n$data/conversation_summaries.db"
    if [ -f "$ROOT/closed" ]; then exit; fi
    if [ -f "$ROOT/sessions" ]; then
      while IFS= read -r sid; do
        [ -n "$sid" ] && echo "n$data/presence/$sid.lock"
      done < "$ROOT/sessions"
    elif [ -n "${ID:-}" ]; then
      echo "n$data/presence/$ID.lock"
    fi ;;
  esac
  exit ;;
esac

# Determine account from HOME
profile=A
if [ "$HOME" != "$ROOT" ]; then
  profile=$(basename "$HOME")
fi
if [ "$profile" = A ] && [ "$1" = server ] && [ ! -e "$a/daemon" ]; then
  touch "$ROOT/missing-access"
  exit 18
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
  if [ -f "$ROOT/fail-models-$profile" ]; then exit 9; fi
  echo "Fetching available models..."
  printf 'gemini-4-neon-medium\tGemini Neon (Medium)\n'
  printf 'gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n' ;;
 "usage --json")
  if [ -f "$ROOT/fail-quota-$profile" ]; then exit 9; fi
  printf '{"status":"SUCCESS","command":{"data":{"description":"Pool rules","groups":[{"name":"Gemini Models","description":"Gemini group","buckets":[{"id":"gemini-5h","name":"Five Hour Limit","description":"Refreshes soon","window":"5h","remaining_fraction":0.8,"reset_time":"2027-01-01T00:00:00Z"},{"id":"gemini-weekly","name":"Weekly Limit","window":"weekly","remaining_fraction":0.9}]}]}}}\n' ;;
 "server status")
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
  echo "PID: $pid"
  echo "Address: http://127.0.0.1:55555"
  echo "Auth: ok"
  turns=0
  if [ -f "$ROOT/busy" ] || [ -f "$ROOT/busy-$active" ]; then turns=1; fi
  echo "Active turns: $turns" ;;
 "server stop")
  test "$active" = "$profile"
  printf off > "$ROOT/server" ;;
 "server start")
  if [ "$active" != off ]; then
    touch "$ROOT/unwanted"
    exit 1
  fi
  if [ "$profile" != A ]; then
    mkdir -p "$profiles/$profile/.gemini/antigravity-cli/daemon"
  fi
  echo "$profile" >> "$ROOT/starts"
  if [ -f "$ROOT/once-$profile" ]; then
    rm "$ROOT/once-$profile"
    exit 75
  fi
  if [ -f "$ROOT/fail-$profile" ]; then exit 9; fi
  printf %s "$profile" > "$ROOT/server"
  case "$profile" in
    A) pid=701 ;;
    B) pid=702 ;;
    C) pid=703 ;;
    D) pid=704 ;;
  esac
  echo "Shared CLI server started (pid $pid, http://127.0.0.1:55555, version 1.6.4)." ;;
 *) exit 2 ;;
esac
