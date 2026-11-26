#!/usr/bin/env python3 -I
"""Talk to a running Kite over its private debug socket (needs Debug timings enabled).

  scripts/kite-debug.py status
  scripts/kite-debug.py ask "question" [image.png] [--wait 40]
  scripts/kite-debug.py events
  scripts/kite-debug.py memory files|read [name]|block|history|dictionary|remember "text" [kind]|forget "query"
  scripts/kite-debug.py context [clip]      gather machine context now (summary + prompt lines)
  scripts/kite-debug.py last_context | hints
  scripts/kite-debug.py open_settings [page]
  scripts/kite-debug.py window_id [settings|overlay]
  scripts/kite-debug.py emit '{"type": "folder_access", "folder": "~/Desktop"}'
  scripts/kite-debug.py jobs | job ID | job_spawn "task" [--window] | job_answer approve|deny|always|"text" [ID REQ]
  scripts/kite-debug.py job_cancel [ID] | job_resume ID | job_delete ID [--folder] | voice_answer "yes"
  scripts/kite-debug.py routines | routine_run ID | routine_delete ID | suggestions [--force]
  scripts/kite-debug.py connectors | agent_cfg | catalog_refresh | mcp_add '{entry}' | mcp_remove NAME
  scripts/kite-debug.py browser [--test] | meeting | announce "text"
  scripts/kite-debug.py drive "goal" [--wait] [--steps N] | consent yes|always|no [ID] | drive_stop | drive_state | drive_forget
  scripts/kite-debug.py walk_do | dictate "text" | dict_key down|up|abort | secure
  scripts/kite-debug.py quiet [--force call|share|focus|off|clear] | login on|off|status | actions_status
  scripts/kite-debug.py act '{"t": "open_app", "name": "TextEdit"}' | user_input move|esc|key|click [steps]
  scripts/kite-debug.py raw '{"cmd": "..."}'
"""
import json, os, socket, sys, time

SOCK = os.path.expanduser("~/Library/Application Support/Kite/debug.sock")


def call(obj):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(SOCK)
    s.sendall((json.dumps(obj) + "\n").encode())
    buf = b""
    while not buf.endswith(b"\n"):
        chunk = s.recv(1 << 20)
        if not chunk:
            break
        buf += chunk
    s.close()
    return json.loads(buf or b"{}")


def main():
    args = sys.argv[1:]
    if not args or args[0] == "status":
        print(json.dumps(call({"cmd": "status"}), indent=1))
    elif args[0] == "ptt":
        print(call({"cmd": "ptt", "secs": float(args[1]) if len(args) > 1 else 4.0}))
    elif args[0] == "capturable":
        print(call({"cmd": "capturable", "on": (args[1] if len(args) > 1 else "on") != "off"}))
    elif args[0] == "set":
        print(call({"cmd": "set", "patch": json.loads(args[1])}))
    elif args[0] == "photo":
        print(json.dumps(call({"cmd": "photo", "query": args[1], "web_only": "--web" in args}), indent=1))
    elif args[0] in ("walk", "neural", "say"):
        req = {"cmd": args[0]}
        if args[0] == "walk":
            req["next"] = (args[1] if len(args) > 1 else "next") != "stop"
            if len(args) > 2:
                req["image"] = os.path.abspath(args[2])
        if args[0] == "say":
            req["text"] = args[1] if len(args) > 1 else "Hello there."
        print(json.dumps(call(req), indent=1))
    elif args[0] == "memory":
        a = args[1] if len(args) > 1 else "files"
        req = {"cmd": "memory", "action": a}
        if a == "read": req["name"] = args[2] if len(args) > 2 else "notes.md"
        if a == "remember": req["text"] = args[2]; req["kind"] = args[3] if len(args) > 3 else "note"
        if a == "forget": req["query"] = args[2]
        r = call(req)
        print(r if isinstance(r, str) else json.dumps(r, indent=1, ensure_ascii=False))
    elif args[0] == "context":
        print(json.dumps(call({"cmd": "context", "clip": int(args[1]) if len(args) > 1 else 300}), indent=1, ensure_ascii=False))
    elif args[0] in ("last_context", "hints"):
        print(json.dumps(call({"cmd": args[0]}), indent=1, ensure_ascii=False))
    elif args[0] == "open_settings":
        print(call({"cmd": "open_settings", "page": args[1] if len(args) > 1 else "home"}))
    elif args[0] == "window_id":
        print(call({"cmd": "window_id", "window": args[1] if len(args) > 1 else "settings"}))
    elif args[0] == "emit":
        print(call({"cmd": "emit", "event": json.loads(args[1])}))
    elif args[0] in ("jobs", "routines", "connectors", "agent_cfg", "catalog_refresh", "meeting"):
        print(json.dumps(call({"cmd": args[0]}), indent=1, ensure_ascii=False))
    elif args[0] in ("job", "job_resume", "routine_run", "routine_delete"):
        print(json.dumps(call({"cmd": args[0], "id": args[1]}), indent=1, ensure_ascii=False))
    elif args[0] == "job_cancel":
        print(json.dumps(call({"cmd": "job_cancel", "id": args[1] if len(args) > 1 else ""}), indent=1))
    elif args[0] == "job_delete":
        print(json.dumps(call({"cmd": "job_delete", "id": args[1], "folder": "--folder" in args}), indent=1))
    elif args[0] == "job_spawn":
        print(json.dumps(call({"cmd": "job_spawn", "task": args[1], "window": "--window" in args}), indent=1))
    elif args[0] == "job_answer":
        a = args[1]
        ans = {"approve": "approve", "deny": "deny", "always": "approve_always"}.get(a, {"text": a})
        req = {"cmd": "job_answer", "answer": ans}
        if len(args) > 3: req["id"], req["request"] = args[2], args[3]
        print(json.dumps(call(req), indent=1))
    elif args[0] == "voice_answer":
        print(json.dumps(call({"cmd": "voice_answer", "text": args[1]}), indent=1))
    elif args[0] == "suggestions":
        print(json.dumps(call({"cmd": "suggestions", "force": "--force" in args}), indent=1, ensure_ascii=False))
    elif args[0] == "mcp_add":
        print(json.dumps(call({"cmd": "mcp_add", "entry": json.loads(args[1])}), indent=1))
    elif args[0] == "mcp_remove":
        print(json.dumps(call({"cmd": "mcp_remove", "name": args[1]}), indent=1))
    elif args[0] == "browser":
        print(json.dumps(call({"cmd": "browser", "test": "--test" in args}), indent=1))
    elif args[0] == "announce":
        print(json.dumps(call({"cmd": "announce", "text": args[1]}), indent=1))
    elif args[0] == "drive":
        req = {"cmd": "drive", "goal": args[1], "wait": "--wait" in args}
        if "--steps" in args:
            req["max_steps"] = int(args[args.index("--steps") + 1])
        print(json.dumps(call(req), indent=1))
    elif args[0] == "consent":
        req = {"cmd": "consent", "answer": args[1] if len(args) > 1 else "yes"}
        if len(args) > 2:
            req["id"] = args[2]
        print(call(req))
    elif args[0] in ("drive_stop", "drive_state", "drive_forget", "walk_do", "secure", "actions_status"):
        print(json.dumps(call({"cmd": args[0]}), indent=1))
    elif args[0] == "dictate":
        print(json.dumps(call({"cmd": "dictate", "text": args[1]}), indent=1))
    elif args[0] == "dict_key":
        what = args[1] if len(args) > 1 else "down"
        print(call({"cmd": "dict_key", "abort": True} if what == "abort" else {"cmd": "dict_key", "down": what == "down"}))
    elif args[0] == "quiet":
        req = {"cmd": "quiet"}
        if "--force" in args:
            f = args[args.index("--force") + 1]
            req["force"] = None if f == "clear" else {"on": f != "off", "reason": f}
        print(json.dumps(call(req), indent=1))
    elif args[0] == "login":
        what = args[1] if len(args) > 1 else "status"
        print(call({"cmd": "login"} if what == "status" else {"cmd": "login", "on": what == "on"}))
    elif args[0] == "user_input":
        req = {"cmd": "user_input", "kind": args[1] if len(args) > 1 else "move"}
        if len(args) > 2:
            req["steps"] = int(args[2])
        print(call(req))
    elif args[0] == "act":
        print(call({"cmd": "act", "op": json.loads(args[1])}))
    elif args[0] == "raw":
        print(json.dumps(call(json.loads(args[1])), indent=1, ensure_ascii=False))
    elif args[0] == "events":
        for e in call({"cmd": "events"})["events"]:
            print(json.dumps(e)[:220])
    elif args[0] == "ask":
        wait = 45
        if "--wait" in args:
            i = args.index("--wait"); wait = float(args[i + 1]); args = args[:i] + args[i + 2:]
        call({"cmd": "clear_events"})
        req = {"cmd": "ask", "text": args[1]}
        if len(args) > 2:
            req["image"] = os.path.abspath(args[2])
        t0 = time.time()
        print(call(req))
        seen = 0
        while time.time() - t0 < wait:
            evs = call({"cmd": "events"})["events"]
            for e in evs[seen:]:
                t = e.get("type")
                dt = f"{time.time() - t0:6.2f}s"
                if t == "say":
                    print(dt, "SAY", e["line"], e["text"])
                elif t == "op":
                    print(dt, " op", e["line"], json.dumps(e["op"])[:150])
                elif t in ("turn_end", "error", "photo_ready", "photo_failed", "turn_begin", "overlay_log", "warning", "ack", "line_start", "line_end", "walk_wait", "walk_next", "walk_end", "voice_fallback", "consent", "consent_end", "drive", "speak", "toast"):
                    print(dt, t.upper(), json.dumps(e)[:300])
            seen = len(evs)
            if any(e.get("type") in ("turn_end", "error") for e in evs):
                break
            time.sleep(0.15)
    else:
        print(__doc__)


main()
