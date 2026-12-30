"""Run with ./pageroost serve --workspace-root ./examples and the Python runtime."""
import time
import uuid

from client import call, session


def main():
    h = call("create", name="save-" + uuid.uuid4().hex[:12],
             runtime="python", workspace="python", ttl_s=120,
             idle_ms=1000, snapshot_ms=5000)
    try:
        build = session(h, "run", id=1, tool="build", timeout_ms=10000)
        if build["state"] != "exited" or build["exit"] != 0:
            raise RuntimeError(build)
        deadline = time.monotonic() + 45
        while True:
            info = session(h, "stats")
            if info["checkpointed"]:
                break
            if info["snapshot_failed"] or time.monotonic() > deadline:
                raise RuntimeError(info)
            time.sleep(.25)
        session(h, "heartbeat")
        print(f"{h['name']} checkpointed")
        status = session(h, "resume")
        if status["boot_id"] != h["generation"] or status["latest"] != 1:
            raise RuntimeError(status)
        print(f"Verified restore in {status['resume_us']/1000:.1f} ms")
        test = session(h, "run", id=2, tool="test", timeout_ms=10000)
        if test["state"] != "exited" or test["exit"] != 0:
            raise RuntimeError(test)
        print(test["stdout"], test["stderr"])
    finally:
        session(h, "destroy")


if __name__ == "__main__":
    main()
