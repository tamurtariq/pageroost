"""Build a bounded work disk as the invoking user. No host mounts or recipes."""
import errno
import fcntl
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tempfile

LIMIT = 16 * 1024 * 1024
ENTRIES = 2048
SCAN_LIMIT = 8192
SKIP = {".git", ".svn", ".hg", ".ssh", ".aws", ".gnupg", ".env",
        ".docker", ".kube", ".netrc", ".npmrc", ".pypirc", ".git-credentials",
        "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"}
MAKEFILES = ("GNUmakefile", "makefile", "Makefile")
DIR_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW


def excluded(name):
    lower = name.casefold()
    return (lower in SKIP or lower.startswith(".env.") or
            lower.endswith((".o", ".pem", ".key", ".p12", ".pfx")))


def open_root(source):
    # O_NOFOLLOW alone only protects the final component of a pathname.
    path = Path(source)
    parent = os.open(path.anchor or ".", os.O_PATH | os.O_DIRECTORY)
    try:
        for part in path.parts:
            if part == path.anchor:
                continue
            if excluded(part):
                raise ValueError("workspace path contains an excluded name")
            child = os.open(part, os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
            os.close(parent)
            parent = child
        if os.path.samestat(os.fstat(parent), os.stat("/")):
            raise ValueError("cannot import the host filesystem root")
        return os.open(".", DIR_FLAGS, dir_fd=parent)
    finally:
        os.close(parent)


def unchanged(before, after, name):
    if (not os.path.samestat(before, after) or
            any(getattr(before, key) != getattr(after, key) for key in
                ("st_size", "st_mode", "st_nlink", "st_ctime_ns", "st_mtime_ns"))):
        raise ValueError(f"entry changed during import: {name!r}")


def mount_id(fd):
    # st_dev alone cannot identify a bind mount from the same filesystem.
    with open(f"/proc/self/fdinfo/{fd}", encoding="ascii") as info:
        for line in info:
            if line.startswith("mnt_id:"):
                return int(line.split()[1])
    raise ValueError("cannot establish workspace mount identity")


def snapshot(source, dest, runtime="c", *, baseline=None):
    remaining, entries, scans = LIMIT, ENTRIES, SCAN_LIMIT

    def copy_tree(parent, target, original, depth):
        nonlocal remaining, entries, scans
        if depth > 32:
            raise ValueError("workspace exceeds 32 directory levels")
        initial = os.fstat(parent)
        target.mkdir(mode=0o700)
        if original is not None:
            original.mkdir(mode=0o700)
        with os.scandir(parent) as items:
            for item in items:
                name = item.name
                scans -= 1
                if scans < 0:
                    raise ValueError("workspace scan limit exceeded")
                if excluded(name):
                    continue
                if any(ord(c) < 32 or ord(c) == 127 for c in name):
                    raise ValueError("control character in workspace filename")
                if name == ".pageroost-program":
                    raise ValueError("reserved filename .pageroost-program")
                entries -= 1
                if entries < 0:
                    raise ValueError("workspace exceeds 2048 entries")
                mirror = original / name if original is not None else None
                info = item.stat(follow_symlinks=False)
                # Pin the actual inode before opening it for I/O. Even a racing
                # replacement with a device node must never open the device.
                pin = os.open(name, os.O_PATH | os.O_NOFOLLOW, dir_fd=parent)
                try:
                    unchanged(info, os.fstat(pin), name)
                    if mount_id(pin) != source_mount:
                        raise ValueError(f"nested mount in workspace: {name!r}")
                    if stat.S_ISDIR(info.st_mode):
                        child = os.open(".", DIR_FLAGS, dir_fd=pin)
                        try:
                            copy_tree(child, target / name, mirror, depth+1)
                        finally:
                            os.close(child)
                    elif stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
                        if info.st_size > remaining:
                            raise ValueError("workspace exceeds 16 MiB")
                        with open(f"/proc/self/fd/{pin}", "rb") as src:
                            data = src.read(info.st_size + 1)
                        if len(data) != info.st_size:
                            raise ValueError(f"file changed during import: {name!r}")
                        remaining -= len(data)
                        # Materialize two distinct inodes from the same verified
                        # bytes. Never reopen the source or link the two trees.
                        mode = 0o700 if info.st_mode & 0o111 else 0o600
                        stage(target / name, data, mode)
                        if mirror is not None:
                            stage(mirror, data, mode)
                    else:
                        raise ValueError(f"links and special files are unsupported: {name!r}")
                    unchanged(info, os.fstat(pin), name)
                finally:
                    os.close(pin)
        unchanged(initial, os.fstat(parent), target.name)

    root = open_root(source)
    try:
        source_mount = mount_id(root)
        copy_tree(root, dest, baseline, 0)
    finally:
        os.close(root)
    if any((dest / name).is_file() for name in MAKEFILES):
        return "make"
    if runtime == "python" and any(p.is_file() for p in dest.glob("*.py")):
        return "python"
    if runtime == "cpp" and any(p.is_file() and p.suffix in (".cpp", ".cc", ".cxx") for p in dest.iterdir()):
        return "cpp"
    if runtime in ("c", "cpp", "benchmark") and any(p.is_file() for p in dest.glob("*.c")):
        return "plain"
    raise ValueError(f"expected a top-level Makefile or compatible sources for runtime {runtime}")


def stage(path, data, mode):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, mode)
    try:
        pos = 0
        while pos < len(data):
            n = os.write(fd, data[pos:])
            if not n:
                raise OSError("short staging write")
            pos += n
        os.fchmod(fd, mode)
    finally:
        os.close(fd)


def write_image(disk, output):
    # The launcher provides an empty, private O_TMPFILE. Retain the full
    # byte stream for pipes and nonempty files used by offline tooling.
    fd = output.fileno()
    info = os.fstat(fd)
    if (not stat.S_ISREG(info.st_mode) or info.st_size or output.tell()
            or fcntl.fcntl(fd, fcntl.F_GETFL) & os.O_APPEND):
        shutil.copyfileobj(disk, output)
        return
    length = os.fstat(disk.fileno()).st_size
    pos = 0
    while pos < length:
        try:
            try:
                start = disk.seek(pos, os.SEEK_DATA)
            except OSError as error:
                if error.errno == errno.ENXIO and os.fstat(disk.fileno()).st_size == length:
                    break  # Only a trailing hole remains.
                raise
            end = disk.seek(start, os.SEEK_HOLE)
        except OSError as error:
            if error.errno not in (errno.EINVAL, errno.EOPNOTSUPP, errno.ENOSYS):
                raise
            # Rewind both streams even if earlier extents were copied.
            disk.seek(0)
            output.seek(0)
            shutil.copyfileobj(disk, output)
            return
        if not pos <= start < end <= length:
            raise ValueError("invalid work disk extent")
        disk.seek(start)
        output.seek(start)
        pos = start
        while pos < end:
            chunk = disk.read(min(256 * 1024, end - pos))
            if not chunk or output.write(chunk) != len(chunk):
                raise OSError("short work disk transfer")
            pos += len(chunk)
    output.truncate(length)
    output.seek(length)


def main():
    if os.geteuid() == 0:
        raise ValueError("run the workspace importer as a normal user")
    with tempfile.TemporaryDirectory(prefix="pageroost-", dir="/tmp") as temp:
        root = Path(temp) / "disk"
        root.mkdir()
        root.chmod(0o755)
        mode = snapshot(sys.argv[1], root / "import", sys.argv[2] if len(sys.argv) > 2 else "c",
                        baseline=root / "baseline")
        (root / "baseline").chmod(0o700)
        (root / "workspace-mode").write_text(mode)
        (root / "workspace-mode").chmod(0o444)
        image = Path(temp) / "work.ext4"
        with image.open("xb") as disk:
            disk.truncate(64 * 1024 * 1024)
        subprocess.run(["/usr/sbin/mke2fs", "-q", "-F", "-t", "ext4", "-L", "work",
                        "-E", "root_owner=0:0", "-d", root, image],
                       check=True, stdout=sys.stderr, timeout=30)
        with image.open("rb") as disk:
            write_image(disk, sys.stdout.buffer)


def expired(_signum, _frame):
    raise TimeoutError("workspace preparation exceeded 60 seconds")


if __name__ == "__main__":
    signal.signal(signal.SIGALRM, expired)
    signal.alarm(60)
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Workspace import failed: {error}")
    finally:
        signal.alarm(0)
