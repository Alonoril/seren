#!/bin/sh
set -eu
a="$ROOT/.gemini/antigravity-cli"
b="$ROOT/Library/Application Support/Seren/profiles/B/.gemini/antigravity-cli"
active=$(cat "$ROOT/server")
case "$active" in A) data=$a;pid=701;; *) data=$b;pid=702;; esac
case "${0##*/}" in
 ps)
  case "$*" in
   *tty=*)
    if [ "$active" = B ] && [ -f "$ROOT/drop" ];then
     if [ -f "$ROOT/seen" ] && [ ! -f "$ROOT/dropped" ];then touch "$ROOT/dropped";exit 1;fi
     touch "$ROOT/seen"
    fi
    echo "801 ttys001 Sat Dec 26 22:57:08 2026 agy"
    if [ -f "$ROOT/unexpected" ] && [ "$2" != 801 ];then echo "802 ttys002 Sat Dec 26 22:57:08 2026 agy";fi;;
   *) if [ -f "$ROOT/reused" ];then echo "$pid Sun Dec 27 07:05:01 2026 agy";else echo "$pid Sat Dec 26 22:57:08 2026 agy";fi;;
  esac
  exit;;
 lsof)
  if [ "$active" = B ] && [ ! -L "$a/daemon" ] && [ ! -f "$ROOT/unexpected" ]; then
    case "$*" in *-sTCP:ESTABLISHED*) exit 1;;
      *-iTCP*) printf 'p%s\ncagy\nn127.0.0.1:55555\nTST=LISTEN\n' "$pid";;
      *) echo "n$data/conversation_summaries.db";;
    esac
    exit
  fi
  case "$*" in
   *-iTCP*) if [ -f "$ROOT/unexpected" ];then printf 'p802\ncagy\nn127.0.0.1:41001->127.0.0.1:55555\np%s\ncagy\nn127.0.0.1:55555->127.0.0.1:41001\n' "$pid";fi
    if [ -f "$ROOT/closed" ];then
    case "$*" in *-sTCP:ESTABLISHED*) exit 1;; esac
    printf 'p%s\ncagy\nn127.0.0.1:55555\nTST=LISTEN\n' "$pid";exit;fi
    printf 'p801\ncagy\nn127.0.0.1:41000->127.0.0.1:55555\np%s\ncagy\nn127.0.0.1:55555->127.0.0.1:41000\n' "$pid";;
   *) echo "n$data/conversation_summaries.db";if [ -f "$ROOT/closed" ];then exit;fi;if [ -f "$ROOT/other-id" ];then ID=$(cat "$ROOT/other-id");fi
    if [ -f "$ROOT/defer" ] && [ -f "$ROOT/starts" ]; then
      if [ ! -f "$ROOT/first" ];then touch "$ROOT/first";exit;fi
      if [ ! -f "$ROOT/second" ];then touch "$ROOT/second";exit;fi
      if [ -f "$ROOT/fork" ];then ID=2ae0aff2-b857-4c01-9108-f5bdf58a1fd3;fi
    fi
    echo "n$data/presence/$ID.lock";;
  esac
  exit;;
esac
profile=A
if [ "$HOME" != "$ROOT" ];then profile=B;fi
if [ "$profile" = A ] && [ "$1" = server ] && [ ! -e "$a/daemon" ];then
  touch "$ROOT/missing-access";exit 18
fi
case "$*" in
 "login --status") if [ -f "$ROOT/drifted" ];then profile=unknown;fi;echo "Signed in as $profile@example.org (Google OAuth).";;
 "server status")
   if [ "$profile" = A ] && [ -L "$a/daemon" ];then profile=B;fi
   if [ -f "$ROOT/race-start" ] && [ "$profile" = B ] && [ "$active" = off ] && [ -L "$b/conversations/$ID.db" ];then
     printf A > "$ROOT/server"
   fi
   if [ "$profile" != "$active" ];then echo "Status: inactive"; exit;fi
   echo "Status: running";echo "PID: $pid";echo "Address: http://127.0.0.1:55555"
   echo "Auth: ok"
   turns=0
   if [ -f "$ROOT/busy" ] || [ -f "$ROOT/busy-$active" ];then turns=1;fi
   echo "Active turns: $turns";;
 "server stop") test "$active" = "$profile"; touch "$ROOT/stopped";printf off > "$ROOT/server";;
 "server start")
  if [ "$active" != off ];then touch "$ROOT/unwanted";exit 1;fi
  if [ "$profile" = B ];then mkdir -p "$b/daemon";fi
  echo "$profile" >> "$ROOT/starts"
  if [ -f "$ROOT/once-$profile" ];then
    rm "$ROOT/once-$profile"
    if [ -f "$ROOT/break-log" ];then echo damaged > "$ROOT/Library/Application Support/Seren/profiles/B/.seren-recovery.json";fi
    if [ -f "$ROOT/break-binding" ];then echo changed > "$ROOT/Library/Application Support/Seren/profiles/B/.seren-pair.json";fi
    if [ -f "$ROOT/replace" ];then mv "$a/conversations/$ID.db" "$ROOT/saved";echo other > "$a/conversations/$ID.db";fi
    if [ -f "$ROOT/drift" ];then touch "$ROOT/drifted";fi
    if [ -f "$ROOT/late" ];then printf %s "$profile" > "$ROOT/server";fi
    exit 75
  fi
  if [ -f "$ROOT/fail-$profile" ];then exit 9;fi
  printf %s "$profile" > "$ROOT/server"
  if [ -f "$ROOT/external-$profile" ];then exit 1;fi
  if [ "$profile" = A ];then pid=701;else pid=702;fi
  echo "Shared CLI server started (pid $pid, http://127.0.0.1:55555, version 1.6.4).";;
 *) exit 2;;
esac
