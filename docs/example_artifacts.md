# Example HDL and diagrams

Run any example with no arguments:

```sh
cargo run --locked -p bitlogic --example emit
cargo run --locked -p bitlogic --example set
cargo run --locked -p bitlogic --example crc
```

Each invocation creates a unique `/tmp/bitlogic-<module>-<random>` folder and
prints its absolute path on stdout. Cargo build messages stay on stderr.
Directories persist after the process exits, until removed by the user or the
system's temporary-file cleanup. `/tmp` is used even if `TMPDIR` points elsewhere.
Arguments are rejected; no demo, trace, output selection or parameter mode runs.

| File | Contents |
|---|---|
| `<module>.v` | Generated combinational Verilog interface and continuous-assignment implementation |
| `block.svg` | Browser-viewable module block with every input/output port and bit width |
| `circuit.mmd` | Complete Mermaid flowchart of the typed IR: constants, operators, labeled operands, widths and output connections |

The module names are `select_logic`, `set_step` and `crc4`.
The circuit graph includes all captured nodes, including unused expressions;
it is an unoptimized structural view. Larger graphs may need a Mermaid viewer
that honors the supplied edge/text limits. The SVG remains small and can be
opened directly without network access or rendering dependencies.

Build scripts can capture the printed folder and copy the Verilog they need:

```sh
artifacts=$(cargo run --locked -p bitlogic --example crc)
iverilog -g2012 -s crc4 -o /tmp/crc4.vvp "$artifacts/crc4.v"
```

`make emit` and `make example` export the select example.

`estimate_operators` is different: it writes 40 small operator modules,
`list.txt` and their resource estimates (`estimate.tsv`) into a new
`/tmp/bitlogic-estimate-operators-*` folder for `make estimate-operators`,
which synthesizes them in Vivado; see the [estimate guide](estimate.md).

`ir` prints a `system!`'s IR to standard output instead of writing files:
`cargo run --example ir -- [text|structure|mermaid [unit...]]`; see the
[IR guide](ir.md).
