# Rate-driven compilation: design direction

Status: proposal, 2026-12-01; phase 1 (the resource estimate) partly done
2026-12-02, see [estimate](estimate.md). This document records the direction
agreed in discussion and the questions still open.

## Summary

Users write ordinary Rust step functions and declare only the clocks their
pins must obey. Bitlogic keeps the native Rust function as the reference
behavior and treats everything between the pins as free to rearrange: which
arrays become block RAM, LUT RAM or flip-flops, where pipeline registers go,
which operators are shared across cycles, and what structure carries values
between clock domains. The compiler's first objective is a design that places,
routes and meets timing on the target. Latency is secondary: the compiler
chooses it and reports it.

The contract at the boundary is a **rate**, not a cycle schedule: each
boundary input delivers one value per cycle of its declared clock and each
boundary output must produce one value per cycle of its clock. Internal
latency is free unless a protocol needs a bound.

## Why change

### What the user writes today

`system!` (grammar from `crates/bitlogic-macros/src/system.rs`):

```bnf
system      ::= outer-attr* visibility "mod" IDENT "{" item* "}"
item        ::= outer-attr* decl ";" | connection ";"
decl        ::= "param"  IDENT ":" TYPE [ "=" EXPR ]
              | "clock"  IDENT [ "," "period" "=" NUMBER ]
              | "input"  IDENT ":" TYPE [ domain ] [ "," "registered" ]
              | "output" IDENT ":" TYPE [ domain ] "=" source [ "," "registered" ]
              | "ram"    IDENT ":" TYPE "," "addr_bits" "=" INT [ style ]
              | "rom"    IDENT ":" TYPE "," "addr_bits" "=" INT "," "contents" "=" EXPR [ style ]
              | "unit"   IDENT ":" TYPE [ domain ] "=" PATH "(" unit-input ")" [ "," "pipeline" ]
              | "port"   IDENT ":" TYPE "=>" TYPE [ domain ]
              | "cross"  IDENT ":" TYPE "=" ( "gray" | "level" ) "(" source ")" "into" IDENT
connection  ::= "write"   IDENT "(" source "," source "," source ")" [ domain ]
              | "read"    IDENT "(" source ")" [ domain ]
              | "request" IDENT "(" source "," source ")"
              | "respond" IDENT "(" source ")"
domain      ::= "in" IDENT
style       ::= "," "style" "=" ( "distributed" | "block" )
source      ::= IDENT ( "." IDENT )*
```

Much of this surface is implementation choice the user must make by hand:

- **Memories.** `ram`/`rom` declarations, positional `write mem(enable,
  address, data)` and `read mem(address)` statements, the special member
  `mem.rdata`, and `style = distributed | block`.
- **Crossings.** The user picks `gray` or `level` for every value that moves
  between clock domains.
- **Pipelining.** `, pipeline` applies one rewrite rule (registers on a
  multiply's operands and product) and only where the unit can hold its state
  while they fill.

`arty_ethernet` uses these heavily: about 128 `ram`, 27 `rom`, 42 `unit`,
21 `cross`, 6 `clock` and 1 `port` declarations across its projects. Each one
is a decision about hardware placement written into the program.

### What blocks optimization

Today's semantics are cycle-exact: a value at a given cycle is part of the
meaning. That forbids most transformations that make a large design fit:
mapping an array to a RAM with read latency, adding pipeline stages to meet a
clock period, or reusing one multiplier over several cycles. The existing
`pipeline` rule works around this only in the narrow case where the unit can
stall.

## Goals and non-goals

Goals:

- Programs are plain Rust: `#[logic]` functions over `LogicValue` types.
- A minimal API surface: declare clocks, pins, step functions and external
  variable-latency resources; nothing about RAM kinds, crossings or registers.
- An intermediate representation that passes may rewrite freely to use the
  target's resources.
- **Place-and-route feasibility first**: complicated logic that fits and meets
  timing on the board.

Non-goals for now:

- Minimizing latency.
- Choosing clock frequencies automatically; the user declares them.
- Precise pin timing inside the compiled region; that stays at the edge.

## Semantics contract

1. **Reference behavior.** For every unit, the native Rust step function
   `step(state, inputs) -> (state, outputs)` defines the meaning. The IR
   interpreter and every generated implementation must agree with it.
2. **Boundary clocks.** Each `input` and `output` belongs to a declared clock.
   An input delivers one value on every cycle of its clock; an output
   produces one value on every cycle of its clock. There is no
   valid/ready at the pins. Qualifiers such as MII `rx_dv` are ordinary data.
3. **Rate is mandatory.** The compiled design must sustain the boundary rate.
   If it cannot (a dependency chain longer than the available budget, too many
   accesses to one memory per value), compilation fails and names the
   operation or memory responsible.
4. **Latency is free and reported.** Between an input and an output the
   compiler may insert any number of cycles. It reports the chosen latency L
   for each output.
5. **Optional latency bounds.** Where a protocol needs a response within a
   bound (an I²C ACK in the next bit slot, USB bus turnaround), the user states
   it on the output, for example `, latency <= 2`. The compiler must meet it or
   fail.
6. **External resources keep handshakes.** `port` remains for things with
   variable latency outside the design (a DDR controller), with valid/ready as
   today.

Exact pin timing (MII/RMII sampling, a UART bit clock, DDR PHY) belongs in a
small fixed-timing adapter at the edge, which the compiler does not touch. This
extends the existing rule that pads and clocking belong to the user's top
module.

## Clock domains

### How domains interact

Each clock domain runs independently; domains communicate only at defined
boundaries. Standard boundary structures:

| What crosses | Structure | Today |
|---|---|---|
| A slow single-bit flag | 2–3 flip-flop synchronizer | `cross ... = level(...)` |
| A counter or pointer | Gray code then synchronizer | `cross ... = gray(...)` |
| A stream of data | Dual-clock FIFO: RAM written in one domain, read in the other, Gray-coded pointers | Built by hand from `ram` and `cross` |
| An occasional value | Request/acknowledge handshake | Built by hand |

In the new model the compiler chooses the structure for every value that moves
between declared clocks. The user writes no `cross`.

### Related and unrelated clocks

The processing budget per boundary value depends on whether the clocks share
a source.

- **Related clocks** come from one oscillator (for example a 100 MHz core and a
  25 MHz interface from the same clock generator). Edges stay locked, so a
  100 MHz core gets exactly 4 cycles per 25 MHz value. No FIFO is needed: the
  slow side updates on every fourth core cycle.
- **Unrelated clocks** come from different crystals (MII `rx_clk` from the PHY
  versus the board oscillator). Two effects make the budget inexact:
  - *Drift.* Crystals are typically accurate to about ±100 ppm. A 100 MHz core
    running 100 ppm slow against a 25 MHz clock running 100 ppm fast sees
    4 × (1 − 10⁻⁴) / (1 + 10⁻⁴) ≈ 3.9992 core cycles per value on average.
  - *Jitter.* Each value enters the core through a synchronizer whose delay is
    2 or 3 core cycles depending on edge alignment, so consecutive values can
    arrive 3 or 5 core cycles apart.

  The compiler therefore schedules for the worst case (fewer than 4 cycles per
  value, with margin) and inserts a dual-clock FIFO that absorbs jitter and
  drift. The FIFO stays bounded only if the core keeps up on average. Inside
  the core, the compiler generates valid/ready logic from the FIFO; the user
  never sees it.

The user declares which clocks are related. A possible form:

```rust
clock mii, period = 40;          // unrelated: its own source
clock core = mii * 4;            // related: derived from mii, exact budget of 4
```

### The clock ratio is the compiler's budget

Because the pins have no back-pressure, the compiler can only spread work over
several cycles when the processing clock is faster than the boundary clock.
With a 100 MHz core behind 25 MHz MII there are 4 cycles per nibble to spend
on reusing an operator, waiting for a block RAM read, or splitting a long
path. With equal clocks there is no reuse, only pipelining. The user's clock
declarations therefore control how much logic can fit.

## Proposed surface

```rust
bitlogic::system! {
    pub mod rx {
        clock mii, period = 40;      // boundary clock: the board fixes this
        clock core, period = 10;     // processing clock: 4-cycle budget
        input  rxd: Mii in mii;      // one value per mii cycle
        output frame: Frame in mii;  // latency chosen and reported
        unit parse: ParseState in core = parse(ParseIn { state, rxd });
    }
}
```

Memory is an array in a unit's state, read and written with ordinary `at` and
`set`:

```rust
#[derive(Clone, Copy, LogicValue)]
struct ConsState { ring: [Bits<8>; 16], rd: Bits<4>, sum: Bits<16> }

#[logic]
fn consume(i: ConsIn) -> ConsOut {
    let x = i.state.ring.at(i.state.rd);
    let ring = i.state.ring.set(i.wr_addr, i.wr_data);
    ...
}
```

| Today | Proposed |
|---|---|
| `ram`, `rom`, `style = ...` | Arrays in state and constant arrays; the compiler chooses the implementation |
| `write mem(...)`, `read mem(...)`, `mem.rdata` | `at` / `set` in the step function |
| `cross ... = gray(...)` / `level(...)` | Inferred from use across declared clocks |
| `unit ..., pipeline` | Automatic pipelining to the declared period |
| `clock`, `input`, `output`, `unit`, `param`, `port` | Kept |
| — | Optional `latency <= N` on outputs; related-clock declarations |

## Intermediate representation

Today `Operation` (`crates/bitlogic/src/ir.rs`) is a flat bit-level graph:
`Input`, `Constant`, `Not`, `Binary`, `Mux`, `Slice`, `Concat`, `Shift`, `Mul`
and `Reg` (a pipeline register added by `crate::pipeline`). Array `at`/`set`
are lowered to mux trees and comparisons while the graph is built, so array
structure is gone before any pass could see it.

Changes:

- **Keep structure until late lowering.** Add array read and write operations
  (and memory objects that own an array's storage) so a pass can decide
  between flip-flops, LUT RAM and block RAM. Keep `Mul` structured for DSP
  mapping, as today.
- **Make time explicit in the IR.** A schedule assigns each operation a cycle
  within its unit's budget; `Reg` already exists as the register primitive.
- **Lower last.** Mux trees, RAM instances, FIFOs and synchronizers are
  produced only after mapping and scheduling decisions are made.

## Passes

1. **Resource and timing estimator.** LUTs, flip-flops, block RAM, DSP and
   approximate logic depth per unit, calibrated against Vivado reports from
   `arty_ethernet`'s existing builds. This shows why a design does not fit
   before any other pass exists.
2. **Memory mapping.** For each array: flip-flops, LUT RAM (asynchronous read)
   or block RAM (registered read), and ROMs for constant arrays. Read latency
   is absorbed by scheduling. Constraints: ports per cycle (true dual-port
   block RAM gives two; more needs copies or flip-flops), read-during-write
   ordering that preserves the step function's meaning, and reset (see open
   questions). A per-target cost table chooses among legal options; an
   optional hint remains an override, never a requirement.
3. **Pipelining and retiming** to the declared clock period.
4. **Resource sharing** across cycles when the estimate exceeds the target and
   the clock ratio leaves budget.
5. **Crossing insertion.** Synchronizers, Gray pointers or dual-clock FIFOs
   between declared clocks, chosen by use, with the constraints generated as
   today.
6. **Vivado feedback.** Run synthesis and implementation, read utilization and
   timing reports, and adjust mapping, pipelining and sharing.

### The limit set by state feedback

Each step reads the state the previous step wrote. A long path through that
loop cannot be pipelined across steps; it can only be spread over several
cycles of the budget, lowering throughput. Complicated logic will fall back to
multi-cycle execution here, and the rate check (contract item 3) reports when
it no longer fits.

## Verification

The approach stays close to today's:

- The native Rust function remains the oracle; the IR interpreter must match
  it.
- Each output of a generated design equals the native output stream **delayed
  by the reported latency L**. This is a cycle-by-cycle comparison shifted by L,
  so existing native/IR/Icarus harnesses carry over without scoreboards.
- Every legal implementation choice is exercised: each array under each legal
  memory mapping, each design with and without pipelining and sharing, with
  identical shifted results required.
- Unrelated-clock boundaries reuse `tests/clocks.rs`' approach: real
  independent clocks in Icarus and synchronizer noise in the cycle model.
- Deliberately injected bugs (a missing read-during-write bypass, a wrong
  schedule offset, a synchronizer removed) must be caught, as in the existing
  mutation checks.
- Physical claims come only from Vivado reports, never from simulation.

## Migration

- Run the new model alongside `system!`; nothing is removed until a real
  design has moved.
- Move `arty_ethernet` one project at a time, comparing utilization, timing
  and board results against the current build.
- Retire `ram`/`rom`, `write`/`read`, `cross` and `pipeline` once inference
  covers every use in `arty_ethernet`. Their `tests/system.rs` and
  `tests/clocks.rs` scenarios become array-based equivalence tests.

## Roadmap

| Phase | Work | Acceptance |
|---|---|---|
| 1 | Resource and timing estimator | Estimates within a stated tolerance of Vivado on existing `arty_ethernet` builds. Resources done 2026-12-02 (totals within 5%, single units −30% to +122%, [estimate](estimate.md)); timing open |
| 2 | Structured array operations in the IR; memory mapping | Existing RAM/ROM scenarios rewritten as arrays pass under every legal mapping; a migrated project uses no more block RAM/LUTs than today |
| 3 | Rate/latency contract, boundary clocks, crossing inference | Shifted-stream equivalence with related and unrelated clocks; generated CDC constraints pass Vivado `report_cdc` |
| 4 | Automatic pipelining and resource sharing | Designs that fail timing or do not fit today close on the Arty |
| 5 | Vivado feedback loop | Automatic adjustment from reports on at least one `arty_ethernet` project |

Target: the Arty A7-100T (Xilinx 7-series) first, where Vivado and real
designs exist. Other targets (IHP CMOS5L, generic ASIC) follow through
per-target cost tables.

## Open questions

- **Reset of large arrays.** Unit state resets to zero; block RAM, LUT RAM and
  SRAM cannot be cleared in one cycle. Options: (a) large arrays do not reset
  and read as unknown until written; (b) a generated clearing sequence that
  lengthens reset by N cycles; (c) a type-level marker such as
  `Uninit<[T; N]>` stating the behavior, not the implementation. Leaning (c).
- **Units.** Unit inputs currently read only registered values so units can be
  evaluated in any order. With latency freedom, units could become plain
  function calls within one step, and `unit` might not be needed. Keep it for
  now.
- **Syntax for related clocks and latency bounds.**
- **More than one write per cycle** to one array: copies, banking, or fall
  back to flip-flops.

## Related work

- Google XLS: a Rust-like language, an IR, and a scheduler that pipelines to a
  target clock period.
- CIRCT / Calyx: compiler infrastructure and an IR for accelerator generators.
- Dynamatic: dynamically scheduled high-level synthesis with elastic circuits.

Bitlogic's distinguishing points are ordinary Rust as the source with the
native function as the oracle, and the existing practice of checking every
generated form against independent expectations.
