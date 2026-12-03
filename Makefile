.PHONY: test check emit example estimate-operators

test:
	cargo test --workspace --locked

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings

emit:
	cargo run --locked -p bitlogic --example emit

example:
	cargo run --locked -p bitlogic --example emit

# Resource estimate against Vivado (needs `vivado` on PATH): operator
# benchmarks synthesized out of context, counts printed beside the estimate.
estimate-operators:
	dir=$$(cargo run --locked -q -p bitlogic --example estimate_operators) && \
	vivado -mode batch -nojournal -nolog -source scripts/vivado_operators.tcl -tclargs "$$dir" | \
	grep -E '^(name|[a-z0-9]+ +[0-9]+/)'
