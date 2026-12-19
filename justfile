set windows-shell := ["pwsh", "-NoLogo", "-NoProfile", "-Command"]

# The mbx cargo shim on PATH breaks build scripts with this toolchain (see
# AGENTS.md "Build and verify"), so call rustup's cargo proxy directly and keep
# its output in a separate target directory. Override with WFM_CARGO /
# CARGO_TARGET_DIR if needed.
cargo := env_var_or_default("WFM_CARGO", env_var("USERPROFILE") / ".cargo" / "bin" / "cargo.exe")
export CARGO_TARGET_DIR := env_var_or_default("CARGO_TARGET_DIR", "target-direct")

# List all available recipes (default)
help:
    @just --justfile "{{justfile()}}" --list --unsorted

# Open the GUI window (extra args are passed to the app)
dev *args:
    & '{{cargo}}' run -p app -- {{args}}

# Build the whole workspace
build:
    & '{{cargo}}' build --workspace

# Run all workspace tests
test:
    & '{{cargo}}' test --workspace

# Lint every crate and target with clippy
clippy:
    & '{{cargo}}' clippy --workspace --all-targets -- -D warnings

# Format all code
fmt:
    & '{{cargo}}' fmt --all

# Check formatting without writing changes
fmt-check:
    & '{{cargo}}' fmt --all --check

# Run fmt-check, clippy and test in order
check: fmt-check clippy test
