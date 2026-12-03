# Bitlogic verification

Validated locally on 2026-11-08 with rustc 1.99.0
`b940084d7 2026-09-28`, Cargo 1.99.0 `5f94df478 2026-08-27`,
and Icarus Verilog 12.0. Cargo.lock fixes the Rust dependency versions.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
make emit example
```

The active workspace has 80 tests and 27 doctests (21 compile-fail).

## Native and graph checks

Five `bitlogic/tests/logic.rs` integration tests include independent comparisons
of native Rust and graph evaluation. Cases cover every input of a three-bit
conditional transform, a minimum/flag function, bit slicing/concatenation and
bounded immutable fold expansion. The graph interpreter exhausts all 64 input pairs for
each of eleven binary operations at three bits. Tests also check unsigned wrap
behavior, 64-bit boundaries, oversized shifts, composition identity, mismatched
port shapes, out-of-range input values, and invalid widths/module names.

## Emitted combinational HDL

One Icarus test checks all 128 combinations of a conditional transform against an
independent Verilog oracle. A separate operator test checks 2,725 cases across
one-, three-, and 64-bit arithmetic/bitwise/comparison operations, slices,
concatenation, and shift boundaries. The tests execute generated HDL using
`iverilog -g2012` and `vvp`, require successful exit, and check success markers.
They do not infer clock behavior or physical timing.

## Bounded set example

Two tests in `crates/bitlogic/examples/set.rs` independently check every one of
256 membership bitmaps, eight keys, and four operations (8,192 cases). A Rust
`BTreeSet` oracle supplies the expected next set and pre-operation membership.
One test checks native Rust and IR evaluation; the other checks generated HDL
with Icarus against the oracle's expected values. This includes duplicate inserts,
absent removals, empty/full sets, both boundary keys, and clear for every key.
The example's `test = true` Cargo setting includes these in the workspace tests.

The removed set demo historically passed its native/IR
assertions across a sequence of operations. The `verilog` mode emits `set_step`,
which compiles with `iverilog -g2012 -s set_step`. No state registers are emitted.


## Structured frontend, dependencies and diagnostics

Six tests in `tests/structured.rs` check nested schemas and nominal identities,
field-declaration ordering despite reordered literals, native flatten/reconstruct
round trips, malformed values, typed-evaluation mismatch, bool versus Bits<1>,
whole-struct conditionals, immutable shadowing and qualified type paths. All 256
combinations of a nested state/reset/unused-input fixture match independent
expected values in native Rust, IR and Icarus. Dependency expectations include
conditional predicates and exclude unused inputs; `x ^ x` retains its structural
dependency. Composition tests check nominal mismatch, explicit adapters, both
identity laws and associativity over all sixteen states. Flattening collisions
on both interfaces are rejected. Bounded folds check index values through 255,
zero iterations and accumulator behavior; the set example exercises struct
accumulators. Invalid bit/slice/concat bounds fail during capture.

A macro unit test checks mutation/reference/assignment rejection, invalid
signatures, missing else/early returns, iteration/work limits and validation of
zero-iteration fold bodies, duplicate parameters and generic/non-path calls.
Fourteen compile-fail doctests cover mutation, references, missing fields,
incompatible branches, unsupported leaf types, `ir()` on a multi-input helper,
calls to ordinary Rust functions, reassignment, early return, struct updates,
tuple structs, run-time `[]` indexing and match guards (the enums-with-fields
case was replaced on 2026-11-21 by nested-pattern and `|`-binding cases).
Three executable doctests check pure structured native/IR evaluation and HDL
construction, helper calls over all 256 bytes, and an array/enum register file.

## Calls between logic functions (2026-11-18)

`tests/calls.rs` checks a function built from zero-, one-, two- and three-input
helpers, struct arguments and results, a module-path call, a call inside an `if`
and calls inside an eight-iteration fold. All 256 inputs match an independent
oracle (`format!("{:02X}")`, `count_ones`, wrapping addition) in native Rust,
the IR and Icarus-simulated HDL. It also checks that inlining adds no ports,
that a single-input helper still has its own `ir()`, and that a recursive call
terminates natively but fails during capture with a depth error.

## Arrays, enums and constant folding (2026-11-18)

`tests/arrays.rs` checks a request/response function over a five-entry table
(not a power of two) of `{valid, key, value}` structs: run-time reads with a
4-bit index (every value, including the out-of-range 5..=15), a 1-bit index
that reaches only two entries, `set` with a 2-bit index, a fold-based lookup,
aggregate `==`/`!=`, array literals, repeats and literal indexes. 2,000 random
requests match an oracle written with integer tuples and `Vec` in native Rust,
the IR and Icarus-simulated HDL. Further tests check that constant indexes and
constant writes (directly and inside a fold) build no muxes, that ports are
named by index, and that a 64-bit index far past the end reads zero.

`tests/enums.rs` runs every one of the 768 states of a machine with an
implicit-discriminant enum, a sparse explicit-discriminant enum (4 bits wide,
zero value `Low`), a `[bool; 2]` field, nested `match` on enums, `Bits` consts
and `bool`, alternatives and `_`, against an integer oracle in native Rust, the
IR and Icarus. It also checks encodings, widths, invalid-discriminant
rejection, nominal identity of look-alike enums, first-match-wins on
overlapping/unreachable arms, and the enum comments in emitted Verilog.

Mutations of the run-time read (padding, range check, tree order), `set`
(constant and run-time paths), aggregate `!=`, enum zero values, wildcard
handling and arm order were each applied and each made a test fail. Macro unit
tests and compile-fail doctests cover rejected forms (run-time `[]`, guards,
duplicate discriminants; field-carrying enums are now supported, see below).
Constant folding changes generated netlists, not behavior: the full workspace
suite passes with it.

The [migration audit](pure_functions.md) records the migration gates.

## Enums with fields (2026-11-21)

`tests/adts.rs` runs all 592 states of a machine. Its state includes an enum
with a unit variant, a brace variant, a tuple variant whose field is a sparse
enum (zero value encoded as 1), and a variant that wraps a struct containing an
array. The machine's logic constructs every form, matches with bindings,
renamed fields, `..`, `_` and `|`, compares data-enum values with `==`, and
passes one through a `#[logic]` call. Native Rust, the IR and Icarus all match
an oracle written over raw leaf integers. Further tests check:

- the leaf layout, zero value and `flatten`/`read` round trip of all 37 values;
- that `read` rejects non-canonical inactive fields and invalid discriminants;
- the tag-encoding comments and port names in the Verilog;
- run-time `at` reads from a `[Cmd; 3]`, including the out-of-range zero value,
  in native Rust, the IR and Icarus;
- a `system!` register holding a data enum, in the cycle model and generated
  Verilog;
- rejection of a register whose zero value is not all zero bits;
- that `<` on data enums is an `ir()` error.

Further tests check the lowering cost:

- `==` against a unit variant builds one comparison; disabling the
  known-variant shortcut makes it seven, and the test fails;
- an identity `match` over all four variants builds 9 muxes instead of 13 for a
  priority chain; disabling one-hot selection makes the test fail;
- `matches!` with `|` and `..` agrees with native Rust for all 37 values.

Three implementation mutations each made a test fail: inactive fields built as
0 instead of their zero value, field offsets that ignore the tag leaf, and an
inverted variant test. Compile-fail doctests cover non-logic field types,
nested patterns and bindings in `|` alternatives. Macro unit tests cover
generic and reference-typed variants.

## Values wider than 64 bits (2026-11-21)

`src/bitvec.rs` unit tests check the multi-word add, subtract, not, compare,
shifts and hexadecimal printing against `u128` arithmetic at widths 1, 7, 63,
64, 65, 100, 127 and 128, plus concat and slice across word boundaries.
`tests/wide.rs` then checks:

- 600 random pairs of 100-bit values, biased toward all-ones, zero, small
  values and `a == b + 1`: sum, difference, bitwise mix, both shifts across a
  word, comparisons, a 200-bit `concat` and a 40-bit slice across both the
  operand and the word boundary, in native Rust, the IR and Icarus against a
  `u128` oracle;
- `Bits` words, ordering, `to_u64`, `Debug` and wrapping at a width that is not
  a multiple of 64, and a `const` 128-bit value;
- an enum whose variants carry 96- and 160-bit fields, in native Rust, the IR
  and Icarus, including rejection of a 161-bit leaf value;
- a `system!` with a 96-bit register state (a scalar state, newly supported)
  and a 96-bit parameter, in the native and interpreted cycle models and in
  Icarus, which runs the generated core for three edges.

Compile-fail doctests reject `get()` on a 65-bit value and a 4097-bit width.
Each was checked to compile at 64 and 4096 bits, so the doctests fail for
the intended reason.

The arty_ethernet suite (51 tests, including Vivado xsim) passes, and its
nine generated Verilog files are byte-identical before and after the change. Native simulation is not slower: `≤64`-bit `Bits` operations and
interpreter nodes take single-word paths.

## Tagged-union layout for enums with fields (2026-11-21)

Enums with fields now use one payload leaf as wide as the widest variant,
instead of a leaf per field of every variant. The bits above the current
variant are don't-care. This replaces the layout and the canonical-zero rule
described in [Enums with fields](#enums-with-fields-2026-11-21), and the tests
there were rewritten for it. `tests/adts.rs` (13 tests) checks:

- **The 592-state machine.** Native Rust matches the integer oracle. The IR,
  fed each state's leaves with random bits in every don't-care payload bit
  (about a third of the inputs carry some), decodes to the native result.
  Icarus runs the same padded inputs and its outputs are compared under
  `Schema::valid_bits` masks.
- **Layout.** Payload width, `variant_layout` offsets, the zero value, the
  `flatten`/`read` round trip of all 37 values, and `read` ignoring padding
  while rejecting an invalid field encoding, an invalid tag and an over-wide
  payload. Also `encode_variant`, `decode_variant` and `valid_bits`.
- **Generated Verilog.** The `*_payload` ports and the payload-layout comment.
- **Nested enums with fields.** Payload offsets, and masks that also ignore the
  inner enum's padding.
- **Unknown-value `==` and `!=`.** Every pair of 37 `Cmd` values and of 21
  nested `Outer` values, each with random padding, in the IR and Icarus.
- **Lowering cost.**
  - Rebuilding a `Cmd` variant by variant builds 3 tag muxes and no payload
    mux, and the output payload is the input port.
  - Moving a field shared as the first field of two variants builds only
    1-bit (tag) muxes.
  - `==` against a unit variant is one comparison.
- **Registers.** A `system!` register holding a data enum agrees between the
  native and interpreted cycle models. A data enum whose zero value has a
  nonzero payload is rejected as a register state.

`tests/logic.rs` adds a builder test of the new folds:
- slices through concatenations and slices;
- adjacent slices rejoined;
- a straddling slice;
- don't-care mux operands;
- a mux split that leaves no mux;
- shared nodes.

It also checks 500 random evaluations against an oracle. `tests/wide.rs`
checks a 160-bit payload leaf and its 161-bit rejection.

Five implementation mutations each made at least two tests fail:
- `==` comparing only tags;
- a mux keeping its don't-care operand;
- no mux splitting;
- zero instead of don't-care padding;
- variant field reads taking every payload leaf.

**arty_ethernet.** All 51 tests pass, including Vivado xsim. The step tests now
evaluate the IR on raw leaves with random padding. The book's phase register
is a 4-bit tag plus a 194-bit payload, down from 354 bits of per-field leaves.
Vivado 2025.2 synthesis only (`synth_design`, hierarchy kept, xc7a100t),
before and after:

| | LUTs | FFs |
|---|---|---|
| `book_unit` | 1008 → 895 | 631 → 472 |
| `proto_unit` | 2426 → 2229 | 2001 → 2001 |
| whole design | 4724 → 4415 | 3659 → 3500 |

`proto_unit` has no enums with fields; it gains from node sharing and the new
folds. The other units move by at most 5 LUTs (`feed_unit` 765 → 770,
`tx_unit` 165 → 161). This is a synthesis estimate, not a placed-and-routed or timing result.
The generated RTL changes in every module that the new folds touch.

## Fixed-capacity sets and maps (2026-11-18)

`tests/collections.rs` drives a `fixed_set!` of 43-bit keys with 5 slots (not
a power of two, so `next` wraps by comparison) and a `fixed_map!` keyed by a
two-field struct with 4 slots, each through 3,000 random insert/remove/update
steps with eight or seven distinct keys, so containers fill, replace and
vacate. After every step the slot contents, `next`, membership, `get` and
`count` match an independent model (a `Vec<Option<_>>` with first-vacant
insertion and round-robin replacement) in native Rust and the IR; every fifth
step is also replayed in Icarus. A third test checks index and count widths at
capacities 1, 4, 5 and 256 and round-robin replacement in a full 256-slot set.
Nine mutations of the generated code (vacant-slot preference, replacement
advance, removal, count, wrap, `update` adding, map refresh, `find` ignoring
`valid`, last-match priority) were each applied and each made a test fail;
last-match priority is unobservable through the operations (a key is stored
once), so a hand-built state with a duplicate key checks first-match `find`.
Three compile-fail doctests reject a set with a value type, a map without
one, and capacity 0.

## Clocked systems (2026-11-19)

`tests/system.rs` declares a producer and a consumer joined through a 16-entry
RAM, plus an 8-entry ROM, a struct param, a registered and an unregistered
input, and outputs from registered state, a registered unit output, a
registered input, a param and RAM read data. Over 3,000 cycles of bursty random
input with two reset edges every 1,000 cycles, the generated cycle model
matches an independent integer model (written directly, not from the
declaration) and the IR-evaluated model on every output and on unit state and
RAM contents; the ring fills, drains, and reads an address on the same edge it
is written (read-first). The first 1,500 cycles are replayed against the
generated Verilog under Icarus. A third test checks that a RAM declared wider
than its address signals is reported by `verilog()` and that param defaults
reach the design.

`bitlogic-macros` unit tests accept a declaration using every connection kind
and reject 20 malformed ones (combinational unit outputs into units,
unregistered outputs from units or unregistered inputs, missing, duplicate or
ROM write ports, unknown names, non-name expressions, `..`, a missing or
renamed `state`, reserved and duplicate names, address widths, unknown items).

Nine injected bugs were each applied to the macro or backend: writing before
reading, never updating an input register, ignoring reset in the model,
skipping the input register or the output register in Verilog, reading a RAM
at its write address, and not resetting an output register were caught. Not
preloading the first ROM word or the RAM read data before the first edge
survived: reset edges overwrite both, so neither is observable.

In `arty_ethernet`, the generated core replaced a hand-written `eth_core.v`
and Rust cycle model. Before the hand-written files were deleted, the two
cycle models agreed on every output and every unit state over 526,184 cycles of
random ARP, ICMP, IPv4, beacon and corrupted-FCS traffic with RX-ring overflow
bursts, and the two Verilog cores produced identical `tx_en`, `txd`,
`rx_active` and `tx_frame_toggle` over 63,400 cycles in Vivado xsim.

## Ports (2026-11-23)

`tests/ports.rs` declares a unit that runs read-modify-write passes over a
256-word memory outside the system, through a `port`: read `mem[a]`, wait for
the response, write back `mem[a] + k + 1`, step an LFSR address. Its results
cannot depend on when the other side accepts or answers, so they are checked
against a plain sequential loop (memory contents and the sum of every value
read, allowing for a last pass that has read but not yet written) over 24
trials of 6,000 cycles with an `InOrder` memory of depth 1 to 4 and random
latency up to 24 edges, every third trial with a responder that also stalls
both channels on a random half of the cycles. Every transfer happens only
with both valid and ready high. The IR-evaluated model equals the native one
on all six port signals and every output for 3,000 cycles. The generated
Verilog runs under Icarus for 2,000 cycles with the other side's signals
replayed from the cycle model, and every signal the core drives (the
request while valid, `rsp_ready`, and the outputs, one of them a registered
port signal) is compared before and after each edge; the run makes over
300 transfers. An unconnected port never transfers. The macro accepts a
declaration with a port and rejects 12 malformed ones (missing `request` or
`respond`, either connected twice, wrong arity, a port driving a port, an
unknown port, an unregistered port output, reading a port other than through
its three signals, a duplicate name, a missing `=>`).

Three injected bugs were each caught: a cycle model that transfers requests
without `req_ready`, Verilog that wires `req_ready` to the response-valid
port, and an `InOrder` that offers a response before its latency.

## Clock domains (2026-11-26)

`tests/clocks.rs` declares a FIFO across two domains (10 ns and 13.7 ns, so
their edges never coincide): a producer in `a` writes `37 k + 11` for its
`k`th value into a dual-clock RAM read in `b`, its write pointer crosses into
`b` and the consumer's read pointer into `a` Gray-coded, a flag crosses as a
level, and the consumer in `b` adds each value to a sum and an
order-sensitive hash with a scale from a ROM in `b`.

- Over 20,000 edges of bursty input, with no noise and with synchronizer
  noise of 50 % and 100 %, the consumed stream equals the produced sequence
  exactly (sum and hash against an integer reference written from the
  sequence, more than 2,000 values each run), at most a ring's worth stays
  unconsumed, and the flag crosses.
- The native cycle model equals the IR-evaluated one on every output of
  4,000 edges, with noise.
- The generated Verilog under Icarus, with two free-running clocks and
  resets released after the model's reset edges, equals the cycle model on
  every output after each of 3,000 edges.
- After every `b` edge the Gray-crossed write pointer is a value the
  producer's pointer held in its last eight edges, with and without noise;
  the same pointer crossed with `level` passes without noise and fails
  under it.
- A Gray crossing of a counter that steps by two panics on its first move.
- The schedule orders edges (ties in clock order) and applies ppm.
- The generated file list, the core's clock ports, each instance's clock and
  the constraints file's lines are checked as text.

The generated constraints were applied in Vivado 2025.2 (out of context,
the two clocks created at 10 ns and 13.7 ns): each crossing and the
dual-clock RAM got a datapath-only maximum delay of 10 ns and the Gray
pointers a bus skew (0.77 ns of 10 ns), with no invalid object and no
critical warning; `report_cdc` lists the flag as synchronized (CDC-3), the
two Gray pointers as multi-bit synchronized (CDC-6, expected for Gray
buses), the LUT RAM as a potential read/write collision (CDC-26, which the
pointers rule out) and no unsafe crossing; setup timing was met.

`bitlogic-macros` tests accept the declaration and reject 17 clocked ones:
an item without `in`, an unknown clock, a unit, memory port or output using
another domain's value or an input of another domain, a crossing into its own
domain, from read data, of an unknown kind, into an unknown clock or without
`into`, a duplicate clock, a memory port without `in`, `in` with no clock
declared, a crossing with no clocks, and a period that is not a number.

Two injected bugs were caught by the Icarus comparison: a model
synchronizer of one flip-flop instead of two, and a dual-clock RAM written
on its read clock. The one-clock path is unchanged: every earlier test
passes, and arty_ethernet's trader core generates byte-identical Verilog.

## Resource estimate (2026-12-02)

`tests/estimate.rs` has 20 cases whose LUT, CARRY4, DSP, flip-flop and
block RAM counts are worked out by hand from the 7-series primitives: LUT
trees for 6, 7 and 36 inputs, bitwise logic, 4:1 and 8:1 muxes (the latter
with MUXF7), adders on carry chains with and without operand logic, adding
zero, equality of 12 bits with a variable and with a constant, magnitude
comparison, five multiplication sizes split into DSPs, unused logic,
redundant logic, LUT6_2 pairing, a unit whose constant, self-holding and
unread registers are removed (conservative and optimistic), a unit whose
holds become clock enables, and block RAM / LUT RAM tiling and default
styles. A unit test in `src/estimate.rs` expands 300 random graphs (bitwise
operations, muxes, equality with variables and constants, shifts) into the bit
netlist, simulates each on 16 random inputs and requires the IR interpreter's
value; ignoring a literal's complement in the small-function tables, or
dropping the low index bits when a variable is removed, each make it fail.

Against Vivado 2025.2 (out-of-context synthesis and `opt_design`,
xc7a100ticsg324-1L, `report_utilization` counts): 40 operator modules from
`make estimate-operators`, and the five arty_ethernet designs with 34 unit
instances. Totals: LUTs 44,365 against 43,297 (+2.5%), LUT RAM +3.5%,
flip-flops +4.2%, DSPs 82 and block RAM 322 tiles exactly; single units −30%
to +122% in LUTs. Exact numbers, the method and the limits are in the
[estimate guide](estimate.md). Timing estimates are not compared with
Vivado; nothing here is routed or tested on a board.

## IR printer (2026-12-02)

`ir_text_and_mermaid_show_the_whole_system` (`tests/system.rs`) prints the
two-unit `pipe` system and requires every element and connection line, that
each unit's graph defines a node before any node reads it, two Mermaid
subgraphs, the edges from `ring` into `cons` and from `prod` into `ring`'s
write data, the thick next-state edge into `prod`'s register, that every
edge joins declared nodes, and a single box for a unit left out of the
drawing. The doctest in `text.rs` checks an add and a mux in
`Logic::to_text` and a mux edge in `Logic::to_mermaid`. All five
arty_ethernet designs were printed (3,149 to 11,617 lines of text); no
chart has been rendered by Mermaid itself.

## Build and CI

`make emit` writes `build/select_logic.v`; `make example` prints the HDL example.
The GitHub workflow installs Icarus, checks formatting and Clippy, runs workspace
tests, and emits the HDL example. No remote CI execution is claimed.

## Limits

There is no native/IR-to-HDL formal proof, full-corner/chip signoff, FPGA fit,
board test or electrical validation. Icarus provides functional simulation; it
does not establish correctness for every possible source program or target.

## Example artifact export (2026-11-09)

The examples accept no arguments and write all outputs into retained random
`/tmp` folders. `tests/artifacts.rs` checks distinct persistent directories,
Verilog fidelity, SVG interface labels, mux operand connectivity and an aliased
output in the complete Mermaid circuit graph. All exported HDL modules are
elaborated with Icarus in the local acceptance check. The Makefile consumes the
generated files.
See [artifact contents and commands](example_artifacts.md).
