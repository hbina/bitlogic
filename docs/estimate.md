# Resource estimate

`Logic::estimate()` and `Design::estimate()` predict what Vivado will use for
a step function or a whole `system!`, in a few seconds and without running
Vivado: LUTs, LUT RAM, flip-flops, CARRY4s, DSP48E1s and block RAM, per unit
and per memory, plus the deepest register-to-register path in LUT levels.
It is phase 1 of [rate-driven compilation](rate_driven_compilation.md): the
cost model later passes will optimize against. Target: Xilinx 7-series
(calibrated on an Artix-7, xc7a100ticsg324-1L, Vivado 2025.2).

```rust
let e = my_system::design()?.estimate()?;
for (unit, est) in &e.units {
    println!("{unit}: {} LUTs, {} FFs", est.resources.luts, est.resources.ffs);
}
println!("total: {:?}", e.total.resources);
```

## How it works

1. **Bits.** Every unit's step function is expanded into an and-inverter
   graph (AIG) in the context of the whole design: params are constants, and
   units, memories, crossings and boundary registers are connected as
   `Design::verilog` connects them. Gates are shared by structure, and gates
   over at most six signals also by function (a 64-bit truth table): equal
   functions are one gate, and a gate that is constant or equal to one of its
   inputs disappears.
2. **Cells.** Additions and subtractions of more than four bits become carry
   chains (one LUT per bit, four bits per CARRY4); chains of additions become
   trees of 3-input adders. Magnitude comparisons are carry chains whose
   stages read up to five signals; wide equality ANDs groups of six signals on
   a carry chain. Multiplications use DSP48E1s once both operands have at
   least 5 bits and their widths sum to at least 20 (17-bit slices of the
   longer operand, 24 or 25 bits of the shorter per row), otherwise LUT
   adders. AND, OR and XOR chains are rebalanced as trees of full LUTs.
3. **Sweeping, as synthesis does.** Registers whose input is zero are
   removed (repeatedly, since removing one can make others zero), registers
   with the same input are merged, and anything that reaches no output, port
   or kept register is dropped (unread unit outputs, state, memories).
4. **Registers.** Mux branches that keep a register's value become its clock
   enable when at least four registers share the enable (no LUT for the
   hold). Registers fed by a DSP product or read only by DSP operands are
   absorbed into the DSP (PREG, AREG/BREG).
5. **LUT mapping.** A priority-cut mapper covers the AIG with 6-input LUTs:
   depth first, then area flow within the required depth, then exact local
   area recovery. A 2:1 mux of two LUTs can use a MUXF7 and a mux of two
   MUXF7s a MUXF8, at no LUT cost. Small LUTs that share an input and read at
   most five signals together are counted as one, as Vivado's utilization
   counts LUT6_2 pairs.
6. **Memories.** Block RAM is tiled from RAMB18/RAMB36 configurations with the
   fewest 18 Kb units; LUT RAM from RAM32M (32 deep, 6 bits) and RAM64M (64
   deep, 3 bits) plus its read register. Without a `style`, RAMs of 64 words
   or more go to block RAM and ROMs to LUT logic built from their contents,
   which is what Vivado did with arty_ethernet's memories.

`Options` exposes the choices calibration made: how constant registers are
found (`Conservative`, the default, or `Optimistic`, which also removes a
register that only ever feeds back its own value), cuts kept per node (8) and
the clock-enable fanout threshold (4).

## Calibration (2026-12-02)

Two comparisons with Vivado 2025.2, both out-of-context synthesis followed by
`opt_design`, against `report_utilization`'s counts (LUTs after its LUT6_2
pairing).

### Operators

`make estimate-operators` (needs `vivado` on `PATH`) builds 40 combinational
modules with `cargo run --example estimate_operators`, synthesizes each and
prints the estimate beside Vivado. On 2026-12-02 the LUT counts match exactly
for every adder, magnitude comparison and equality of 4 to 64 bits, for
comparisons with constants of 12 bits, and for 4:1 to 64:1 muxes except 32:1
(68 against 72); DSP counts match for every multiplication from 10 x 10 to
48 x 32. Larger differences: LUT multiplications below the DSP threshold
(9 x 9: 100 against 80; 4 x 16: 33 against 64), the LUTs beside multi-DSP
products (32 x 32: 64 against 47), and chains of four or eight additions
(32 against 44, 64 against 76). Carry chains around multiplications and
adder trees are counted differently (Vivado: 12 CARRY4s for 8 additions of
16 bits, the estimate 16).

### arty_ethernet designs

All five `system!` designs of arty_ethernet (ethernet, deepplus,
deepplus_trader, deepplus_ddr, bytelm; 34 unit instances, about 43,000 LUTs
in all) were estimated from their `Design` and their `Design::verilog()` was
synthesized; units are compared with their instance in
`report_utilization -hierarchical`. The comparison harness lives outside this
repository because it depends on arty_ethernet; it estimates each
`eth_core::design()` / `bytelm_core::design()`, writes its Verilog, and runs
`synth_design -mode out_of_context` and `opt_design` on it. Estimating all
five designs takes 3.2 s (release build).

| All five designs | Estimate | Vivado | Error |
|---|---:|---:|---:|
| LUTs | 44,365 | 43,297 | +2.5% |
| LUT RAM | 1,672 | 1,616 | +3.5% |
| Flip-flops | 37,863 | 36,328 | +4.2% |
| DSP48E1 | 82 | 82 | 0 |
| Block RAM tiles | 322 | 322 | 0 |

Per unit (LUTs, estimate / Vivado; the small `cycles` counters are left out,
as Vivado does not report them as instances in most designs; flip-flops are
within 5% for 23 of these 29 units and at most 22% over):

| Design | rx | proto | feed | orders | book | engine | lm | req | tx |
|---|---|---|---|---|---|---|---|---|---|
| ethernet | 224/188 | 1836/1193 | 712/741 | | 863/946 | | | | 222/153 |
| deepplus | 223/194 | 1835/1176 | 904/729 | 791/748 | 3315/2394 | | | | 222/153 |
| deepplus_trader | 224/191 | 1842/1167 | 904/724 | 791/749 | 3048/2110 | 3041/2621 | | | 223/155 |
| deepplus_ddr | 254/207 | 1837/1186 | 805/799 | 978/937 | 919/728 | | | | 222/153 |
| bytelm | 249/211 | 1835/1181 | | | | | 13411/19011 | 247/111 | 223/157 |

So the totals are close, but single units range from −30% to +122%: the
estimate is good for budgeting a design and comparing alternatives, not yet
for predicting one unit exactly.

## Limits

- **Per-unit spread.** Units built mostly from decoding and comparison logic
  (proto, req, tx: +40% to +120%) are overestimated: Vivado's logic
  optimization goes further than structural and small-function hashing.
- **Clock enables.** Vivado used no clock enable at all in bytelm's `lm`
  (52% of its sampled registers hold through their LUT), while it used one
  for 90% of `proto`'s; no fanout threshold explains both, so `lm` is
  underestimated by 30%.
- **Timing is not calibrated.** `levels` counts LUT levels on the mapped
  netlist; `delay_ns` adds nominal -1 speed-grade LUT, net, carry, DSP and
  block RAM delays. Neither has been compared with routed timing.
- **Not modeled:** shift-register (SRL) inference, FSM re-encoding, retiming,
  register duplication, logic Vivado moves across unit boundaries, and
  place-and-route effects (placement-time LUT combining, routing).
- **Counted after synthesis**, as `report_utilization` reports it after
  `opt_design`; a routed design's counts differ somewhat.
- The carry, DSP and memory rules are fitted to the cases above (one device
  family, one Vivado version).

## Verification

`tests/estimate.rs` checks 20 cases with counts worked out by hand from the
7-series primitives (LUT trees, carry chains, MUXF7, constant comparisons,
DSP splits, removed and enabled registers, block RAM and LUT RAM tiling,
memory styles). A unit test in `src/estimate.rs` expands 300 random graphs of
bitwise operations, muxes, equalities with variables and constants, and
shifts into the bit netlist, simulates it on 16 random inputs each and
requires the IR interpreter's result; ignoring a literal's complement in the
truth tables, or dropping the low index bits when a variable is removed, each
make it fail.
