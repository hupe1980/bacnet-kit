# List the available recipes.
default:
    @just --list

# Build the default workstation CLI.
build:
    cargo build --locked

# Read a simulated temperature on loopback.
demo:
    cargo run --locked -- demo

# Format the library, CLI, and firmware fixture.
fmt:
    cargo fmt --all
    cd checks/cortex-m4 && cargo fmt

# Check formatting without changing files.
fmt-check:
    cargo fmt --all --check
    cd checks/cortex-m4 && cargo fmt --check

# Run Clippy across all host targets and features.
lint:
    cargo clippy --locked --all-targets --all-features -- -D warnings

# Test the default, all-feature, std-only, and core-only configurations.
test:
    cargo test --locked
    cargo test --locked --all-features
    cargo test --locked --no-default-features
    cargo test --locked --no-default-features --features std

# Build the Rust API reference with warnings treated as errors.
docs:
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --all-features --no-deps

# Check advisories, licences, bans and sources (needs cargo-deny).
deny:
    cargo deny check

# Run the checks that need nothing but Rust and cargo-deny.
check: fmt-check lint test docs deny

# Test against independent BACnet/IP implementations (needs Docker).
peers *PEER:
    python3 tests/peers/run.py {{ PEER }}

# Test against all peers and write the results into the documentation.
peers-page:
    python3 tests/peers/run.py --page site/content/docs/status.md

# Test Secure Connect against scripted hubs and bacnet-stack (needs Docker and uv).
sc:
    cargo build --locked --all-features
    uv run tests/test_sc_credentials.py
    BACNET_SC_PEERS=1 uv run tests/test_sc_hub.py

# Check the allocator-free library for thumbv7em-none-eabihf.
embedded-check:
    cargo check --locked --no-default-features --target thumbv7em-none-eabihf

# Run the responder on an emulated Cortex-M4 (needs qemu-system-arm).
firmware:
    cd checks/cortex-m4 && cargo run --locked --release

# Preview the Zola landing page and field guide with live reload.
site:
    cd site && zola serve

# Check internal links and build the static site.
site-build:
    cd site && zola check --skip-external-links && zola build
