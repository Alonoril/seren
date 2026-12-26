#!/bin/sh
set -eu
a="$ROOT/.gemini/antigravity-cli"
b="$ROOT/Library/Application Support/Seren/profiles/B/.gemini/antigravity-cli"
active=$(cat "$ROOT/server")
case "$active" in A) data=$a;pid=701;; *) data=$b;pid=702;; esac
case "${0##*/}" in
 ps) echo "801 ttys001 Sat Dec 26 22:57:08 2026 agy";exit;;
 lsof)
  case "$*" in
   *-iTCP*) printf 'p801\ncagy\nn127.0.0.1:41000->127.0.0.1:55555\np%s\ncagy\nn127.0.0.1:55555->127.0.0.1:41000\n' "$pid";;
   *) echo "n$data/conversation_summaries.db";echo "n$data/presence/$ID.lock";;
  esac
  exit;;
esac
profile=A
if [ "$HOME" != "$ROOT" ];then profile=B;fi
case "$*" in
 "login --status") echo "Signed in as $profile@example.org (Google OAuth).";;
 "server status")
   if [ "$profile" = A ] && [ -L "$a/daemon" ];then profile=B;fi
   if [ "$profile" != "$active" ];then echo "Status: inactive"; exit;fi
   echo "Status: running";echo "PID: $pid";echo "Address: http://127.0.0.1:55555"
   echo "Auth: ok"
   turns=0
   if [ -f "$ROOT/busy" ];then turns=1;fi
   echo "Active turns: $turns";;
 "server stop") test "$active" = "$profile"; touch "$ROOT/stopped";printf off > "$ROOT/server";;
 "server start") test "$active" = off
  if [ -f "$ROOT/fail-$profile" ];then exit 9;fi
  printf %s "$profile" > "$ROOT/server";;
 *) exit 2;;
esac
