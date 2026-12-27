#!/usr/bin/env python3
"""Records runs of the real program as the fixtures the tests replay: python3 record.py [case…]

Each case is one file of JSON lines, in the order things happened: `in` a line we wrote, `out` a line it printed,
`call` a tool call it sent our tool server, `answer` what we answered, `signal` an interrupt we sent, `eof` its
input closed by us, `exit` its exit code. It uses the signed-in account and a small model; the tools are toys.
Lines keep only what a client reads, and nothing of the account or the machine."""
import json, os, signal, subprocess, sys, tempfile, threading, time, uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "fixtures")
SYSTEM = "You are the clerk of a toy library. Use the tools when asked. Answer in one short sentence unless told otherwise."
KEEP = {
    "command_lifecycle": ["type", "command_uuid", "state", "session_id"],
    "system": ["type", "subtype", "session_id", "model", "tools", "mcp_servers", "attempt", "max_retries", "retry_delay_ms",
               "error_status", "error", "compact_metadata", "claude_code_version", "status"],
    "assistant": ["type", "message", "parent_tool_use_id", "session_id", "error"],
    "user": ["type", "message", "parent_tool_use_id", "session_id", "uuid", "isReplay"],
    "stream_event": ["type", "event", "parent_tool_use_id", "session_id"],
    "result": ["type", "subtype", "is_error", "num_turns", "result", "session_id", "total_cost_usd", "usage",
               "terminal_reason", "errors", "stop_reason"],
    "rate_limit_event": ["type", "rate_limit_info", "session_id"],
}
TOOLS = [("shelf", "Reads one shelf.", True), ("label", "Writes the label of one shelf.", False)]


class Run:
    def __init__(self):
        self.log, self.lock, self.wait, self.fail = [], threading.Lock(), 0.0, False

    def add(self, kind, value):
        with self.lock:
            self.log.append({kind: value})


def server(run):
    class H(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):
            pass

        def do_GET(self):
            self.send_response(405); self.send_header("Content-Length", "0"); self.end_headers()

        do_DELETE = do_GET

        def do_POST(self):
            m = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            method, i, result = m.get("method"), m.get("id"), {}
            if i is None:
                self.send_response(202); self.send_header("Content-Length", "0"); self.end_headers(); return
            if method == "initialize":
                result = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}},
                          "serverInfo": {"name": "host", "version": "1"}}
            elif method == "tools/list":
                schema = {"type": "object", "properties": {"n": {"type": "integer"}, "text": {"type": "string"}}, "required": ["n"]}
                result = {"tools": [{"name": n, "description": d, "inputSchema": schema, "annotations": {"readOnlyHint": r}}
                                    for n, d, r in TOOLS]}
            elif method == "tools/call":
                p = m["params"]
                call = {"id": p.get("_meta", {}).get("claudecode/toolUseId"), "name": p["name"], "input": p["arguments"]}
                run.add("call", call)
                time.sleep(run.wait)
                text = "The person rejected this call." if run.fail else "Shelf %s: a red book." % p["arguments"].get("n")
                run.add("answer", {"id": call["id"], "text": text, "error": run.fail})
                result = {"content": [{"type": "text", "text": text}], "isError": run.fail}
            body = json.dumps({"jsonrpc": "2.0", "id": i, "result": result}).encode()
            try:
                self.send_response(200); self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
            except OSError:
                pass

    s = ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return s


def trim(e):
    keep = KEEP.get(e.get("type"))
    if keep is None:
        return {"type": e.get("type")}
    e = {k: e[k] for k in keep if k in e}
    if "rate_limit_info" in e:
        # the account's own figures stay out: only the shape is kept
        e["rate_limit_info"] = {"status": e["rate_limit_info"].get("status"), "resetsAt": 1800000000, "rateLimitType": "five_hour"}
    if isinstance(e.get("message"), dict):
        e["message"].pop("diagnostics", None)
        for b in e["message"].get("content") or []:
            if isinstance(b, dict) and "signature" in b:
                b["signature"] = ""
    ev = e.get("event")
    if isinstance(ev, dict) and isinstance(ev.get("delta"), dict) and "signature" in ev["delta"]:
        ev["delta"]["signature"] = ""
    return e


def record(name, prompts, *, wait=0.0, fail=False, stop=None, steer=None, resume=None, commands=False, folder):
    run = Run(); run.wait, run.fail = wait, fail
    started = time.time()
    srv = server(run)
    conf, system = os.path.join(folder, "tools.json"), os.path.join(folder, "system.md")
    with open(conf, "w") as f:
        json.dump({"mcpServers": {"host": {"type": "http", "url": "http://127.0.0.1:%d/" % srv.server_port}}}, f)
    with open(system, "w") as f:
        f.write(SYSTEM)
    env = {k: v for k, v in os.environ.items() if k != "CLAUDECODE" and not k.startswith("CLAUDE_CODE_")}
    argv = ["claude", "-p", "--model", "haiku", "--effort", "low", "--input-format", "stream-json", "--output-format",
            "stream-json", "--verbose", "--include-partial-messages", "--replay-user-messages", "--system-prompt-file", system,
            "--tools", "", "--strict-mcp-config", "--mcp-config", conf, "--allowedTools", "mcp__host", "--setting-sources", "",
            "--max-turns", "50"] + ([] if commands else ["--disable-slash-commands"]) + (["--resume", resume] if resume else [])
    p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env, cwd=folder)
    ours = []

    def say(text):
        # a message under an id the session has seen is dropped without a word, so each id is new
        ours.append(str(uuid.uuid4()))
        line = {"type": "user", "uuid": ours[-1], "message": {"role": "user", "content": text}}
        run.add("in", line)
        p.stdin.write(json.dumps(line) + "\n"); p.stdin.flush()

    def interrupt():
        run.add("signal", "int"); p.send_signal(signal.SIGINT)

    def watch():
        while not any("call" in x for x in list(run.log)):
            time.sleep(0.05)
        time.sleep(0.5)
        say(steer) if steer else interrupt()

    if steer or stop == "tool":
        threading.Thread(target=watch, daemon=True).start()
    say(prompts)
    sid, texts, done = None, 0, False
    for raw in p.stdout:
        e = json.loads(raw)
        sid = e.get("session_id", sid)
        run.add("out", trim(e))
        if os.environ.get("RECORD_VERBOSE"):
            print(round(time.time() - started, 1), raw[:220].strip(), flush=True)
        if e["type"] == "stream_event" and e["event"].get("delta", {}).get("type") == "text_delta":
            texts += 1
            if stop == "text" and texts == 5:
                interrupt()
        if e["type"] == "result" and not done:
            done = True
            run.add("eof", True); p.stdin.close()
    run.add("exit", p.wait())
    err = p.stderr.read().strip()
    if err:
        run.add("stderr", err.replace(folder, "/work")[:300])
    srv.shutdown()
    os.makedirs(OUT, exist_ok=True)
    text = "".join(json.dumps(x, ensure_ascii=False) + "\n" for x in run.log).replace(folder, "/work")
    for k, own in enumerate(ours, 1):
        text = text.replace(own, "message-%d" % k)
    with open(os.path.join(OUT, name + ".jsonl"), "w") as f:
        f.write(text)
    print(name, len(run.log), "lines, exit", run.log[-1])
    return sid


CASES = {
    "plain": lambda d: record("plain", "Say hello.", folder=d),
    "tool": lambda d: record("tool", "What is on shelf 3?", folder=d),
    "parallel": lambda d: record("parallel", "Read shelves 1 and 2 at the same time, then tell me both.", wait=0.5, folder=d),
    "refused": lambda d: record("refused", "Label shelf 4 with the text 'maps'.", fail=True, folder=d),
    "stop_text": lambda d: record("stop_text", "Ignore the length rule and write a story of 600 words about a lighthouse.", stop="text", folder=d),
    "stop_tool": lambda d: record("stop_tool", "What is on shelf 3?", wait=30, stop="tool", folder=d),
    "steer": lambda d: record("steer", "What is on shelf 5?", wait=4, steer="Also end your answer with the word MANGO.", folder=d),
    "resume": lambda d: record("resume", "Which shelf did I ask about? Use no tool.",
                               resume=record("resume_first", "What is on shelf 7?", folder=d), folder=d),
    "compact_asked": lambda d: record("compact_asked", "/compact", commands=True,
                                      resume=record("compact_first", "Say hello.", folder=d), folder=d),
    "lost": lambda d: record("lost", "Say hello.", resume="00000000-0000-4000-8000-00000000dead", folder=d),
}

if __name__ == "__main__":
    for case in sys.argv[1:] or CASES:
        with tempfile.TemporaryDirectory(dir=os.path.expanduser("~/.cache")) as folder:
            CASES[case](os.path.realpath(folder))
