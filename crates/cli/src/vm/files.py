"""Unprivileged file client embedded in the Linux CLI."""
import contextlib
import hashlib
import json
import os
import socket
import stat
import struct
import subprocess
import sys

MAX_FILE = 16 * 1024 * 1024
MAX_PATCH = 32 * 1024 * 1024


def require(ok, message):
    if not ok:
        raise ValueError(message)


def frame(data):
    body = json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode()
    require(0 < len(body) <= 65536, "request exceeds 64 KiB")
    return struct.pack(">I", len(body)) + body


def receive(stream):
    prefix = stream.read(4)
    require(len(prefix) == 4, "lost connection, reconcile before retry")
    size, = struct.unpack(">I", prefix)
    require(0 < size <= 65536, "invalid response frame")
    body = stream.read(size)
    require(len(body) == size, "incomplete response")
    return json.loads(body)


class Client:
    def __init__(self, target, bridge=None):
        self.name = target["name"]
        self.generation = target["generation"]
        self.bridge = bridge
        self.latest = None
        self.skipped = []

    def request(self, op, **fields):
        request = dict(op=op, **fields)
        if op != "edit":
            request["latest"] = self.latest
        if self.bridge is None:
            require(self.generation, "agent session requires --generation")
            payload = dict(op="session", name=self.name, generation=self.generation,
                           action=dict(op="workspace", request=request))
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
                sock.settimeout(50)
                sock.connect(f"/run/pageroost-api-{os.getuid()}/v1.sock")
                sock.sendall(frame(dict(version=1, request=payload)))
                with sock.makefile("rb") as stream:
                    reply = receive(stream)
                require(reply["version"] == 1 and reply["ok"], reply.get("error", "API error"))
                out = reply["data"]
                if out.get("woke"):
                    print("Resumed session for workspace access", file=sys.stderr)
        else:
            self.bridge.stdin.write(frame(dict(generation=self.generation, request=request)))
            self.bridge.stdin.flush()
            out = receive(self.bridge.stdout)
            if "bridge_error" in out:
                raise ValueError(f"{out['bridge_error']}: {out['detail']}")
        if op == "edit":
            require(out["id"] == fields["id"], "outcome_unknown: wrong edit response ID")
        require(out["state"] == "ok", out["stderr"] or out["state"])
        if self.generation is None:
            self.generation = out["boot_id"]
        require(self.generation == out["boot_id"], "stale generation")
        if self.latest is None:
            self.latest = out["latest"]
        require(out["latest"] == self.latest, "workspace changed")
        return out["stdout"]

    def inventory(self, baseline=False):
        rows = {}
        offset = 0
        while True:
            page = json.loads(self.request("list", baseline=baseline, offset=offset))
            require(isinstance(page, list), "invalid inventory page")
            if not page:
                return rows
            offset += len(page)
            require(offset <= (2048 if baseline else 8192), "too many entries")
            for row in page:
                if isinstance(row, dict):
                    require(not baseline and isinstance(row.get("path"), str)
                            and isinstance(row.get("reason"), str), "invalid skipped entry")
                    self.skipped.append(row)
                    continue
                name, size, executable, digest = row
                try:
                    validate(name)
                except ValueError:
                    require(not baseline, "unsafe baseline path")
                    self.skipped.append(dict(path=name, reason="invalid_path"))
                    continue
                require(name not in rows and 0 <= size <= MAX_FILE, "invalid inventory")
                rows[name] = dict(size=size, executable=executable, sha256=digest)

    def read(self, path, baseline=False):
        data = bytearray()
        while True:
            raw = self.request("read", path=path, baseline=baseline, offset=len(data))
            if not raw:
                return bytes(data)
            chunk = bytes.fromhex(raw)
            require(chunk and len(data) + len(chunk) <= MAX_FILE, "invalid artifact size")
            data.extend(chunk)


def validate(name):
    require(isinstance(name, str) and len(name.encode()) <= 1024 and
            all(part.lower() not in ("", ".", "..", ".git", ".svn", ".hg")
                for part in name.split("/")) and
            all(c.isprintable() and c not in '"\\' for c in name), "unsafe guest path")


@contextlib.contextmanager
def parent(path):
    parts = path.split("/")
    name = parts.pop()
    require(name not in ("", ".", "..") and ".." not in parts, "invalid host path")
    flags = os.O_DIRECTORY | os.O_PATH | os.O_NOFOLLOW
    fd = os.open("/" if path.startswith("/") else ".", flags)
    try:
        for part in parts:
            if part not in ("", "."):
                child = os.open(part, flags, dir_fd=fd)
                os.close(fd)
                fd = child
        yield fd, name
    finally:
        os.close(fd)


def replacement(path):
    with parent(path) as (directory, name):
        pin = os.open(name, os.O_PATH | os.O_NOFOLLOW, dir_fd=directory)
        try:
            m = os.fstat(pin)
            require(stat.S_ISREG(m.st_mode) and m.st_nlink == 1, "expected single regular file")
            with open(f"/proc/self/fd/{pin}", "rb") as f:
                data = f.read(16385)
            require(len(data) <= 16384 and b"\0" not in data, "expected up to 16 KiB text")
            return data.decode("utf8")
        finally:
            os.close(pin)


def publish(path, data):
    # O_TMPFILE prevents even SIGKILL from leaving a partial file. linkat
    # publishes without replacing any existing entry, including a symlink.
    with parent(path) as (directory, name):
        tmp = os.open(".", os.O_TMPFILE | os.O_WRONLY, 0o600, dir_fd=directory)
        with os.fdopen(tmp, "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(tmp)
            os.link(f"/proc/self/fd/{tmp}", name, dst_dir_fd=directory, follow_symlinks=True)


def mode(row):
    return "100755" if row["executable"] else "100644"


def patch(client):
    old, new = client.inventory(True), client.inventory()
    excluded = {item["path"] for item in client.skipped}
    for path in old:
        parts = path.split("/")
        require(all("/".join(parts[:i]) not in excluded for i in range(1, len(parts)+1)),
                "skipped entry affects baseline")
    output = bytearray()

    def emit(data):
        require(len(output) + len(data) <= MAX_PATCH, "patch exceeds 32 MiB")
        output.extend(data)

    for path in sorted(old.keys() | new.keys()):
        validate(path)
        before, after = old.get(path), new.get(path)
        if before == after:
            continue
        sources = []
        for meta, baseline in ((before, True), (after, False)):
            data = client.read(path, baseline) if meta and meta["size"] else b""
            if meta:
                require(hashlib.sha256(data).hexdigest() == meta["sha256"], "file changed")
            sources.append(data)
        try:
            for data in sources:
                data.decode("utf8")
                if b"\0" in data:
                    raise ValueError()
        except ValueError:
            client.skipped.append(dict(path=path, reason="binary"))
            print(f"Skipped binary {path!r}, use --file for artifacts", file=sys.stderr)
            continue
        # Full-file hunks avoid invoking Git or interpreting .gitattributes.
        emit(f"diff --git a/{path} b/{path}\n".encode())
        if before is None:
            emit(f"new file mode {mode(after)}\n".encode())
        elif after is None:
            emit(f"deleted file mode {mode(before)}\n".encode())
        elif mode(before) != mode(after):
            emit(f"old mode {mode(before)}\nnew mode {mode(after)}\n".encode())
        if sources[0] == sources[1]:
            continue
        left = "a/" + path if before else "/dev/null"
        right = "b/" + path if after else "/dev/null"
        emit(f"--- {left}\t\n+++ {right}\t\n".encode())
        counts = [data.count(b"\n") + int(bool(data) and not data.endswith(b"\n")) for data in sources]
        a, b = counts
        emit(f"@@ -{int(a>0)},{a} +{int(b>0)},{b} @@\n".encode())
        for prefix, data in zip((b"-", b"+"), sources):
            if data:
                emit(prefix + data[:-1].replace(b"\n", b"\n" + prefix) + data[-1:])
                if not data.endswith(b"\n"):
                    emit(b"\n\\ No newline at end of file\n")
    return output


def run(args, client):
    if args["op"] == "files":
        return {"files": client.inventory(), "skipped": client.skipped}
    if args["op"] == "edit_file":
        validate(args["path"])
        require(client.generation and args["id"] > 0, "edit requires --generation and a positive --id")
        change = "delete" if args["delete"] else {"write": replacement(args["from"])}
        digest = client.request("edit", id=args["id"], path=args["path"],
                                expected=args["expect"], change=change)
        return {"sha256": digest}
    require(args["op"] == "export", "unknown operation")
    if args["patch"]:
        data = patch(client)
        if not data:
            reason = "all_changes_skipped" if client.skipped else "unchanged"
            print(f"No patch written ({reason})", file=sys.stderr)
            return dict(status="no_patch", reason=reason, bytes=0, skipped=client.skipped)
    else:
        validate(args["file"])
        data = client.read(args["file"])
    publish(args["dest"], data)
    return dict(bytes=len(data), sha256=hashlib.sha256(data).hexdigest(),
                status="partial" if client.skipped else "written", skipped=client.skipped)


def main(binary, args):
    require(os.geteuid() != 0, "run without sudo")
    target = args["target"]
    with contextlib.ExitStack() as stack:
        bridge = None
        if not target["agent"]:
            bridge = stack.enter_context(subprocess.Popen(
                ["/usr/bin/sudo", "--", binary, "workspace-bridge", "--", target["name"]],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE))
        client = Client(target, bridge)
        result = run(args, client)
    print(json.dumps(dict(result, generation=client.generation, latest=client.latest)))


if __name__ == "__main__":
    try:
        main(sys.argv[1], json.loads(sys.argv[2]))
    except (OSError, ValueError, KeyError, TypeError) as error:
        sys.exit(f"Workspace operation failed: {error}")
