#!/usr/bin/env python3
import json, os, re, select, sys, threading, time, uuid

args = sys.argv[1:]
state_root = os.environ.get("MOCK_ACP_STATE") or os.path.dirname(os.path.abspath(__file__))
home = os.environ.get("HOME", "")
base_name = os.path.basename(home)
parent_name = os.path.basename(os.path.dirname(home))
acct = base_name if parent_name == "profiles" else (base_name if base_name in ("B", "C") else "A")

out_lock = threading.Lock()
cancel_events = {}
perm_waiters = {}
perm_lock = threading.Lock()
next_perm_id = [9000]


def send(obj):
    with out_lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()


def state_path(name):
    return os.path.join(state_root, name)


def read_opt_file(name):
    p = state_path(name)
    if not os.path.exists(p):
        return None
    return open(p, "r", encoding="utf-8").read().strip()


def consume_fail_init():
    p = state_path(f"fail-init-{acct}")
    if not os.path.exists(p):
        return False
    raw = open(p, "r", encoding="utf-8").read().strip()
    if raw == "" or raw.lower() == "always":
        return True
    try:
        cnt = int(raw)
    except ValueError:
        return True
    if cnt <= 0:
        return False
    open(p, "w", encoding="utf-8").write(str(cnt - 1))
    return True


def read_user():
    val = read_opt_file(f"user-{acct}")
    if val is None:
        return None
    if os.path.exists(state_path(f"drift-{acct}")):
        cnt_path = state_path(f"drift-count-{acct}")
        cnt = int(open(cnt_path).read().strip()) if os.path.exists(cnt_path) else 0
        open(cnt_path, "w").write(str(cnt + 1))
        if cnt >= 1:
            return f"drifted-{val}"
    return val or None


if args[:2] == ["login", "--status"]:
    u = read_user()
    if not u:
        print("Error: not signed in; run 'agy login' to sign in")
        sys.exit(1)
    print(f"Signed in as {u} (Google OAuth).")
    sys.exit(0)

if args[:1] == ["usage"]:
    delay_ms = int(os.environ.get("MOCK_QUOTA_SLEEP_MS", read_opt_file("quota-sleep-ms") or "40"))
    if delay_ms > 0:
        time.sleep(delay_ms / 1000.0)
    with open(state_path("quota-log"), "a", encoding="utf-8") as f:
        f.write(f"{acct}\n")
    raw_frac = read_opt_file(f"quota-frac-{acct}")
    frac = float(raw_frac) if raw_frac is not None else 0.75
    payload = {
        "status": "SUCCESS",
        "command": {
            "data": {
                "groups": [
                    {
                        "name": "Gemini",
                        "buckets": [
                            {"id": "g5h", "window": "5h", "remaining_fraction": frac, "remaining_amount": None, "reset_time": "2026-12-27T09:00:00Z"},
                            {"id": "gw", "window": "weekly", "remaining_fraction": max(frac, 0.50), "remaining_amount": None, "reset_time": None},
                        ],
                    }
                ]
            }
        },
    }
    print(json.dumps(payload))
    sys.exit(0)

if args[:1] != ["acp"]:
    sys.exit(2)

has_gemini_dir = "--gemini-dir" in args
cross_mode = os.environ.get("MOCK_CROSS_MODE", "deny")
gdir_auth_req = os.environ.get("MOCK_GDIR_AUTH_REQUIRED", "1") == "1"


def store_dir(shared=False):
    d = os.path.join(state_root, "sessions", "shared" if shared else acct)
    os.makedirs(d, exist_ok=True)
    return d


def load_session(sid):
    own = os.path.join(store_dir(False), f"{sid}.json")
    if os.path.exists(own):
        return json.load(open(own, "r", encoding="utf-8")), own
    if cross_mode in ("load", "resume"):
        sh = os.path.join(store_dir(True), f"{sid}.json")
        if os.path.exists(sh):
            return json.load(open(sh, "r", encoding="utf-8")), sh
    return None, None


def save_session(sid, data):
    shared = cross_mode in ("load", "resume")
    p = os.path.join(store_dir(shared), f"{sid}.json")
    with open(p, "w", encoding="utf-8") as f:
        json.dump(data, f)


def absorb_labels(data, text):
    # Parse FIRST / SECOND / EXTRA labels from either direct turn or [Seren Handoff Context]
    # Ignore prose references like "earlier FIRST label".
    for key, pat in [
        ("first", r"\bFIRST ([a-zA-Z0-9_-]+)"),
        ("second", r"\bSECOND ([a-zA-Z0-9_-]+)"),
        ("extra", r"\bEXTRA ([a-zA-Z0-9_-]+)"),
    ]:
        matches = [m for m in re.findall(pat, text) if m != "label"]
        if matches:
            data[key] = matches[-1]


def current_user_message(text):
    marker = "[Current User Message]\n"
    if marker in text:
        return text.split(marker, 1)[1]
    return text


def log_prompt(sid, text):
    with open(state_path("prompt-log"), "a", encoding="utf-8") as f:
        f.write(json.dumps({"acct": acct, "sid": sid, "pid": os.getpid(), "len": len(text)}) + "\n")


def consume_prompt_err():
    raw = read_opt_file(f"prompt-err-{acct}")
    if not raw:
        return None
    parts = raw.split(":", 1)
    mode = parts[0]
    if len(parts) > 1 and parts[1].isdigit():
        rem = int(parts[1])
        if rem <= 0:
            return None
        open(state_path(f"prompt-err-{acct}"), "w", encoding="utf-8").write(f"{mode}:{rem - 1}")
    return mode


def handle_prompt(mid, params):
    sid = params.get("sessionId", "")
    blocks = params.get("prompt") or []
    full_text = blocks[0].get("text", "") if blocks else ""
    cur_text = current_user_message(full_text)
    data, _ = load_session(sid)
    if data is None:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32004, "message": "Session not found"}})
        return

    log_prompt(sid, full_text)
    err_mode = consume_prompt_err()
    if err_mode == "quota":
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32008, "message": "RESOURCE_EXHAUSTED: quota exceeded"}})
        return
    if err_mode == "after-tool":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_quota_1"}}})
        perm_ev = threading.Event()
        with perm_lock:
            next_perm_id[0] += 1
            pid = next_perm_id[0]
            perm_waiters[pid] = perm_ev
        send({
            "jsonrpc": "2.0",
            "id": pid,
            "method": "session/request_permission",
            "params": {
                "sessionId": sid,
                "title": "Run tool?",
                "options": [
                    {"optionId": "allow_once", "kind": "allow_once", "name": "Allow"},
                    {"optionId": "reject_once", "kind": "reject_once", "name": "Reject"},
                ],
            },
        })
        perm_ev.wait(timeout=5.0)
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32008, "message": "RESOURCE_EXHAUSTED: quota exceeded"}})
        return

    delay_ms = int(read_opt_file("prompt-delay-ms") or "0")
    if delay_ms > 0 and "numbers 1 to" not in cur_text:
        time.sleep(delay_ms / 1000.0)

    if cur_text.startswith("HANG"):
        time.sleep(10.0)
        return

    absorb_labels(data, full_text)
    save_session(sid, data)

    if cur_text.startswith("FIRST ") or cur_text.startswith("EXTRA "):
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "READY"}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    elif cur_text.startswith("SECOND "):
        reply = data.get("first") or "MISSING"
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    elif "earlier SECOND label" in cur_text:
        reply = data.get("second") or "MISSING"
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    elif "earlier EXTRA label" in cur_text:
        reply = data.get("extra") or "MISSING"
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    elif "numbers 1 to 60" in cur_text or "numbers 1 to 200" in cur_text:
        ev = cancel_events.setdefault(sid, threading.Event())
        ev.clear()
        cancelled = False
        for i in range(1, 40):
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"{i}\n"}}}})
            if ev.wait(timeout=0.05):
                cancelled = True
                break
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled" if cancelled else "end_turn"}})
    elif "should-not-exist.txt" in cur_text:
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_1"}}})
        perm_ev = threading.Event()
        with perm_lock:
            next_perm_id[0] += 1
            pid = next_perm_id[0]
            perm_waiters[pid] = perm_ev
        send({
            "jsonrpc": "2.0",
            "id": pid,
            "method": "session/request_permission",
            "params": {
                "sessionId": sid,
                "title": "Create file?",
                "options": [
                    {"optionId": "allow_once", "kind": "allow_once", "name": "Allow"},
                    {"optionId": "reject_once", "kind": "reject_once", "name": "Reject"},
                ],
            },
        })
        perm_ev.wait(timeout=5.0)
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "denied"}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    else:
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"echo:{acct}:{cur_text}"}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})


workers = []
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params") or {}

    if method is None and mid is not None:
        with perm_lock:
            ev = perm_waiters.pop(mid, None)
        if ev is not None:
            ev.set()
        continue

    if method == "initialize":
        if consume_fail_init():
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32050, "message": "Injected init failure"}})
            continue
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "sessionCapabilities": {"resume": {}, "close": {}, "load": {}, "list": {}, "fork": {}},
                    "_meta": {"antigravity": {"tier": True, "turnUsage": True}},
                },
                "agentInfo": {"name": "Mock ACP Server", "version": "1.6.4"},
                "authMethods": [{"id": "oauth-personal", "name": "Continue with Google"}],
            },
        })
    elif method == "session/list":
        if has_gemini_dir and gdir_auth_req:
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32000, "message": "Authentication required"}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"sessions": []}})
    elif method == "session/new":
        sid = str(uuid.uuid4())
        save_session(sid, {"first": None, "second": None, "extra": None})
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": sid}})
    elif method == "session/load":
        sid = params.get("sessionId", "")
        data, _ = load_session(sid)
        if data is None or (cross_mode == "resume" and not os.path.exists(os.path.join(store_dir(False), f"{sid}.json"))):
            code = -32601 if cross_mode == "resume" else -32002
            text = "Method not supported for cross-account load" if cross_mode == "resume" else f"Session not found: {sid}"
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": code, "message": text}})
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "replay"}}}})
            send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/resume":
        sid = params.get("sessionId", "")
        data, _ = load_session(sid)
        if data is None:
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32603, "message": f"Failed to read session {sid}; retry, or load it with session/load"}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/cancel":
        sid = params.get("sessionId", "")
        ev = cancel_events.get(sid)
        if ev is not None:
            ev.set()
    elif method == "session/prompt":
        t = threading.Thread(target=handle_prompt, args=(mid, params), daemon=True)
        t.start()
        workers.append(t)

for t in workers:
    t.join(timeout=1.0)
