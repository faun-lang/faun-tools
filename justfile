# List the recipes
[private]
default:
    @just --list --unsorted

# Run every test, or those of the packages given
test *packages="--workspace":
    cargo test --locked {{ packages }}

# Write what the tests expect, then review the diff
bless:
    FAUN_BLESS=1 cargo test --locked --workspace

# Format everything
fmt:
    cargo fmt --all
    just --fmt
    nixfmt flake.nix

# Check formatting and lint
check:
    cargo fmt --all -- --check
    just --fmt --check
    nixfmt --check flake.nix
    cargo clippy --locked --workspace --all-targets -- -D warnings

# Move to Faun's newest main
update:
    cargo update faun-frontend
