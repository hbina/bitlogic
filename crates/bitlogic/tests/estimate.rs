//! Resource estimates: each case has a LUT, carry, DSP, register or block
//! RAM count worked out by hand from the 7-series primitives.
use bitlogic::estimate::{ConstantRegisters, MemoryImpl, Options};
use bitlogic::{Binary, Bits, Builder, LogicValue, NodeId, bits, logic};

fn inputs(b: &mut Builder, n: usize, width: u16) -> Vec<NodeId> {
    (0..n)
        .map(|i| b.input(&format!("i{i}"), width).unwrap())
        .collect()
}

fn reduce(b: &mut Builder, op: Binary, xs: &[NodeId]) -> NodeId {
    xs[1..]
        .iter()
        .fold(xs[0], |acc, &x| b.binary(op, acc, x).unwrap())
}

#[test]
fn six_inputs_fit_one_lut() {
    let mut b = Builder::default();
    let xs = inputs(&mut b, 6, 1);
    let y = reduce(&mut b, Binary::And, &xs);
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 1);
    assert_eq!(e.levels, 1);
}

#[test]
fn seven_inputs_take_two_levels() {
    let mut b = Builder::default();
    let xs = inputs(&mut b, 7, 1);
    let y = reduce(&mut b, Binary::And, &xs);
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 2);
    assert_eq!(e.levels, 2);
}

#[test]
fn wide_parity_is_a_lut_tree() {
    // 36 inputs: six LUTs of six, then one LUT over their outputs.
    let mut b = Builder::default();
    let xs = inputs(&mut b, 36, 1);
    let y = reduce(&mut b, Binary::Xor, &xs);
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 7);
    assert_eq!(e.levels, 2);
}

#[test]
fn bitwise_logic_is_one_lut_per_bit() {
    // (a & b) | c over 16 bits: three inputs per output bit.
    let mut b = Builder::default();
    let xs = inputs(&mut b, 3, 16);
    let ab = b.binary(Binary::And, xs[0], xs[1]).unwrap();
    let y = b.binary(Binary::Or, ab, xs[2]).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 16);
    assert_eq!(e.levels, 1);
}

#[test]
fn four_way_mux_is_one_lut_per_bit() {
    let mut b = Builder::default();
    let sel = b.input("sel", 2).unwrap();
    let xs = inputs(&mut b, 4, 8);
    let s0 = b.slice(sel, 0, 1).unwrap();
    let s1 = b.slice(sel, 1, 1).unwrap();
    let lo = b.mux(s0, xs[1], xs[0]).unwrap();
    let hi = b.mux(s0, xs[3], xs[2]).unwrap();
    let y = b.mux(s1, hi, lo).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 8);
    assert_eq!(e.levels, 1);
}

#[test]
fn an_adder_is_one_lut_per_bit_on_a_carry_chain() {
    let mut b = Builder::default();
    let xs = inputs(&mut b, 2, 8);
    let y = b.binary(Binary::Add, xs[0], xs[1]).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 8);
    assert_eq!(e.resources.carry4, 2);
}

#[test]
fn logic_before_an_adder_shares_its_luts() {
    // (a ^ c) + b: each bit's propagate LUT also takes c (three inputs).
    let mut b = Builder::default();
    let xs = inputs(&mut b, 3, 16);
    let ac = b.binary(Binary::Xor, xs[0], xs[2]).unwrap();
    let y = b.binary(Binary::Add, ac, xs[1]).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.carry4, 4);
    // 16 propagate LUTs; each also gives its carry's generate input `a ^ c`
    // on its second output.
    assert_eq!(e.resources.luts, 16);
}

#[test]
fn adding_zero_costs_nothing() {
    let mut b = Builder::default();
    let a = b.input("a", 8).unwrap();
    let z = b.constant(8, 0u64).unwrap();
    let y = b.binary(Binary::Add, a, z).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources, Default::default());
}

#[test]
fn equality_compares_three_bit_pairs_per_lut() {
    // 12 bit pairs: four LUTs of three pairs, then one AND.
    let mut b = Builder::default();
    let xs = inputs(&mut b, 2, 12);
    let y = b.binary(Binary::Eq, xs[0], xs[1]).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 5);
    assert_eq!(e.levels, 2);
}

#[test]
fn magnitude_comparison_uses_a_carry_chain_over_bit_pairs() {
    let mut b = Builder::default();
    let xs = inputs(&mut b, 2, 16);
    let y = b.binary(Binary::Lt, xs[0], xs[1]).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 8);
    assert_eq!(e.resources.carry4, 2);
}

#[test]
fn multiplications_use_dsp_blocks() {
    let cases = [
        (16, 16, 32, false, 1),
        (24, 17, 41, false, 1),
        (25, 18, 43, true, 1),
        (48, 8, 56, false, 3),
        (48, 32, 80, false, 6),
    ];
    for (wa, wb, w, signed, dsp) in cases {
        let mut b = Builder::default();
        let a = b.input("a", wa).unwrap();
        let c = b.input("b", wb).unwrap();
        let y = b.mul(a, c, w, signed).unwrap();
        b.output("y", y).unwrap();
        let e = b.finish().unwrap().estimate();
        assert_eq!(e.resources.dsp, dsp, "{wa}x{wb}");
    }
}

#[test]
fn unused_logic_is_free() {
    let mut b = Builder::default();
    let xs = inputs(&mut b, 2, 32);
    let _unused = b.binary(Binary::Add, xs[0], xs[1]).unwrap();
    b.output("y", xs[0]).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources, Default::default());
}

// -- designs -------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct CountState {
    count: Bits<8>,
    /// Never written: always zero.
    stuck: Bits<8>,
    /// Holds its value forever (only ever its own value).
    held: Bits<8>,
    /// Written but never read: synthesis removes it.
    unread: Bits<8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct CountIn {
    state: CountState,
    go: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct CountOut {
    state: CountState,
    value: Bits<8>,
}

#[logic]
fn counter(i: CountIn) -> CountOut {
    let s = i.state;
    CountOut {
        state: CountState {
            count: if i.go {
                s.count + bits::<8>(1)
            } else {
                s.count
            },
            stuck: bits::<8>(0),
            held: s.held,
            unread: s.count ^ s.unread,
        },
        value: s.count ^ s.stuck ^ s.held,
    }
}

bitlogic::system! {
    mod counting {
        input go: bool;
        unit c: CountState = counter(CountIn { state, go });
        output value: Bits<8> = c.value, registered;
    }
}

#[test]
fn registers_that_cannot_change_or_are_unread_are_removed() {
    let design = counting::design().unwrap();
    let e = design.estimate().unwrap();
    let (_, unit) = &e.units[0];
    // `count` stays; `stuck` is zero and `unread` feeds nothing. `held` only
    // ever feeds back its own value: kept unless assumed constant.
    assert_eq!(unit.resources.ffs, 16);
    assert_eq!(unit.resources.carry4, 2);
    let optimistic = design
        .estimate_with(&Options {
            constant_registers: ConstantRegisters::Optimistic,
            ..Options::default()
        })
        .unwrap();
    assert_eq!(optimistic.units[0].1.resources.ffs, 8);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct RingState {
    wr: Bits<10>,
    rd: Bits<10>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct RingIn {
    state: RingState,
    data: Bits<18>,
    small: Bits<8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct RingOut {
    state: RingState,
    we: bool,
    waddr: Bits<10>,
    wdata: Bits<18>,
    raddr: Bits<10>,
    swaddr: Bits<4>,
    swdata: Bits<8>,
    sraddr: Bits<4>,
    swaddr6: Bits<6>,
    sraddr6: Bits<6>,
}

#[logic]
fn ring(i: RingIn) -> RingOut {
    let s = i.state;
    RingOut {
        state: RingState {
            wr: s.wr + bits::<10>(1),
            rd: s.rd + bits::<10>(3),
        },
        we: true,
        waddr: s.wr,
        wdata: i.data,
        raddr: s.rd,
        swaddr: s.wr.slice::<4>(0),
        swdata: i.small,
        sraddr: s.rd.slice::<4>(0),
        swaddr6: s.wr.slice::<6>(0),
        sraddr6: s.rd.slice::<6>(0),
    }
}

bitlogic::system! {
    mod rings {
        input data: Bits<18>;
        input small: Bits<8>;
        ram big: Bits<18>, addr_bits = 10;
        ram tiny: Bits<8>, addr_bits = 4;
        ram unused: Bits<8>, addr_bits = 4;
        unit r: RingState = ring(RingIn { state, data, small });
        write big(r.we, r.waddr, r.wdata);
        read big(r.raddr);
        write tiny(r.we, r.swaddr, r.swdata);
        read tiny(r.sraddr);
        write unused(r.we, r.swaddr, r.swdata);
        read unused(r.sraddr);
        output out: Bits<18> = big.rdata;
        output out_small: Bits<8> = tiny.rdata;
    }
}

#[test]
fn memories_become_block_ram_or_lut_ram() {
    let e = rings::design().unwrap().estimate().unwrap();
    let by_name = |name: &str| {
        e.memories
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, i, r)| (*i, *r))
            .unwrap()
    };
    // 1024 x 18 is exactly one RAMB18.
    let (implementation, r) = by_name("big");
    assert_eq!(implementation, MemoryImpl::Block);
    assert_eq!((r.ramb36, r.ramb18), (0, 1));
    // 16 x 8: two RAM32Ms (6 bits each), the read register in the fabric.
    let (implementation, r) = by_name("tiny");
    assert_eq!(implementation, MemoryImpl::Distributed);
    assert_eq!((r.lutram, r.ffs), (8, 8));
    // Nothing reads it.
    assert_eq!(by_name("unused").0, MemoryImpl::Removed);
    assert_eq!(e.total.resources.ramb18, 1);
    assert_eq!(e.total.resources.lutram, 8);
}

#[test]
fn wide_muxes_use_the_slice_muxes() {
    // 8:1 of 8 bits: two 4:1 LUTs per bit joined by a MUXF7.
    let mut b = Builder::default();
    let sel = b.input("sel", 3).unwrap();
    let mut xs = inputs(&mut b, 8, 8);
    for bit in 0..3 {
        let c = b.slice(sel, bit, 1).unwrap();
        xs = xs
            .chunks(2)
            .map(|p| b.mux(c, p[1], p[0]).unwrap())
            .collect();
    }
    b.output("y", xs[0]).unwrap();
    let e = b.finish().unwrap().estimate();
    assert_eq!(e.resources.luts, 16);
    assert_eq!(e.levels, 1);
}

#[test]
fn comparing_with_a_constant_takes_six_bits_per_lut() {
    let mut b = Builder::default();
    let a = b.input("a", 12).unwrap();
    let k = b.constant(12, 0xa5au64).unwrap();
    let y = b.binary(Binary::Eq, a, k).unwrap();
    b.output("y", y).unwrap();
    let e = b.finish().unwrap().estimate();
    // Two LUTs of six bits and one AND of the two.
    assert_eq!(e.resources.luts, 3);
}

#[test]
fn redundant_logic_is_simplified() {
    // (a & b) | (a & !b) is a.
    let mut b = Builder::default();
    let xs = inputs(&mut b, 2, 8);
    let nb = b.not(xs[1]).unwrap();
    let p = b.binary(Binary::And, xs[0], xs[1]).unwrap();
    let q = b.binary(Binary::And, xs[0], nb).unwrap();
    let y = b.binary(Binary::Or, p, q).unwrap();
    b.output("y", y).unwrap();
    assert_eq!(b.finish().unwrap().estimate().resources, Default::default());
}

#[test]
fn small_luts_sharing_inputs_pair_up() {
    // a & b and a | b: two 2-input functions of the same inputs share one
    // LUT6_2.
    let mut b = Builder::default();
    let xs = inputs(&mut b, 2, 1);
    let p = b.binary(Binary::And, xs[0], xs[1]).unwrap();
    let q = b.binary(Binary::Or, xs[0], xs[1]).unwrap();
    b.output("p", p).unwrap();
    b.output("q", q).unwrap();
    assert_eq!(b.finish().unwrap().estimate().resources.luts, 1);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct HoldState {
    a: Bits<32>,
    b: Bits<32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct HoldIn {
    state: HoldState,
    load: bool,
    data: Bits<32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct HoldOut {
    state: HoldState,
    sum: Bits<32>,
}

#[logic]
fn hold(i: HoldIn) -> HoldOut {
    let s = i.state;
    HoldOut {
        state: HoldState {
            a: if i.load { i.data } else { s.a },
            b: if i.load { s.a } else { s.b },
        },
        sum: s.a ^ s.b,
    }
}

bitlogic::system! {
    mod holding {
        input load: bool;
        input data: Bits<32>;
        unit h: HoldState = hold(HoldIn { state, load, data });
        output sum: Bits<32> = h.sum, registered;
    }
}

#[test]
fn registers_that_load_or_hold_use_their_clock_enables() {
    let e = holding::design().unwrap().estimate().unwrap();
    // Both fields load when `load` is set and hold otherwise: the hold is
    // each register's clock enable, so only the output's 32 XORs take LUTs.
    assert_eq!(e.units[0].1.resources.luts, 32);
    assert_eq!(e.units[0].1.resources.ffs, 64);
}

bitlogic::system! {
    mod deep {
        input data: Bits<18>;
        input small: Bits<8>;
        ram big: Bits<18>, addr_bits = 6;
        ram tiny: Bits<8>, addr_bits = 4;
        ram unused: Bits<8>, addr_bits = 4;
        unit r: RingState = ring(RingIn { state, data, small });
        write big(r.we, r.swaddr6, r.wdata);
        read big(r.sraddr6);
        write tiny(r.we, r.swaddr, r.swdata);
        read tiny(r.sraddr);
        write unused(r.we, r.swaddr, r.swdata);
        read unused(r.sraddr);
        output out: Bits<18> = big.rdata;
        output out_small: Bits<8> = tiny.rdata;
    }
}

#[test]
fn memories_without_a_style_are_built_as_vivado_does() {
    // 64 deep goes to block RAM even when small; 16 deep stays in LUT RAM.
    let e = deep::design().unwrap().estimate().unwrap();
    let kind = |name: &str| e.memories.iter().find(|(n, _, _)| n == name).unwrap().1;
    assert_eq!(kind("big"), MemoryImpl::Block);
    assert_eq!(kind("tiny"), MemoryImpl::Distributed);
}
