"""Build release archives from a clean HEAD on Linux. Run with python3 -I."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-unknown-linux-musl"
MUSL_SHA = "a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4"
LINUX = "linux-6.12.123"
LINUX_SHA = "392e4f76ff9c70efabf4dc6d35ed340934b8b8c58e1c02fe8e19c53d842d37d5"
KERNEL = {
    "vmlinux": "4116b9f7e9432a46a269da8bd7da2f7e311031095555cf247d81565f99e14e94",
    "kernel.config": "17033b111cf3e2417d49a8a1021be0a884d0c8b0f64ccfd347e173e0025c9d52",
}


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def inventory(root, paths):
    return "".join(f"{digest(p)}  {p.relative_to(root).as_posix()}\n" for p in sorted(paths))


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def release_paths(work, home, cargo):
    # rustc picks the last matching rule. Keep the registry independent of
    # HOME, including when Cargo resolves a symlink to an external cache.
    paths = {}
    for root, label in ((home, "/home/build"), (cargo / "registry", "/cargo/registry"),
                        (Path(work), "/build")):
        for path in (root.absolute(), root.resolve()):
            paths[path] = label
    return dict(sorted(paths.items(), key=lambda item: len(item[0].parts)))


def build_flags(paths):
    # Cargo's encoded form preserves whitespace in a build or cache path.
    return "\x1f".join(f"--remap-path-prefix={src}={dest}" for src, dest in paths.items())


def check_paths(binary, paths):
    data = binary.read_bytes()
    for src in paths:
        # Canonical output prefixes can themselves be real directory names.
        if any(Path(dest).is_relative_to(src) for dest in paths.values()):
            continue
        if os.fsencode(src) + b"/" in data:
            raise ValueError(f"Local build path in {binary.name}: {src}")


def notices(dest, musl):
    dest.mkdir()
    doc = Path(output("rustc", "--print", "sysroot")) / "share/doc/rust"
    shutil.copyfile(doc / "COPYRIGHT-library.html", dest / "COPYRIGHT-library.html")
    shutil.copytree(doc / "licenses", dest / "rust-licenses")
    packages = json.loads(output("cargo", "metadata", "--locked", "--format-version", "1",
                                 "--filter-platform", TARGET))["packages"]
    for pkg in packages:
        if not pkg["source"]:
            continue
        # BLAKE3 1.8.9 also distributes its pure Rust implementation under
        # CC0. Include the complete upstream license set with the package.
        blake = (pkg["name"], pkg["version"]) == ("blake3", "1.8.9")
        if blake and ("CC0-1.0" not in pkg["license"].split(" OR ") or
                      not (Path(pkg["manifest_path"]).parent / "LICENSE_CC0").is_file()):
            raise ValueError("Missing BLAKE3 notice")
        if not blake and "MIT" not in pkg["license"]:
            raise ValueError(f"Review new license for {pkg['name']}")
        files = list(Path(pkg["manifest_path"]).parent.glob("LICENSE*"))
        if not files:
            raise ValueError(f"No license files for {pkg['name']}")
        sub = dest / f"{pkg['name']}-{pkg['version']}"
        sub.mkdir()
        for f in files:
            shutil.copyfile(f, sub / f.name)
    if digest(musl) != MUSL_SHA:
        raise ValueError("Unexpected musl 1.2.5 source digest")
    with tarfile.open(musl) as archive:
        (dest / "musl-COPYRIGHT").write_bytes(archive.extractfile("musl-1.2.5/COPYRIGHT").read())


def guest_kernel(cache, tree, out):
    """Distribute the tested kernel with its exact source, config and build scripts."""
    src = cache / f"{LINUX}.tar.xz"
    if digest(src) != LINUX_SHA:
        raise ValueError("Unexpected Linux source digest")
    tools = tree / "libexec"
    for name, expected in KERNEL.items():
        target = tools / name
        shutil.copyfile(cache / "image" / name, target)
        if digest(target) != expected:
            raise ValueError(f"Unverified guest kernel file: {name}")
    (tools / "kernel.sha256").write_text(inventory(tools, [tools / k for k in KERNEL]))
    published = out / src.name
    shutil.copyfile(src, published)
    if digest(published) != LINUX_SHA:
        raise ValueError("Linux source copy changed")
    with tarfile.open(published) as archive:
        for path in ("COPYING", "LICENSES/preferred/GPL-2.0",
                     "LICENSES/exceptions/Linux-syscall-note", "Documentation/process/license-rules.rst"):
            notice = tree / "third-party" / LINUX / path
            notice.parent.mkdir(parents=True, exist_ok=True)
            notice.write_bytes(archive.extractfile(f"{LINUX}/{path}").read())
    return published


KVM_CASES = ("revision", "restore", "terminal", "manifest", "low", "before", "full",
             "restart", "committed", "dirsync", "burst")


def prepare_kvm(tree, cache, kernel_cache):
    profile = cache / "runtimes/python"
    profile.mkdir(parents=True)
    if (kernel_cache / "fc.tgz").is_file():
        shutil.copyfile(kernel_cache / "fc.tgz", profile / "fc.tgz")
    env = dict(os.environ, PAGEROOST_CACHE=str(profile), PAGEROOST_RUNTIME="python",
               PAGEROOST_CODING="1", PAGEROOST_M3="1", PAGEROOST_M10="1",
               PAGEROOST_WORKSPACES="1")
    subprocess.run(["bash", "scripts/firecracker.sh"], cwd=tree, env=env, check=True)
    subprocess.run(["bash", "guest/build.sh", "--packaged"], cwd=tree, env=env, check=True)


def kvm_receipt(tree, cache, revision):
    cli = tree / "libexec/pageroost"
    image = cache / "runtimes/python/image"
    if (image / "source-revision").read_text().strip() != revision:
        raise ValueError("wrong KVM candidate revision")
    # Run from the trusted checkout so the unprivileged fixture importer
    # can read its inputs even if the staging directory is private.
    prefix = ["sudo"] if os.geteuid() else []
    run = subprocess.run([*prefix, "bash", "tests/review_m27/kvm.sh", cli, cache],
                         cwd=ROOT, text=True, stdout=subprocess.PIPE)
    print(run.stdout, end="")
    run.check_returncode()
    passed = [line for line in run.stdout.splitlines() if line.startswith("PASS ")]
    if passed != [f"PASS {case}" for case in KVM_CASES]:
        raise ValueError("incomplete KVM regression suite")
    workspace = subprocess.run([*prefix, "python3", "-IB", "tests/m32/kvm.py", cli, cache],
                               cwd=ROOT, text=True, stdout=subprocess.PIPE, timeout=600)
    print(workspace.stdout, end="")
    workspace.check_returncode()
    if not workspace.stdout.endswith("PASS workspace-roundtrip\n"):
        raise ValueError("incomplete KVM workspace regression suite")
    passed.append("PASS workspace-roundtrip")
    return (f"revision {revision}\nhost {os.uname().release}\n"
            f"cli_sha256 {digest(cli)}\nrootfs_sha256 {digest(image / 'rootfs.ext4')}\n"
            + "\n".join(passed) + "\n")


def installer(template, out, version, package):
    text = template.read_text().replace("@VERSION@", version).replace("@DIGEST@", digest(package))
    script = out / "get-pageroost.sh"
    script.write_text(text)
    subprocess.run(["bash", "-n", script], check=True)
    return script


def pack(tree, archive, epoch):
    # Keep the checkout owner, home path and timestamps out of the archive.
    def normalize(info):
        info.uid = info.gid = 0
        info.uname = info.gname = ""
        info.mtime = epoch
        info.mode = 0o755 if info.isdir() or info.mode & 0o111 else 0o644
        return info

    with archive.open("xb") as f, gzip.GzipFile("", "wb", fileobj=f, mtime=epoch) as stream:
        with tarfile.open(mode="w", fileobj=stream) as tar:
            tar.add(tree, arcname=tree.name, filter=normalize)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--musl", required=True, type=Path)
    parser.add_argument("--kernel-cache", required=True, type=Path,
                        help="Verified Linux source archive and image/{vmlinux,kernel.config}")
    args = parser.parse_args()
    out, musl = args.out.resolve(), args.musl.resolve()
    kernel_cache = args.kernel_cache.resolve()
    os.chdir(ROOT)
    if output("git", "status", "--porcelain"):
        raise SystemExit("Package a clean checkout")
    revision = output("git", "rev-parse", "HEAD")
    epoch = int(output("git", "show", "-s", "--format=%ct", revision))
    version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
    name = f"pageroost-{version}"
    if out.exists():
        raise FileExistsError(out)
    with tempfile.TemporaryDirectory() as work:
        tree = Path(work) / name
        source = Path(work) / f"{name}-source.tar.gz"
        subprocess.run(["git", "archive", "--format=tar.gz", f"--prefix={name}/",
                        "-o", source, revision], check=True)
        with tarfile.open(source) as tar:
            tar.extractall(work, filter="data")
        os.chdir(tree)
        os.environ["CARGO_TARGET_DIR"] = str(Path(work) / "target")
        os.environ["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"] = "rust-lld"
        home = Path.home()
        cargo = Path(os.environ.get("CARGO_HOME") or home / ".cargo")
        paths = release_paths(work, home, cargo)
        os.environ.pop("RUSTFLAGS", None)
        os.environ["CARGO_ENCODED_RUSTFLAGS"] = build_flags(paths)
        subprocess.run(["cargo", "build", "--locked", "--release", "--target", TARGET,
                        "--bins", "-p", "pageroost", "-p", "pr-init",
                        "--features", "pr-init/profile-builds"], check=True)
        tools = tree / "libexec"
        tools.mkdir()
        for tool in ("pageroost", "pr-init", "pr-tool"):
            binary = Path(work) / "target" / TARGET / "release" / tool
            subprocess.run(["install", "-m755", "-s", binary, tools / tool], check=True)
            check_paths(tools / tool, paths)
        if output(tools / "pageroost", "--version") != f"pageroost {version} ({revision})":
            raise ValueError("release version mismatch")
        notices(tree / "third-party", musl)
        linux = guest_kernel(kernel_cache, tree, Path(work))
        (tree / "REVISION").write_text(revision + "\n")
        cache = Path(work) / "kvm"
        prepare_kvm(tree, cache, kernel_cache)
        receipt = kvm_receipt(tree, cache, revision)
        out.mkdir(parents=True, exist_ok=False)
        results = out / "KVM-RESULTS.txt"
        results.write_text(receipt)
        source = Path(shutil.move(source, out / source.name))
        linux = Path(shutil.move(linux, out / linux.name))
        files = [p for p in tree.rglob("*") if p.is_file()]
        (tree / "PACKAGE.sha256").write_text(inventory(tree, files))
        package = out / f"{name}-linux-x86_64.tar.gz"
        pack(tree, package, epoch)
        bootstrap = installer(tree / "scripts/get-pageroost.sh", out, version, package)
        os.chdir(ROOT)
    sums = inventory(out, [package, source, bootstrap, linux, results])
    (out / "SHA256SUMS").write_text(sums)
    print(sums, end="")


if __name__ == "__main__":
    main()
