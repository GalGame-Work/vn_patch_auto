# SPDX-License-Identifier: MPL-2.0
"""Exercise OpenCode MCP and Native against a loopback model and disposable Podman volume."""

import http.server
import json
import os
import secrets
import socket
import subprocess
import threading
import time

from verify_phase2 import Service, archive


class Model(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        tools = [t["function"]["name"] for t in body.get("tools", [])]
        name = next((t for t in tools if t.replace(".", "_").endswith("artifact_list")), None)
        call = name and not any(m["role"] == "tool" for m in body["messages"])
        message = {"role": "assistant"}
        if call:
            message.update(
                tool_calls=[
                    {
                        "type": "function",
                        "index": 0,
                        "id": "fixture",
                        "function": {"name": name, "arguments": "{}"},
                    }
                ]
            )
        else:
            message.update(content="Synthetic test. No submission.")
        finish = "tool_calls" if call else "stop"
        base = {"model": body["model"], "created": int(time.time()), "id": "mock"}

        def chunk(delta, reason):
            data = dict(
                base,
                object="chat.completion.chunk",
                choices=[{"index": 0, "delta": delta, "finish_reason": reason}],
            )
            return "data: " + json.dumps(data) + "\n\n"

        stream = body.get("stream")
        if stream:
            data = chunk(message, None) + chunk({}, finish) + "data: [DONE]\n\n"
        else:
            data = json.dumps(
                dict(base, choices=[{"index": 0, "message": message, "finish_reason": finish}])
            )
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
        self.send_header("Content-Length", str(len(data.encode())))
        self.end_headers()
        self.wfile.write(data.encode())


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return str(sock.getsockname()[1])


def smoke():
    mock = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=mock.serve_forever, daemon=True).start()
    host, ap, oc = "127.0.0.1", port(), port()
    token = secrets.token_hex(32)
    api = Service(f"http://{host}:{ap}/api/", token)
    env = {
        "HOST": host,
        "PORT": ap,
        "OPENCODE_PORT": oc,
        "OPENCODE_SERVER_URL": f"http://{host}:{oc}",
        "ADMIN_TOKEN": token,
        "AGENT_RUNTIME": "opencode",
        "AGENT_MODEL": "stub",
        "AGENT_API_KEY": "mock",
        "AGENT_BASE_URL": f"http://127.0.0.1:{mock.server_port}/v1",
        "OPENCODE_DISABLE_MODELS_FETCH": "true",
        "OPENCODE_DISABLE_AUTOUPDATE": "true",
        "NO_PROXY": "127.0.0.1,localhost",
        "AGENT_MAX_STEPS": "4",
    }
    cid = subprocess.check_output(
        [
            "podman",
            "run",
            "-d",
            "--pull=never",
            "--network=host",
            "--cap-drop=all",
            "--security-opt=no-new-privileges",
            "--pids-limit=256",
            *[a for key in env for a in ("-e", key)],
            "localhost/vnp2-backend",
        ],
        env=dict(os.environ, **env),
        text=True,
    ).strip()
    try:
        deadline = time.monotonic() + 65
        while True:
            try:
                print(api.call("health"))
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.2)
        tasks = {}
        for runtime in ["native", "opencode"]:
            api.task = api.call("artifacts", {"runtime": runtime})["task_id"]
            data = archive([("patch.xp3", b"synthetic")])
            obj = api.upload(runtime + ".zip", data)
            assert api.inspect([obj])["result"]["complete"]
            tasks[runtime] = (api.task, obj)
        for runtime, (api.task, obj) in tasks.items():
            # Each runtime must see exactly the file attached to its own task.
            api.call("tasks/" + api.task + "/resume", {})
            deadline = time.monotonic() + 40
            while True:
                detail = api.call("tasks/" + api.task)
                if detail["task"]["state"] not in ("queued", "running") or time.monotonic() > deadline:
                    break
                time.sleep(0.3)
            calls = detail["tool_calls"]
            assert detail["task"]["runtime"] == runtime
            assert detail["task"]["state"] == "failed", detail["task"]["state"]
            print(
                runtime,
                detail["task"]["runtime"],
                detail["task"]["state"],
                [c["tool_name"] for c in calls],
            )
            assert any(c["tool_name"] == "artifact.list" and obj in str(c["result"]) for c in calls), (
                detail["task"]["error"]
            )
            assert all(
                ("opencode.zip" if runtime == "native" else "native.zip") not in str(c["result"])
                for c in calls
            )
            assert not detail.get("review")
    finally:
        subprocess.run(["podman", "rm", "-f", "-v", cid], check=True)
        mock.shutdown()


if __name__ == "__main__":
    smoke()
