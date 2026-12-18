set windows-shell := ["pwsh", "-NoLogo", "-NoProfile", "-Command"]

# List all available recipes (default)
help:
    @just --justfile "{{justfile()}}" --list --unsorted

# Open the GUI window (extra args are passed to the app)
run *args:
    cargo run -p app -- {{args}}

# Build the whole workspace
build:
    cargo build --workspace

# Run all workspace tests
test:
    cargo test --workspace

# Lint every crate and target with clippy
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Format all code
fmt:
    cargo fmt --all

# Check formatting without writing changes
fmt-check:
    cargo fmt --all --check

# Run fmt-check, clippy and test in order
check: fmt-check clippy test
