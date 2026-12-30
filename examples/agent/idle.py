"""Run beside ./pageroost serve --workspace-root ./examples as the same ordinary user."""
import time
import uuid

from client import call, session


def main():
    name = "idle-" + uuid.uuid4().hex[:12]
    task = call("create", name=name, workspace="python", runtime="python",
                ttl_s=60, idle_ms=1000)
    try:
        build = session(task, "run", id=1, tool="build", timeout_ms=10000)
        if build["state"] != "exited" or build["exit"] != 0:
            raise RuntimeError(build)
        deadline = time.monotonic() + 5
        while not session(task, "stats")["suspended"]:
            if time.monotonic() > deadline:
                raise TimeoutError("guest did not suspend")
            time.sleep(.25)
        session(task, "heartbeat")
        print(f"{name} suspended with a live lease")
        result = session(task, "resume")
        if result["boot_id"] != task["generation"] or result["latest"] != 1:
            raise RuntimeError("unexpected guest generation or job ID")
        print(f"Resume and status probe took {result['resume_us']/1000:.2f} ms")
        test = session(task, "run", id=2, tool="test", timeout_ms=10000)
        if test["state"] != "exited" or test["exit"] != 0:
            raise RuntimeError(test)
        print(test["stdout"], test["stderr"])
    finally:
        # Only discard this demo's private workspace. Respect an in-flight job.
        session(task, "destroy")


if __name__ == "__main__":
    main()
