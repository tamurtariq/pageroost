check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked

doctor:
    sh scripts/delegated.sh doctor

smoke:
    sh scripts/delegated.sh smoke
