.PHONY: test check emit example

test:
	cargo test --workspace --locked

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings

emit:
	cargo run --locked -p bitlogic --example emit

example:
	cargo run --locked -p bitlogic --example emit
