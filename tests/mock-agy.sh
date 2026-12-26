#!/bin/sh
# Simulate the public command interface without network access or a login.
set -eu
base=$(dirname "$0")
if [ "$*" = "login --status" ]; then
    printf 'Signed in as %s@example.org (Google OAuth).\n' "$(cat "$base/account")"
    exit 0
fi

id=ce3fbbb4-de92-468a-93da-e9f630414798
scenario=$(cat "$base/scenario")
echo request >> "$base/requests"
resume=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-server|--disable-slash-commands) shift ;;
        --settings|--output-format|--print-timeout) shift 2 ;;
        --conversation) resume=$2; shift 2 ;;
        -p) prompt=$2; shift 2 ;;
        *) exit 23 ;;
    esac
done
status=SUCCESS
case "$prompt" in
    *'First label: '*)
        test -z "$resume"
        printf %s "$prompt" | sed 's/.*First label: //;s/\..*//' > "$base/first"
        answer=READY ;;
    'Second label: '*)
        test "$resume" = "$id"
        printf %s "$prompt" | sed 's/Second label: //;s/\..*//' > "$base/second"
        answer=$(cut -c 1-12 "$base/first")
        if [ "$scenario" = no-baseline ]; then answer=UNKNOWN; fi ;;
    SEREN-RECALL*)
        test "$resume" = "$id"
        first=$(cat "$base/first")
        second=$(cat "$base/second")
        case "$prompt" in *"$first"*|*"$second"*) exit 25 ;; esac
        answer="$second:$first" ;;
    *) exit 24 ;;
esac
printf '{"event":"init","conversation_id":"%s"}\n' "$id"
if [ -n "$resume" ]; then
    printf '{"event":"step_update","step_update":{"conversation_id":"%s","step_type":"system_message"}}\n' "$id"
fi
step=agent_response
case "$scenario" in
    wrong-step) id=5954110e-bb1d-49a3-b0af-e391b35a629a ;;
    tool) step=tool ;;
    account-change) echo gamma > "$base/account" ;;
    missing) answer=MISSING ;;
    timeout) exit 1 ;;
    failure) status=ERROR ;;
esac
printf '{"event":"step_update","step_update":{"conversation_id":"%s","step_type":"%s"}}\n' "$id" "$step"
if [ "$scenario" = wrong-id ]; then id=5954110e-bb1d-49a3-b0af-e391b35a629a; fi
result() {
    printf '{"event":"result","result":{"conversation_id":"%s","status":"%s","response":"%s"}}\n' "$id" "$status" "$answer"
}
result
if [ "$scenario" = duplicate ]; then result; fi
