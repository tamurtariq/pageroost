"""Build a bounded work disk as the invoking user. No host mounts or recipes."""
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

LIMIT = 16 * 1024 * 1024
ENTRIES = 2048
SKIP = {".git", ".svn", ".hg", ".ssh", ".aws", ".gnupg", ".env"}
MAKEFILES = ("GNUmakefile", "makefile", "Makefile")


def snapshot(source, dest):
    remaining, entries = LIMIT, ENTRIES

    def copy_tree(parent, target, depth):
        nonlocal remaining, entries
        if depth > 32:
            raise ValueError("workspace exceeds 32 directory levels")
        target.mkdir(mode=0o700)
        with os.scandir(parent) as items:
            for item in items:
                name = item.name
                if name in SKIP or name.startswith(".env.") or name.endswith(".o"):
                    continue
                if name == ".pageroost-program":
                    raise ValueError("reserved filename .pageroost-program")
                entries -= 1
                if entries < 0:
                    raise ValueError("workspace exceeds 2048 entries")
                path = target / name
                info = item.stat(follow_symlinks=False)
                if stat.S_ISDIR(info.st_mode):
                    child = os.open(name, os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
                    try:
                        copy_tree(child, path, depth+1)
                    finally:
                        os.close(child)
                elif stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
                    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
                    with os.fdopen(os.open(name, flags, dir_fd=parent), "rb") as src:
                        current = os.fstat(src.fileno())
                        if not os.path.samestat(info, current) or current.st_nlink != 1:
                            raise ValueError(f"file changed during import: {name!r}")
                        if current.st_size > remaining:
                            raise ValueError("workspace exceeds 16 MiB")
                        data = src.read(current.st_size + 1)
                        if len(data) != current.st_size:
                            raise ValueError(f"file changed during import: {name!r}")
                        remaining -= len(data)
                        path.write_bytes(data)
                        path.chmod(0o700 if info.st_mode & 0o111 else 0o600)
                else:
                    raise ValueError(f"links and special files are unsupported: {name!r}")

    root = os.open(source, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        copy_tree(root, dest, 0)
    finally:
        os.close(root)
    if any((dest / name).is_file() for name in MAKEFILES):
        return "make"
    if any(p.is_file() for p in dest.glob("*.c")):
        return "plain"
    raise ValueError("expected a top-level Makefile or .c files")


def main():
    if os.geteuid() == 0:
        raise ValueError("run the workspace importer as a normal user")
    with tempfile.TemporaryDirectory(prefix="pageroost-", dir="/tmp") as temp:
        root = Path(temp) / "disk"
        root.mkdir()
        root.chmod(0o755)
        mode = snapshot(sys.argv[1], root / "import")
        (root / "workspace-mode").write_text(mode)
        (root / "workspace-mode").chmod(0o444)
        image = Path(temp) / "work.ext4"
        with image.open("xb") as disk:
            disk.truncate(64 * 1024 * 1024)
        subprocess.run(["/usr/sbin/mke2fs", "-q", "-F", "-t", "ext4", "-L", "work",
                        "-E", "root_owner=0:0", "-d", root, image],
                       check=True, stdout=sys.stderr)
        with image.open("rb") as disk:
            shutil.copyfileobj(disk, sys.stdout.buffer)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Workspace import failed: {error}")
