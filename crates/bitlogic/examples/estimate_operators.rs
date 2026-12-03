//! Operator benchmarks for the resource estimate: adders, comparisons,
//! multiplications, wide muxes and adder chains, one combinational module
//! each. Writes `<name>.v`, `list.txt` and the estimate (`estimate.tsv`) into
//! a new `/tmp/bitlogic-estimate-operators-*` folder and prints its path;
//! `make estimate-operators` synthesizes them in Vivado and compares.
use bitlogic::{Binary, Builder, Logic, NodeId};
use std::{error::Error, fmt::Write as _, fs};

fn two(width: u16, op: Binary) -> Result<Logic, bitlogic::Error> {
    let mut b = Builder::default();
    let x = b.input("a", width)?;
    let y = b.input("b", width)?;
    let z = b.binary(op, x, y)?;
    b.output("y", z)?;
    b.finish()
}

fn constant(width: u16, op: Binary, k: u64) -> Result<Logic, bitlogic::Error> {
    let mut b = Builder::default();
    let x = b.input("a", width)?;
    let c = b.constant(width, k)?;
    let z = b.binary(op, x, c)?;
    b.output("y", z)?;
    b.finish()
}

fn mul(wa: u16, wb: u16, signed: bool) -> Result<Logic, bitlogic::Error> {
    let mut b = Builder::default();
    let x = b.input("a", wa)?;
    let y = b.input("b", wb)?;
    let z = b.mul(x, y, wa + wb, signed)?;
    b.output("y", z)?;
    b.finish()
}

/// A `2^sel`-way mux of `width`-bit values.
fn mux(sel: u16, width: u16) -> Result<Logic, bitlogic::Error> {
    let mut b = Builder::default();
    let s = b.input("s", sel)?;
    let mut xs: Vec<NodeId> = (0..1u32 << sel)
        .map(|i| b.input(&format!("x{i}"), width))
        .collect::<Result<_, _>>()?;
    for bit in 0..sel {
        let c = b.slice(s, bit, 1)?;
        xs = xs
            .chunks(2)
            .map(|p| b.mux(c, p[1], p[0]))
            .collect::<Result<_, _>>()?;
    }
    b.output("y", xs[0])?;
    b.finish()
}

/// `count` values added in a chain.
fn sum(count: u16, width: u16) -> Result<Logic, bitlogic::Error> {
    let mut b = Builder::default();
    let xs: Vec<NodeId> = (0..count)
        .map(|i| b.input(&format!("x{i}"), width))
        .collect::<Result<_, _>>()?;
    let mut z = xs[0];
    for &x in &xs[1..] {
        z = b.binary(Binary::Add, z, x)?;
    }
    b.output("y", z)?;
    b.finish()
}

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::args_os().len() != 1 {
        return Err("this example accepts no arguments".into());
    }
    let mut cases: Vec<(String, Logic)> = Vec::new();
    for w in [4, 8, 16, 32, 64] {
        cases.push((format!("add{w}"), two(w, Binary::Add)?));
        cases.push((format!("lt{w}"), two(w, Binary::Lt)?));
        cases.push((format!("eq{w}"), two(w, Binary::Eq)?));
    }
    for w in [12, 32] {
        cases.push((format!("eqk{w}"), constant(w, Binary::Eq, 0xa5a5_5a5a)?));
        cases.push((format!("ltk{w}"), constant(w, Binary::Lt, 0x5a5a_a5a5)?));
    }
    for (wa, wb, s) in [
        (4, 4, false),
        (8, 8, false),
        (9, 9, false),
        (10, 10, false),
        (4, 16, false),
        (8, 16, false),
        (16, 16, false),
        (24, 17, false),
        (25, 18, true),
        (32, 32, false),
        (48, 8, false),
        (48, 32, false),
    ] {
        let name = format!("mul{wa}x{wb}{}", if s { "s" } else { "u" });
        cases.push((name, mul(wa, wb, s)?));
    }
    for (s, w) in [(2, 8), (3, 8), (4, 8), (5, 8), (6, 4)] {
        cases.push((format!("mux{}x{w}", 1 << s), mux(s, w)?));
    }
    for (n, w) in [(3, 16), (4, 16), (8, 16)] {
        cases.push((format!("sum{n}x{w}"), sum(n, w)?));
    }

    let directory = tempfile::Builder::new()
        .prefix("bitlogic-estimate-operators-")
        .tempdir_in("/tmp")?;
    let path = directory.path();
    let mut list = String::new();
    let mut estimates = String::new();
    for (name, logic) in &cases {
        fs::write(path.join(format!("{name}.v")), logic.to_verilog(name)?)?;
        let e = logic.estimate();
        let r = e.resources;
        writeln!(list, "{name}")?;
        writeln!(
            estimates,
            "{name}\tluts={}\tcarry4={}\tdsp={}",
            r.luts, r.carry4, r.dsp
        )?;
    }
    fs::write(path.join("list.txt"), list)?;
    fs::write(path.join("estimate.tsv"), estimates)?;
    println!("{}", directory.keep().display());
    Ok(())
}
