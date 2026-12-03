# Bitlogic

**Last updated: 2026-12-02.** An untimed Rust DSL for pure bit-vector
transformations: `F: Input -> Output`. Write immutable expressions and return a
complete struct, capture a typed expression graph, then interpret it or emit
combinational Verilog. The native function remains callable. `system!`
composes step functions, RAMs, ROMs and valid/ready ports to things outside
it (such as a DRAM controller) into a system of one or more clock domains,
with declared crossings between them, and generates both its cycle model and
its Verilog (with synchronizers and timing constraints); clock generation,
reset sequencing and pad integration belong in the user's top module.
`Logic::estimate` and `Design::estimate` predict the Xilinx 7-series resources
a graph or a whole system will use, in seconds, without running Vivado.
`Logic::to_text`, `Design::to_text` (`my_system::ir_text()`) and
`Design::to_mermaid` print the IR a function or a whole `system!` became.

```rust
use bitlogic::{logic, bits, Bits, LogicValue};

#[derive(Clone, Copy, LogicValue)]
struct State { counter: Bits<8>, enabled: bool }

#[logic]
fn step(current: State) -> State {
    State {
        counter: if current.enabled { current.counter + bits::<8>(1) }
                 else { current.counter },
        enabled: current.enabled,
    }
}

let input = State { counter: bits(255), enabled: true };
let ir = step::ir().unwrap();
assert_eq!(ir.evaluate_typed::<_, State>(input).unwrap().counter.get(), 0);
let verilog = ir.to_verilog("step").unwrap();
```

## Run

Install Rust with edition 2024 support and Icarus Verilog (`iverilog`, `vvp`).
The workspace is tested with rustc/Cargo 1.99.0 and Icarus 12.0; an older minimum
Rust version has not been established. Cargo.lock fixes dependency versions.

```sh
cargo test --workspace --locked
cargo run --locked -p bitlogic --example emit
cargo run --locked -p bitlogic --example set
cargo run --locked -p bitlogic --example crc
cargo run --locked -p bitlogic --example estimate_operators
cargo run --locked -p bitlogic --example ir -- [text|structure|mermaid [unit...]]
make check
make emit
```

Each example takes **no arguments**, generates every artifact in a fresh random
`/tmp/bitlogic-<module>-...` directory, and prints that directory's absolute path.
The files persist after exit: `<module>.v` contains the generated module and its
implementation, `block.svg` shows the interface and port widths, and `circuit.mmd`
contains the complete IR circuit graph. Open the SVG directly in a browser or
render the Mermaid file with a Mermaid viewer. There are no demo runs or output-format switches.
`make emit example` uses the same artifact export. See the [artifact guide](docs/example_artifacts.md).
The `ir` example is the exception: it prints a demo `system!`'s IR to
standard output, as text (default), structure only, or a Mermaid flowchart
(`mermaid`, optionally drawing only the named units in full); see the
[IR guide](docs/ir.md).

The [set example](crates/bitlogic/examples/set.rs) implements contains, insert,
remove, and clear for keys `0..=7` using an eight-bit membership bitmap. The caller
owns the state; emitted HDL exposes current-state and next-state ports. See the
[set interface](docs/bitlogic.md#bounded-set-example) for operation encodings.

The [CRC example](crates/bitlogic/examples/crc.rs) computes CRC-8 of exactly four
bytes using polynomial `0x07`, initial value zero, MSB-first input and no reflection
or final XOR. The first byte occupies bits `31:24`; leading zero bytes count.
Its 32-step bounded fold expands into combinational logic with no registers,
byte counter or framing controls. Independent native/IR/HDL tests check its
polynomial behavior; running it exports the circuit artifacts.

## Source layout

| Crate | Responsibility |
|---|---|
| [`bitlogic`](crates/bitlogic/src/lib.rs) | Fixed-width values, typed IR, interpretation, composition, combinational Verilog, and the [`system!`](crates/bitlogic/src/system.rs) runtime and Verilog backend |
| [`bitlogic-macros`](crates/bitlogic-macros/src/lib.rs) | Pure expression capture and structured-value derivation |

The [pure structured-function migration](docs/pure_functions.md) replaces the
mutable frontend. Struct schemas, typed evaluation, dependencies, nominal
composition and all examples are migrated.

## Status

| Feature | Status | Evidence/scope |
|---|---|---|
| Rust frontend | Partial | Immutable owned input/output values, nested structs, fixed-length arrays (literal and run-time `at`/`set` indexing), fieldless enums and [enums with fields](docs/bitlogic.md#enums-with-fields) (tagged-union layout: one payload as wide as the widest variant, don't-care padding, tag-aware `==`; construction and `match` with field bindings), `const` and variant paths, value conditionals, bounded folds and inlined calls between `#[logic]` functions (any arity); native/IR/Icarus agreement over all 256 inputs of a call test, 2,000 array requests, all 768 states of an enum machine and all 592 states of a data-enum machine (inputs with random payload padding) against integer oracles, and `==` over every pair of 37 and 21 data-enum values with random padding (tests/adts.rs); documented subset |
| Fixed-capacity sets and maps | Verified | `fixed_set!`/`fixed_map!` generate a container module (find, contains, get, insert, update, remove, count, store) for any key/value type and capacity 1..=256; 3,000-step random sequences on a 43-bit-key set (5 slots) and a struct-keyed map (4 slots) match an independent slot model in native Rust, the IR and Icarus; nine macro mutations caught; widths checked at capacities 1, 4, 5 and 256 |
| Clocked systems (`system!`) | Verified | One declaration of params, registered/unregistered inputs, RAMs, ROMs, units and outputs generates a typed cycle model (`clock`, `reset`) and Verilog (core, unit wrappers, ROMs, RAM); `tests/system.rs`: a producer/consumer pair through a RAM plus a ROM matches an independent integer model and the IR for 3,000 cycles and Icarus for 1,500 cycles, including mid-run resets and same-address read/write collisions (its RAM declared `style = distributed`, a LUT RAM with the read register in the fabric; `block` and the default leave the choice to Vivado's `ram_style`); ROMs take the same `style` as Vivado's `rom_style` on the read register (`rom_style_marks_the_read_register`: the attribute only where declared, the cycle model and Icarus equal to the unstyled system's for 1,500 cycles; in arty_ethernet's `bytelm`, Vivado 2025.2, xc7a100t, `style = block` moved a 384x1024 and a 4096x24 ROM that synthesis had built from LUTs into block RAM); 22 rejected declarations; clock domains (`tests/clocks.rs`): a FIFO across 10 ns and 13.7 ns clocks with Gray pointers both ways, a level flag, a dual-clock RAM and a ROM keeps the produced sequence exactly with and without synchronizer noise, matches the IR edge by edge, and matches Icarus with two real clocks on all 3,000 edges; a Gray-crossed pointer always arrives as a value it held while a bit-by-bit one tears under noise; a Gray source that jumps stops the model; the generated constraints applied in Vivado (datapath-only maximum delays, bus skew, `report_cdc` with no unsafe crossing); 17 rejected clocked declarations; two injected bugs (one synchronizer flip-flop, RAM written on the read clock) caught; seven injected backend/macro bugs caught, two unobservable after reset; replaces arty_ethernet's hand-written core with identical outputs (see [verification](docs/verification.md#clocked-systems-2026-11-19)) |
| System ports | Verified | `port p: Req => Rsp` with `request`/`respond` connections: request and response channels with valid/ready handshakes to the outside, unregistered into units; cycle model with a pluggable `Responder` (`Unconnected`, `InOrder` with depth and latency) and a `PortCycle` record per port; `tests/ports.rs`: a read-modify-write client over an external memory matches a sequential loop under 24 trials of random depth 1..=4, latency up to 24 and random two-sided stalls, the IR model equals native, and the Verilog matches the cycle model under Icarus for 2,000 cycles with the other side replayed; 12 rejected declarations; three injected bugs caught (see [ports](docs/bitlogic.md#ports), [verification](docs/verification.md#ports-2026-11-23)); no board evidence |
| Pipelined units | Partial | `unit ..., pipeline` ([docs](docs/bitlogic.md#pipelined-units)): one rule, a register on each multiply operand and product; the unit holds its state for the register depth, only while the derived stall condition holds. `tests/pipeline.rs`: the same step function with and without `pipeline` gives the same 500+ products while the pipelined `Mult` phase takes 3 cycles; `Native`, `Interpreted` and Icarus agree for 2,000 cycles with resets; registers fed by a changing input, or reaching a non-state output, are refused; a unit without multiplies is unchanged. arty_ethernet trader engine (two 48×8 products, Vivado 2025.2, xc7a100t, 100 MHz): derived condition `state.phase.tag == 3` (`Decide`), latency 2; six DSP48E1s with AREG/BREG and PREG absorbed; worst path through them +1.25 ns (−1.47 ns with the products combinational), core clock WNS +0.174 ns (worst path outside the engine); the hold is folded into each state field's own keep mux, so the build uses 10,063 synthesized LUTs and 10,142 flip-flops against 10,102 and 10,106 for the shift-and-add version on master (a shared hold enable cost 12,353 and 10,766). The cycle model's stall check reads only the inputs the condition uses and reuses its result while the state is unchanged; the trader's reference comparison takes 735 s against 708 s without `pipeline`. On the board (Arty A7-100T, 2026-11-27): the 16 hardware tests, ping and six capture replays pass, every decision equal to the reference in order. One rule only |
| Resource estimate | Partial | `Logic::estimate` / `Design::estimate` ([docs](docs/estimate.md)): LUTs, LUT RAM, flip-flops, CARRY4s, DSPs and block RAM per unit and memory, from a whole-design bit netlist swept like synthesis (constant, duplicate and unread registers; clock enables; DSP register absorption) and covered by a 6-input LUT mapper with MUXF7/F8 and LUT6_2 pairing. Against Vivado 2025.2 out-of-context synthesis (xc7a100t, 2026-12-02): all five arty_ethernet designs LUTs +2.5%, LUT RAM +3.5%, flip-flops +4.2%, DSPs and block RAM exact (82, 322 tiles); single units −30% to +122% in LUTs; 40 operator benchmarks (`make estimate-operators`) exact for adders, comparisons and most muxes. `tests/estimate.rs`: 20 hand-counted cases; 300 random graphs' bit netlists simulated against the IR interpreter (two injected bugs caught). Timing (`levels`, `delay_ns`) not calibrated; no board or routed-design evidence |
| Constant folding | Verified | Operations on constants become constants, identical operations share a node, constant-condition, equal-operand and don't-care-operand muxes disappear, muxes of concatenations split at part boundaries, slices fold through concatenations and adjacent slices rejoin, and `match`es over distinct constants mux only arms that differ, while graphs are built (tests/logic.rs fold test; tests/adts.rs node counts: rebuilding a data enum muxes only the tag, and a field shared by two variants moves with no mux); constant array indexes build no muxes (tests/arrays.rs); full workspace suite passes unchanged |
| Multiplication and signed values | Verified | `*` (wrapping), `mul_wide`/`smul_wide` (full unsigned/two's complement products), signed `slt`/`sle`/`sgt`/`sge` and arithmetic `sar` ([docs](docs/bitlogic.md#multiplication-and-signed-values)); `tests/mul.rs`: 800 random 25×18, 16-bit, 64-bit and 1-bit cases biased to 0, ±1 and the extremes match an `i128` oracle in native Rust, the IR and Icarus; 400 100-bit and 64×60 cases likewise; 2048×2048 → 4096-bit products checked by identity; `bitvec` multiply against `u128` at widths 1..=128. Vivado 2025.2 out of context (xc7a100t, 10 ns): a 25×18 signed product is one DSP48E1 with no LUTs, the wrapper's operand and product registers absorbed (AREG/BREG/PREG; MREG too with a second stage), pulse-width slack 6.1 ns; a 48×32 product is six DSP48E1s and 107 LUTs, +4.3 ns. No board evidence |
| Bit-vector IR and composition | Verified | Independent truth tables, all eleven three-bit binary operations, composition identities, port-shape/value errors, and width boundaries in integration tests; values up to 4096 bits (`tests/wide.rs`: 600 random 100/200-bit cases of arithmetic, comparison, shifts, concat and slice across word boundaries match a `u128` oracle in native Rust, the IR and Icarus; a 96-bit `system!` register and parameter simulate in the cycle model and Icarus) |
| Combinational Verilog | Partial | Icarus checks 128 conditional-transform combinations and 2,725 operator/boundary cases; no synthesis or board evidence |
| IR printer | Partial | `Logic::to_text`, `Design::to_text`, `Logic::to_mermaid`, `Design::to_mermaid` and the generated `ir_text()` ([docs](docs/ir.md)); `tests/system.rs` `ir_text_and_mermaid_show_the_whole_system` checks every element and connection line of a two-unit system, that each unit's nodes are defined before they are read, the Mermaid subgraphs and memory/register edges, and that every edge joins declared nodes. Printed all five arty_ethernet designs (3,149 to 11,617 lines of text). The Mermaid charts have not been rendered by Mermaid |
| Pure structured interfaces | Verified | Six structured integration tests, schema round trips, nominal composition laws, dependency expectations, and twenty-one compile-fail examples; complete returned values |
| Bounded set example | Verified | Native Rust, IR, and Icarus match a `BTreeSet` oracle for all 8,192 state/key/operation combinations; eight-key universe, caller-owned storage |
| Fixed-width CRC example | Verified | `cargo test --locked -p bitlogic --example crc`: native Rust, IR and generated HDL under Icarus match independent polynomial division for 4,131 four-byte messages, including every single-bit input; finite functional evidence |
| Example artifact export | Verified | All three examples emit Verilog, SVG and full Mermaid graphs into unique persistent `/tmp` directories; bundle connectivity test and Icarus elaboration of exported modules/wrappers |

`cargo test --workspace --locked`: **105 tests and 28 doctests pass** (21 compile-fail).
`cargo fmt --all --check`, Clippy with warnings denied, and `make emit example`
pass locally. CI runs the same Rust and HDL checks; no remote execution is claimed.
Exact scope is in [verification](docs/verification.md).

The examples export artifacts without arguments.

- [x] Establish an independent bitlogic workspace with locked dependencies.
- [x] Capture pure Rust expressions and complete structured results into typed graphs.
- [x] Preserve native Rust evaluation and type checks.
- [x] Validate complete returned values and supported immutable syntax.
- [x] Interpret and compose typed expression graphs.
- [x] Generate and functionally verify combinational HDL.
- [x] Implement and exhaustively verify a bounded set example.
- [x] Generate all example HDL/diagram artifacts into random `/tmp` directories without CLI modes.
- [x] Add a fixed-four-byte combinational CRC-8 example with independent native/IR/HDL checks.
- [x] Allow `#[logic]` functions to call other `#[logic]` functions (inlined, any arity).
- [x] Add fixed-length arrays with run-time indexing, fieldless enums with `match`, `const` paths and constant folding.
- [x] Generate fixed-capacity sets and maps with `fixed_set!` and `fixed_map!`.
- [x] Compose step functions, RAMs and ROMs into one-clock systems with `system!` (cycle model and Verilog from one declaration).
- [x] Clock domains in `system!`: units, pins, ports and memory ports per domain, dual-clock RAMs, Gray and level crossings, a multi-clock cycle model with edge schedules and synchronizer noise, and generated CDC constraints.
- [x] Connect systems to variable-latency outside resources through valid/ready `port`s, with responder models for the cycle model.
- [x] Replace mutable ports with pure structured functions, derived schemas, typed composition and dependency inspection.
- [x] Add enums with fields (tag plus per-variant leaves), variant construction and `match` bindings.
- [x] Store enums with fields as tagged unions (shared payload, don't-care padding, tag-aware `==`).
- [ ] Extend the supported Rust subset and composition ergonomics.
- [ ] Extend formal checking to frontend semantics and add optimization passes.
- [ ] Rate-driven compilation: plain Rust plus declared clocks, with memory mapping, pipelining, sharing and clock crossings chosen by the compiler ([design proposal](docs/rate_driven_compilation.md)).
  - [ ] Phase 1: resource and timing estimate. Resources calibrated against Vivado ([estimate](docs/estimate.md)); timing not yet.

## Limits

A circuit has one owned input and one complete output; helpers called from other
`#[logic]` functions may take several. Values are `bool`, unsigned
`Bits<1..=4096>`, non-generic enums (fieldless, or with fields), fixed-length arrays,
and nested non-generic named structs deriving `LogicValue`. Enums with fields are a
tag plus one payload as wide as the widest variant (at most 4096 bits), fields
packed from bit 0 in declaration order (no niche filling, no reordering to align
fields that differ in position); payload bits above the current variant are
don't-care, so raw leaf vectors of equal values may differ (compare decoded values
or `Schema::valid_bits`-masked leaves). Their `match`
patterns bind fields to plain names only (no nested patterns or bindings in `|`
alternatives), and a call is a tuple-variant constructor exactly when its last path
segment starts with an uppercase letter. A `match` over distinct variants or
constants whose last arm has a pattern assumes a valid scrutinee: an invalid enum
encoding (impossible in native Rust) selects an unspecified value, not the last arm. Mutation, references, calls to ordinary
Rust functions, early returns, struct-update shorthand, ordinary loops, tuples,
`if let`, match guards, run-time `[]` indexing and arbitrary leaf types are
unsupported. Run-time array reads past the end return the zero value.
A `system!` memory's element must be a single leaf for `verilog()`; the cycle
model accepts struct and array elements, which `verilog()` then rejects (wide
`Bits` words unpacked with a `fold` work in both).
`fixed_set!`/`fixed_map!` containers hold at most 256 entries, use only
combinational logic (cost grows linearly with capacity), and are generated per
key/value/capacity rather than generic.
Values are at most 4096 bits wide (`MAX_WIDTH`). Generic code over a width needs the
bound `Width<N>: Storage`; `Bits::get` returns a `u64` and exists only for N ≤ 64
(`words()`/`to_u64()` work at any width). Literals in logic bodies (`bits::<N>(v)`)
take a `u64` value; wider constants are built with `concat`.
`system!` has one clock, or several declared domains each with its own
synchronous reset to zero (each unit's state enums must list a
zero-discriminant variant first); values move between domains only through
declared crossings (a Gray-coded counter that steps by at most one per source
edge, or bits synchronized one by one) and dual-clock RAMs, and the generated
constraints assume the domains are not in asynchronous clock groups. Memories have one write and
one read port, read-first, one cycle of latency, a single-leaf element type and
1..=24 address bits. Connections are names only (no constants or arithmetic);
unit inputs take only registered values, and a unit's combinational outputs
reach only memory ports and registered outputs. Generated module names
(`<unit>_unit`, `<rom>_rom`, `bitlogic_sdp_ram`) are not prefixed by the system,
so two systems in one design must not share unit or ROM names. Width mismatches
are reported by `verilog()` rather than during Rust compilation.
Immutable shadowing is allowed. Bounded folds have expansion/work limits.
Arithmetic wraps at the declared width. `Bits<N>` is unsigned: signed
arithmetic is limited to `smul_wide`, the signed comparisons and `sar` (there
is no signed type, no division and no variable shift amount). A `#[logic]`
multiply is combinational: the DSP registers it can use come from registers
around it in the surrounding module or `system!`, or from `unit ...,
pipeline`, whose one rule (registers on a multiply's operands and product)
applies only where the unit can hold while they fill. Some schema and bit-bound errors are
reported by `ir()` rather than during Rust compilation. Diagrams describe IR
structure and integration boundaries, not placed gates or physical routing.
Structural dependencies are conservative, and nominal type identities are local to a Rust process.

The IR is acyclic and combinational. State is explicit in input/output structs;
registers belong in the surrounding module or a `system!`. Types do not establish clock-domain
safety, electrical correctness, protocol correctness or efficient hardware.
Physical pin connections remain the top module's responsibility.

The set example has a fixed eight-key universe; it does not provide dynamically
allocated storage or arbitrary key types.

The CRC example handles exactly four bytes with one fixed CRC variant; it has no
streaming interface or checksum comparison. No CRC synthesis area or timing
measurements are claimed.

The resource estimate is an estimate: per-unit LUT counts differ from Vivado
by up to −30%/+122% on arty_ethernet, its timing figures are uncalibrated, and
SRL inference, FSM re-encoding, retiming and place-and-route effects are not
modeled ([estimate limits](docs/estimate.md#limits)).
No FPGA fit, foundry-deck DRC/LVS, power signoff, board test or manufactured
hardware validation is claimed.
