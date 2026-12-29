"""Shared controller settings for the M3 baseline and M4 comparisons."""

POLICIES = {"A": "observe", "B": "observe", "C": "declared", "D": "timer", "S": "shadow"}
# Adaptive arms use identical code paths, including the cache veto.
LIMITS = {
    "E": (1024, 3000),  # M3
    "F": (832, 5000),
    "G": (704, 6000),
    "H": (832, 3000),   # Cap alone
    "I": (1024, 5000),  # Delay alone
}
POLICIES.update(dict.fromkeys(LIMITS, "adaptive"))


def settings(arm):
    if arm in LIMITS:
        cap, idle = LIMITS[arm]
        return {"max_balloon_mib": cap, "idle_ms": idle}
    return None
