"""M27 source smoke test. Start ./pageroost serve --workspace-root ./examples first."""
import time
import uuid

from client import ApiError, call, session


def wait_for(handle, field):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        info = session(handle, "stats")
        if info["snapshot_failed"] or not info.get("adaptive_idle"):
            raise RuntimeError("unexpected policy or checkpoint failure")
        if info[field]:
            return info
        time.sleep(.1)
    raise TimeoutError(field)


def run(handle, number, tool):
    result = session(handle, "run", id=number, tool=tool, timeout_ms=10000)
    if (result["state"] != "exited" or result["exit"] != 0
            or result["id"] != number or result["boot_id"] != handle["generation"]):
        raise RuntimeError(result)
    return result


def main():
    opts = dict(name="adaptive-" + uuid.uuid4().hex[:12], workspace="python",
                runtime="python", ttl_s=120, idle_ms=500, adaptive_idle=True)
    try:
        invalid = call("create", **opts)
    except ApiError as error:
        if str(error) != "invalid_snapshot_ms":
            raise
    else:
        session(invalid, "destroy")
        raise RuntimeError("adaptive mode accepted a missing snapshot delay")

    task = call("create", snapshot_ms=2000, **opts)
    try:
        run(task, 1, "build")
        wait_for(task, "suspended")
        run(task, 2, "test")
        # A quick return normally delays the second checkpoint. Memory
        # pressure can override this, so report the state without assuming it.
        time.sleep(2.5)
        info = session(task, "stats")
        print("After 2.5 s:", "checkpointed" if info["checkpointed"] else
              "suspended" if info["suspended"] else "warm")
        wait_for(task, "checkpointed")
        session(task, "heartbeat")
        if not session(task, "stats")["checkpointed"]:
            raise RuntimeError("heartbeat unexpectedly woke the session")
        reply = session(task, "resume")
        if reply["boot_id"] != task["generation"] or reply["latest"] != 2:
            raise RuntimeError("guest identity or job history changed")
        result = run(task, 3, "test")
        if run(task, 3, "test") != result:
            raise RuntimeError("duplicate tool request was not replayed")
        print(f"Verified restore in {reply['resume_us']/1000:.1f} ms")
    finally:
        session(task, "destroy")
    if any(h["name"] == task["name"] for h in call("list")):
        raise RuntimeError("session still present")
    print("PASS adaptive lifecycle")


if __name__ == "__main__":
    main()
