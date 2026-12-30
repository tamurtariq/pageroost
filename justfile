check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked
    python3 -m unittest discover -s bench/m2
    python3 -m unittest discover -s bench/m3
    python3 -m unittest discover -s bench/m5
    python3 -m unittest discover -s bench/m6
    python3 -m unittest discover -s bench/m7
    python3 -m unittest discover -s bench/m8
    python3 -m unittest discover -s bench/m9
    python3 -m unittest discover -s bench/m10
    python3 -m unittest discover -s bench/m11
    python3 -m unittest discover -s bench/m12
    python3 -m unittest discover -s bench/m13
    cargo test --locked -p pr-init --features profile-builds

# Opt-in trusted Linux integration check. Requires a built coding image and idle slots.
m15-workspaces:
    python3 -m unittest discover -s tests/m15
    python3 -I tests/m15/live.py

m14-sessions:
    python3 -I tests/m14/sessions.py

m10-guest:
    bash scripts/m10-build.sh

m7-guest:
    bash scripts/m7-build.sh

adaptive-guest:
    bash scripts/m3-build.sh

m4-session:
    bash scripts/m4-session.sh

coding-guest:
    bash scripts/m2-build.sh

doctor:
    sh scripts/delegated.sh doctor

smoke:
    sh scripts/delegated.sh smoke

guest:
    bash scripts/firecracker.sh
    bash guest/build.sh
    cargo build --locked --release -p pageroost
