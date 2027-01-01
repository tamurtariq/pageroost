"""PageRoost v1 client for a local, trusted agent. No third-party packages."""
import json
import os
import socket
import struct


class ApiError(RuntimeError):
    """The server rejected a request or could not confirm its result."""


def _read(sock, count):
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise ConnectionError("lost PageRoost response, reconcile before resubmitting")
        data.extend(chunk)
    return data


def call(op, **fields):
    """One frame per connection. Never allocate a new job ID on transport failure."""
    payload = json.dumps({"version": 1, "request": {"op": op, **fields}}).encode()
    if len(payload) > 65536:
        raise ValueError("request too large")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        action = fields.get("action", {})
        budget = action.get("timeout_ms", 0) if action.get("op") == "run" else 0
        sock.settimeout(120 if op == "create" else 50 + min(120000, max(0, budget)) / 1000)
        sock.connect(f"/run/pageroost-api-{os.getuid()}/v1.sock")
        sock.sendall(struct.pack(">I", len(payload)) + payload)
        size, = struct.unpack(">I", _read(sock, 4))
        if not 1 <= size <= 65536:
            raise ValueError("invalid response length")
        reply = json.loads(_read(sock, size))
    if reply["version"] != 1:
        raise ValueError("invalid response version")
    if not reply["ok"]:
        raise ApiError(reply["error"])
    return reply["data"]


def session(handle, op, **fields):
    return call("session", name=handle["name"], generation=handle["generation"],
                action={"op": op, **fields})


if __name__ == "__main__":
    import uuid
    task = call("create", name="demo-" + uuid.uuid4().hex[:12],
                runtime="python", workspace="python", ttl_s=60)
    print(task)
    for number, tool in enumerate(("build", "test"), 1):
        result = session(task, "run", id=number, tool=tool, timeout_ms=10000)
        print(result["stdout"], result["stderr"])
        if result["state"] != "exited" or result["exit"] != 0:
            raise RuntimeError(result)
    print(session(task, "stats"))
    print(session(task, "destroy"))
