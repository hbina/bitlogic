# The IR and how to print it

bitlogic has no AST after compile time. `#[logic]` reads the function's
syntax tree once, in the proc macro, and generates code that builds a
**dataflow graph** when run. `system!` collects those graphs, with the
memories, registers and boundary signals around them, into a **`Design`**.
Everything after that (the interpreter, the cycle model, the Verilog, the
resource estimate, the pipeline pass) reads these two levels.

```
#[logic] fn step(i: In) -> Out { ... }   Rust source
        │ proc macro: the only syntax-tree stage
        ▼
step::ir() -> Logic                      a DAG of bit-vector nodes, one cycle, no clock
        │ system! { ... }
        ▼
my_system::design() -> Design            units, memories, registers, boundary, clocks
```

## Level 1: `Logic`, one step function

A `Logic` is a list of nodes, each a width and an `Operation` (`ir.rs`):
`Input`, `Constant`, `Not`, `Binary` (and, or, xor, add, sub, eq, ne, lt, le,
gt, ge), `Mux`, `Slice`, `Concat`, `Shift` (by a constant), `Mul` and `Reg`
(the operand one cycle ago; only the pipeline pass adds it). Operands always
come before the nodes that read them, so the list is in dataflow order.

Lowering removes everything that looks like a program:

- `if` and `match` become `Mux` nodes: both sides are computed, one is
  selected.
- `let` names disappear; a name is an edge to the node that computes it.
- Calls to other `#[logic]` functions are inlined.
- Structs, enums and arrays become leaf ports; the input and output `Schema`
  keeps their shape, so the graph can still be evaluated on Rust values. A
  run-time array index becomes a mux tree (`at`) or a mux per element
  (`set`).
- The builder folds operations on constants and gives identical operations
  one node, so equal subexpressions are shared.

## Level 2: `Design`, one `system!`

A `Design` (`system.rs`) lists params, inputs, memories, units, writes,
reads, ports, clocks, crossings and outputs. Each unit is one `Logic` plus a
register for its `state`: every cycle the graph reads the state and the
unit's connections and computes the next state and its other outputs.
Connections name their `Source`: a param, an input, a unit's state register,
a unit's combinational output, a memory's read register, a port signal or a
crossing. Time exists only at this level.

## Printing it

| Call | Output |
|---|---|
| `logic.to_text()` | One graph: input leaves, nodes, output leaves |
| `design.to_text()` or the generated `my_system::ir_text()` | The structure, then every unit's graph |
| `design.structure_text()` | The structure alone |
| `logic.to_mermaid()` | One graph as a Mermaid flowchart |
| `design.to_mermaid(None)` | A Mermaid flowchart: a subgraph per unit with its whole graph, and the registers, memories and boundary between them |
| `design.to_mermaid(Some(&["cons"]))` | The same, with only the named units drawn in full; the others are one box |

`cargo run --example ir -- [text|structure|mermaid [unit...]]` prints the
`system!` of `tests/system.rs` (a producer and a consumer joined through a
RAM, with a ROM). For another system, call the same functions on its
`design()`. Open the `.mmd` file in a Mermaid viewer (GitHub, VS Code,
mermaid.live) or render it with `mmdc -i system.mmd -o system.svg`. The
chart raises Mermaid's edge and text limits in its front matter, but
units of thousands of nodes are still slow to lay out, so draw those one
at a time.

### Reading the text

The structure lists each element as `system!` declares it, and each
connection with what drives it:

```
system pipe
  clock clk (one domain; reset rst)
  param cfg: ir::Cfg
    cfg.step: Bits<8> = 3
    cfg.enable: bool = 1
  input ctl: ir::Ctl, registered
  ram ring: Bits<8> x 16 words (addr_bits 4), style distributed, read latency 1
  unit prod: ir::ProdState
    state register prod.state <- next state
    in cfg <- cfg (param)
    in rd <- cons.state.rd (state register)
  write ring: enable prod.we (combinational), address prod.waddr (combinational), data prod.wdata (combinational)
  read ring: address cons.raddr (combinational) -> ring.rdata next cycle
  output odd: bool = cons.odd (combinational), registered
```

Each unit's graph follows. `%i: w = op ...` is node `i`, `w` bits wide;
operands are `%` references to earlier nodes. Nodes no output depends on are
left out and counted in the header.

```
unit prod step function
  7 inputs, 5 outputs, 17 nodes
    %0: 4 = input state.wr
    %6: 4 = input rd
    %7: 4 = const 1
    %8: 4 = add %0, %7
    %9: 1 = eq %8, %6
    %12: 1 = and %10, %11
    %13: 4 = mux %12 ? %8 : %0
    output state.wr = %13
    output we = %12
```

`mux c ? a : b` is `a` when `c` is 1; `concat a (high), b (low)`; `slice
%v[hi:lo]`; `mul.s` is a signed multiply; `reg %a` is a pipeline register.

### Reading the chart

Shapes: parallelograms are params, flags are inputs, double-bordered boxes
outputs (of the system, and of each unit's graph), cylinders memories, grey
boxes units' state registers, and rounded boxes a unit's input leaves. The
thick `next` edges carry each unit's next state into its register. Edges
into a unit are labelled with the input leaf they drive; edges into a memory
with the port (write enable, write address, write data, read address); a
mux's operands with `select`, `1` and `0`; a concat's with `high` and `low`.

## What this IR cannot yet express

[Rate-driven compilation](rate_driven_compilation.md) needs three things this
IR lacks: arrays that survive lowering (they become mux trees, so a pass
cannot move them to block RAM), registers and delays as ordinary edges a pass
can add (time is fixed in `Design`, with `Reg` only from the pipeline pass),
and a `Design` that is a graph rather than a record of named wires.
