default:
    @just --list

build-py:
    uv sync
    uv run maturin develop

test-rust:
        cargo test --exclude lib-ramis --workspace --locked --all-features --all-targets
        cargo test --exclude lib-ramis --workspace --locked --all-features --doc
        cargo test -p lib-ramis --no-default-features --locked --all-targets
        cargo test -p lib-ramis --no-default-features --locked --doc
        RUSTFLAGS="--cfg shuttle" cargo test --release --locked -p ramis --features bounded

test-py: build-py
    uv run pytest

test: test-rust test-py

# checks wether the tests notice if the code is broken
mutants:
    cargo mutants -p ramis -p ramis-core -p ramis-schedule -j 4 -o target

lint:
    cargo +nightly fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    uv run ruff check python
    uv run ruff format
    uv run ruff format --check python
    uv run pyright

docs:
    cargo +nightly docs-rs -p ramis
    cargo +nightly docs-rs -p lib-ramis

hack:
    cargo hack --feature-powerset check

check: lint docs hack
