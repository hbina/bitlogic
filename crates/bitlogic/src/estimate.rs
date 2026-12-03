//! Resource and timing estimates for Xilinx 7-series FPGAs.
//!
//! A [`Logic`] or a whole [`Design`] is expanded into single bits: an
//! and-inverter graph (AIG) for logic, carry chains for additions and
//! magnitude comparisons, DSP blocks for multiplications, flip-flops and
//! memories. The bit graph is swept the way synthesis does it (unused logic,
//! registers that never leave zero, registers with the same input), then the
//! logic is covered with 6-input LUTs by a cut-based mapper. The counts are
//! what [`Resources`] reports; the deepest register-to-register path in LUT
//! levels and an approximate delay are [`Estimate::levels`] and
//! [`Estimate::delay_ns`].
//!
//! This is an estimate for design decisions, not a synthesis result: the
//! constants are calibrated against Vivado (see `docs/estimate.md`).

use crate::ir::{Binary, Error, Logic, Operation};
use crate::system::{Design, MemorySpec, RamStyle, Source};
use crate::{BitVec, Schema};
use std::collections::{BTreeMap, HashMap};

/// Device resources, as Vivado's utilization report counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resources {
    /// LUTs used as logic.
    pub luts: u32,
    /// LUTs used as distributed RAM.
    pub lutram: u32,
    pub ffs: u32,
    pub carry4: u32,
    /// DSP48E1 blocks.
    pub dsp: u32,
    pub ramb36: u32,
    pub ramb18: u32,
}

impl Resources {
    /// Block RAM tiles: a RAMB36 is one, a RAMB18 half of one.
    pub fn bram_tiles(&self) -> f64 {
        f64::from(self.ramb36) + f64::from(self.ramb18) / 2.0
    }
    fn add(&mut self, other: &Resources) {
        self.luts += other.luts;
        self.lutram += other.lutram;
        self.ffs += other.ffs;
        self.carry4 += other.carry4;
        self.dsp += other.dsp;
        self.ramb36 += other.ramb36;
        self.ramb18 += other.ramb18;
    }
}

/// An estimate for one part of a design.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Estimate {
    pub resources: Resources,
    /// LUT levels on the deepest path ending here (carry chains, DSPs and
    /// memories add their delay to [`Estimate::delay_ns`], not levels).
    pub levels: u32,
    /// Approximate delay of the slowest path ending here, clock to setup.
    pub delay_ns: f64,
}

/// How a memory is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryImpl {
    Block,
    Distributed,
    /// A ROM as LUT logic on its address.
    Logic,
    /// Nothing reads it: synthesis removes it.
    Removed,
}

/// The estimate for a whole [`Design`].
#[derive(Clone, Debug, Default)]
pub struct DesignEstimate {
    /// Each unit, in declaration order.
    pub units: Vec<(String, Estimate)>,
    /// Each memory: how it is built and what it uses (a ROM built as logic
    /// counts its LUTs and read register here).
    pub memories: Vec<(String, MemoryImpl, Resources)>,
    /// Boundary registers, crossings and glue in the core module.
    pub core: Estimate,
    pub total: Estimate,
}

/// Timing constants (ns) for an Artix-7, speed grade -1.
#[derive(Clone, Copy, Debug)]
struct Timing {
    clock_to_q: f64,
    lut: f64,
    net: f64,
    setup: f64,
    carry_entry: f64,
    carry4: f64,
    dsp: f64,
    bram_clock_to_out: f64,
    muxf: f64,
}

const XC7: Timing = Timing {
    clock_to_q: 0.456,
    lut: 0.124,
    net: 0.55,
    setup: 0.06,
    carry_entry: 0.45,
    carry4: 0.114,
    dsp: 4.0,
    bram_clock_to_out: 2.45,
    muxf: 0.3,
};

/// How registers whose input is zero are found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstantRegisters {
    /// A register is removed when its input is zero given the registers
    /// already removed.
    Conservative,
    /// Every register is assumed zero until its input shows otherwise, so a
    /// register that only ever feeds back its own value is removed too.
    Optimistic,
}

/// Options for an estimate; [`Options::default`] is what calibration chose.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub constant_registers: ConstantRegisters,
    /// Cuts kept per AIG node by the mapper.
    pub cuts_per_node: usize,
    /// A register uses its clock enable only when the enable drives at least
    /// this many registers; below it the hold stays in LUTs (Vivado keeps the
    /// number of control sets down the same way).
    pub enable_min_fanout: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            constant_registers: ConstantRegisters::Conservative,
            cuts_per_node: 8,
            enable_min_fanout: 4,
        }
    }
}

// ---------------------------------------------------------------------------
// And-inverter graph

/// A literal: `variable << 1 | complemented`. Variable 0 is constant false.
type Lit = u32;
const FALSE: Lit = 0;
const TRUE: Lit = 1;
const NONE: u32 = u32::MAX;

fn var(l: Lit) -> usize {
    (l >> 1) as usize
}
fn lit(v: usize) -> Lit {
    (v as u32) << 1
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gate {
    Const,
    /// A primary input or the output of a cell (register, carry chain,
    /// DSP, memory).
    Source,
    And(Lit, Lit),
}

/// A cell between bits of the graph: its inputs must be produced (by LUTs)
/// and its outputs are new sources.
#[derive(Clone, Debug)]
struct Cell {
    kind: CellKind,
    inputs: Vec<Lit>,
    owner: u32,
}

#[derive(Clone, Debug)]
enum CellKind {
    Register,
    /// A carry chain of `bits`; `trivial` of its propagate inputs are plain
    /// sources but still take a LUT each.
    Carry {
        bits: u32,
    },
    Dsp {
        blocks: u32,
        luts: u32,
    },
    Memory {
        index: usize,
    },
    /// A plain connection: a reserved source standing for its one input.
    Wire,
}

/// A function of at most six variables: its sorted variables and truth
/// table (bit `i` is the value when variable `k` is bit `k` of `i`; the
/// table repeats over unused high variables).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Small {
    vars: [u32; 6],
    size: u8,
    truth: u64,
}

const PROJECTION: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

impl Small {
    fn vars(&self) -> &[u32] {
        &self.vars[..usize::from(self.size)]
    }
    /// The same function over `vars`, a superset of its own variables.
    fn over(&self, vars: &[u32]) -> u64 {
        let slot: Vec<usize> = self
            .vars()
            .iter()
            .map(|v| vars.iter().position(|u| u == v).expect("superset"))
            .collect();
        let mut out = 0u64;
        for index in 0..64u32 {
            let mut src = 0;
            for (k, &s) in slot.iter().enumerate() {
                src |= ((index >> s) & 1) << k;
            }
            out |= ((self.truth >> src) & 1) << index;
        }
        out
    }
    /// Drop variables the function does not depend on.
    fn reduced(mut self) -> Self {
        let mut k = 0;
        while k < usize::from(self.size) {
            let p = PROJECTION[k];
            let shift = 1u32 << k;
            let low = self.truth & !p;
            let high = (self.truth & p) >> shift;
            if low == high {
                // Independent of variable k: move the others down.
                let rest: Vec<u32> = self
                    .vars()
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != k)
                    .map(|(_, &v)| v)
                    .collect();
                let mut vars = [0; 6];
                vars[..rest.len()].copy_from_slice(&rest);
                let mut truth = 0u64;
                for index in 0..64u32 {
                    // Insert a zero for variable k into the old index.
                    let lo = index & ((1 << k) - 1);
                    let hi = (index >> k) << (k + 1);
                    // The table repeats over unused variables: wrap into it.
                    truth |= ((self.truth >> ((hi | lo) & 63)) & 1) << index;
                }
                self = Small {
                    vars,
                    size: self.size - 1,
                    truth,
                };
            } else {
                k += 1;
            }
        }
        self
    }
}

struct Netlist {
    /// The small function of each gate (`None` past six variables).
    small: Vec<Option<Small>>,
    /// Gates by function, so equal functions are one gate.
    functions: HashMap<Small, Lit>,
    /// Gates built as 2:1 muxes: `(select, yes, no)` of the gate's positive
    /// literal (merging by function can hide the shape).
    muxes: HashMap<u32, (Lit, Lit, Lit)>,
    gates: Vec<Gate>,
    owner: Vec<u32>,
    /// The cell driving each source variable (`NONE` for primary inputs).
    driver: Vec<u32>,
    hash: HashMap<(Lit, Lit), Lit>,
    cells: Vec<Cell>,
    current: u32,
    /// Literals that leave the design (outputs, port requests).
    roots: Vec<Lit>,
    /// Cells kept whether or not anything reads them.
    kept: Vec<u32>,
    registers: Registers,
}

/// Registers by a stable key (creation order), with what earlier passes
/// learned: constant ones and duplicates.
#[derive(Default)]
struct Registers {
    count: usize,
    constant: Vec<bool>,
    representative: Vec<u32>,
    keep: Vec<bool>,
    owner: Vec<u32>,
    q: Vec<Lit>,
    d: Vec<Lit>,
}

impl Netlist {
    fn new(registers: Registers) -> Self {
        let mut n = Netlist {
            small: vec![Some(Small {
                vars: [0; 6],
                size: 0,
                truth: 0,
            })],
            functions: HashMap::new(),
            muxes: HashMap::new(),
            gates: vec![Gate::Const],
            owner: vec![0],
            driver: vec![NONE],
            hash: HashMap::new(),
            cells: Vec::new(),
            current: 0,
            roots: Vec::new(),
            kept: Vec::new(),
            registers,
        };
        n.registers.count = 0;
        n
    }

    fn source(&mut self) -> Lit {
        self.small.push(None);
        self.gates.push(Gate::Source);
        self.owner.push(self.current);
        self.driver.push(NONE);
        lit(self.gates.len() - 1)
    }

    fn cell_outputs(&mut self, cell: Cell, outputs: usize) -> Vec<Lit> {
        let index = self.cells.len() as u32;
        self.cells.push(cell);
        (0..outputs)
            .map(|_| {
                let l = self.source();
                self.driver[var(l)] = index;
                l
            })
            .collect()
    }

    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        if a == FALSE || a == b ^ 1 {
            return FALSE;
        }
        if a == TRUE || a == b {
            return b;
        }
        if let Some(&l) = self.hash.get(&(a, b)) {
            return l;
        }
        // Over at most six variables, compare functions, not structure.
        let (fa, fb) = (self.function(a), self.function(b));
        let mut vars: Vec<u32> = fa.vars().iter().chain(fb.vars()).copied().collect();
        vars.sort_unstable();
        vars.dedup();
        let mut small = None;
        if vars.len() <= 6 {
            let truth = fa.over(&vars) & fb.over(&vars);
            let mut v = [0; 6];
            v[..vars.len()].copy_from_slice(&vars);
            let f = Small {
                vars: v,
                size: vars.len() as u8,
                truth,
            }
            .reduced();
            match (f.size, f.truth) {
                (_, 0) => return FALSE,
                (_, u64::MAX) => return TRUE,
                (1, t) if t == PROJECTION[0] => return lit(f.vars[0] as usize),
                (1, t) if t == !PROJECTION[0] => return lit(f.vars[0] as usize) ^ 1,
                _ => {}
            }
            if let Some(&l) = self.functions.get(&f) {
                return l;
            }
            if let Some(&l) = self.functions.get(&Small {
                truth: !f.truth,
                ..f
            }) {
                return l ^ 1;
            }
            small = Some(f);
        }
        self.small.push(small);
        self.gates.push(Gate::And(a, b));
        self.owner.push(self.current);
        self.driver.push(NONE);
        let l = lit(self.gates.len() - 1);
        self.hash.insert((a, b), l);
        if let Some(f) = small {
            self.functions.insert(f, l);
        }
        l
    }

    /// The function of literal `l` over at most six variables: its gate's
    /// small function, or the gate itself as one variable.
    fn function(&self, l: Lit) -> Small {
        let v = var(l);
        let mut f = self.small[v].unwrap_or(Small {
            vars: [v as u32, 0, 0, 0, 0, 0],
            size: 1,
            truth: PROJECTION[0],
        });
        if l & 1 == 1 {
            f.truth = !f.truth;
        }
        f
    }
    fn or(&mut self, a: Lit, b: Lit) -> Lit {
        self.and(a ^ 1, b ^ 1) ^ 1
    }
    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let x = self.and(a, b ^ 1);
        let y = self.and(a ^ 1, b);
        self.or(x, y)
    }
    fn mux(&mut self, c: Lit, yes: Lit, no: Lit) -> Lit {
        if yes == no {
            return yes;
        }
        let x = self.and(c, yes);
        let y = self.and(c ^ 1, no);
        let r = self.or(x, y);
        // Only a gate built after its inputs: a mux merged into one of them
        // is not a mux.
        let after = |l: Lit| l > TRUE && var(l) < var(r);
        if r > TRUE && after(c) && after(yes) && after(no) {
            let entry = if r & 1 == 0 {
                (c, yes, no)
            } else {
                (c, yes ^ 1, no ^ 1)
            };
            self.muxes.entry(var(r) as u32).or_insert(entry);
        }
        r
    }

    // -- registers --------------------------------------------------------

    /// A new register key; `keep` registers are never removed or merged.
    fn register(&mut self, keep: bool) -> u32 {
        let r = &mut self.registers;
        let key = r.count;
        r.count += 1;
        if r.constant.len() <= key {
            r.constant.push(false);
            r.representative.push(key as u32);
        }
        if r.keep.len() <= key {
            r.keep.push(keep);
            r.owner.push(self.current);
            r.q.push(NONE);
            r.d.push(NONE);
        } else {
            r.keep[key] = keep;
            r.owner[key] = self.current;
            r.q[key] = NONE;
            r.d[key] = NONE;
        }
        key as u32
    }

    /// The register's output: zero when it is constant, its
    /// representative's output when it duplicates another.
    fn q(&mut self, key: u32) -> Lit {
        let k = key as usize;
        if self.registers.constant[k] && !self.registers.keep[k] {
            return FALSE;
        }
        let rep = if self.registers.keep[k] {
            k
        } else {
            self.registers.representative[k] as usize
        };
        if self.registers.q[rep] == NONE {
            let saved = self.current;
            self.current = self.registers.owner[rep];
            let l = self.source();
            self.current = saved;
            self.registers.q[rep] = l;
        }
        self.registers.q[rep]
    }

    fn d(&mut self, key: u32, d: Lit) {
        self.registers.d[key as usize] = d;
    }

    /// A register from `d`, read once: a pipeline or boundary register.
    fn reg(&mut self, d: Lit, keep: bool) -> Lit {
        let key = self.register(keep);
        self.d(key, d);
        self.q(key)
    }

    /// Turn every register that produces an output into a cell.
    fn finish_registers(&mut self, enable_min_fanout: usize) {
        // Branches that keep a register's value become its clock enable, as
        // synthesis does (no LUT for the hold), when enough registers share
        // that enable.
        let mut split = Vec::new();
        let mut sharing: HashMap<Lit, usize> = HashMap::new();
        for k in 0..self.registers.count {
            let q = self.registers.q[k];
            if q == NONE {
                split.push(None);
                continue;
            }
            let d = self.registers.d[k];
            let d = if d == NONE { FALSE } else { d };
            let saved = self.current;
            self.current = self.registers.owner[k];
            let mut memo = HashMap::new();
            let (enable, data) = self.enable(d, q, &mut memo);
            self.current = saved;
            *sharing.entry(enable).or_default() += 1;
            split.push(Some((d, enable, data)));
        }
        for k in 0..self.registers.count {
            let Some((d, enable, data)) = split[k] else {
                continue;
            };
            let q = self.registers.q[k];
            let inputs = if enable == TRUE || sharing[&enable] < enable_min_fanout {
                vec![d]
            } else {
                vec![data, enable]
            };
            let index = self.cells.len() as u32;
            self.cells.push(Cell {
                kind: CellKind::Register,
                inputs,
                owner: self.registers.owner[k],
            });
            self.driver[var(q)] = index;
            if self.registers.keep[k] {
                self.kept.push(index);
            }
        }
    }

    /// `l` as `mux(c, yes, no)`, when its gates have that shape.
    fn as_mux(&self, l: Lit) -> Option<(Lit, Lit, Lit)> {
        if let Some(&(c, y, n)) = self.muxes.get(&(var(l) as u32)) {
            return Some(if l & 1 == 0 {
                (c, y, n)
            } else {
                (c, y ^ 1, n ^ 1)
            });
        }
        // mux = !(!(c & y) & !(!c & n))
        if l & 1 == 0 {
            return None;
        }
        let Gate::And(a, b) = self.gates[var(l)] else {
            return None;
        };
        if a & 1 == 0 || b & 1 == 0 {
            return None;
        }
        let (Gate::And(a0, a1), Gate::And(b0, b1)) = (self.gates[var(a)], self.gates[var(b)])
        else {
            return None;
        };
        for (c, y) in [(a0, a1), (a1, a0)] {
            for (c2, n) in [(b0, b1), (b1, b0)] {
                if c2 == c ^ 1 {
                    return Some((c, y, n));
                }
            }
        }
        None
    }

    /// Split `d`, the next value of a register whose output is `q`, into a
    /// clock enable and the data loaded when enabled: the mux branches that
    /// are `q` itself become the enable's zeros.
    fn enable(&mut self, d: Lit, q: Lit, memo: &mut HashMap<Lit, (Lit, Lit)>) -> (Lit, Lit) {
        if d == q {
            return (FALSE, FALSE);
        }
        if let Some(&r) = memo.get(&d) {
            return r;
        }
        let result = match self.as_mux(d) {
            Some((c, y, n)) => {
                let (ey, dy) = self.enable(y, q, memo);
                let (en, dn) = self.enable(n, q, memo);
                if ey == TRUE && en == TRUE {
                    (TRUE, d)
                } else {
                    let e = self.mux(c, ey, en);
                    // A branch that only holds leaves its data free: take
                    // the other branch's.
                    let data = match (ey, en) {
                        (FALSE, _) => dn,
                        (_, FALSE) => dy,
                        _ => self.mux(c, dy, dn),
                    };
                    (e, data)
                }
            }
            None => (TRUE, d),
        };
        memo.insert(d, result);
        result
    }

    // -- arithmetic -------------------------------------------------------

    fn constant_bits(bits: &[Lit]) -> Option<BitVec> {
        let mut words = vec![0u64; bits.len().div_ceil(64).max(1)];
        for (i, &b) in bits.iter().enumerate() {
            match b {
                FALSE => {}
                TRUE => words[i / 64] |= 1 << (i % 64),
                _ => return None,
            }
        }
        Some(BitVec::from_words(&words))
    }

    fn const_lits(value: &BitVec, width: usize) -> Vec<Lit> {
        (0..width)
            .map(|i| if value.bit(i) { TRUE } else { FALSE })
            .collect()
    }

    /// `a + b + carry_in` (or `a - b`), on a carry chain unless constant.
    fn add(&mut self, a: &[Lit], b: &[Lit], subtract: bool) -> Vec<Lit> {
        let b: Vec<Lit> = if subtract {
            b.iter().map(|&l| l ^ 1).collect()
        } else {
            b.to_vec()
        };
        let carry_in = if subtract { TRUE } else { FALSE };
        // Low bits where one operand is zero and no carry yet pass through.
        if carry_in == FALSE && b.iter().all(|&l| l == FALSE) {
            return a.to_vec();
        }
        if carry_in == FALSE && a.iter().all(|&l| l == FALSE) {
            return b;
        }
        let constant = a.iter().chain(&b).all(|&l| l <= TRUE);
        // Vivado builds adders of up to four bits from LUTs.
        if constant || a.len() <= 4 {
            return self.ripple(a, &b, carry_in);
        }
        // The chain: one LUT per bit computes the propagate signal (absorbing
        // operand logic when it fits) and, on its second output, the
        // generate input; CARRY4s add the carries.
        let inputs: Vec<Lit> = a.iter().zip(&b).map(|(&x, &y)| self.xor(x, y)).collect();
        let bits = a.len() as u32;
        let owner = self.current;
        self.cell_outputs(
            Cell {
                kind: CellKind::Carry { bits },
                inputs,
                owner,
            },
            a.len(),
        )
    }

    /// The sum of several values: a tree of 3-input adders (each one LUT
    /// pair per bit on one carry chain), as Vivado builds adder chains.
    fn sum(&mut self, mut operands: Vec<Vec<Lit>>) -> Vec<Lit> {
        operands.retain(|o| o.iter().any(|&l| l != FALSE));
        let width = operands.first().map_or(0, Vec::len);
        while operands.len() > 1 {
            operands = operands
                .chunks(3)
                .map(|c| match c {
                    [x, y, z] => self.add3(x, y, z),
                    [x, y] => self.add(x, y, false),
                    [x] => x.clone(),
                    _ => unreachable!(),
                })
                .collect();
        }
        operands.pop().unwrap_or_else(|| vec![FALSE; width])
    }

    fn add3(&mut self, x: &[Lit], y: &[Lit], z: &[Lit]) -> Vec<Lit> {
        let all = x.iter().chain(y).chain(z);
        if x.len() <= 4 || all.clone().all(|&l| l <= TRUE) {
            let xy = self.add(x, y, false);
            return self.add(&xy, z, false);
        }
        // Each bit's LUT pair computes the sum and majority of the three
        // operand bits; Vivado's utilization counts the pair as one LUT.
        let inputs: Vec<Lit> = x
            .iter()
            .zip(y)
            .zip(z)
            .map(|((&a, &b), &c)| {
                let ab = self.xor(a, b);
                self.xor(ab, c)
            })
            .collect();
        let bits = x.len() as u32;
        let owner = self.current;
        self.cell_outputs(
            Cell {
                kind: CellKind::Carry { bits },
                inputs,
                owner,
            },
            x.len(),
        )
    }

    fn ripple(&mut self, a: &[Lit], b: &[Lit], mut carry: Lit) -> Vec<Lit> {
        let mut out = Vec::with_capacity(a.len());
        for (&x, &y) in a.iter().zip(b) {
            let p = self.xor(x, y);
            out.push(self.xor(p, carry));
            let g = self.and(x, y);
            let t = self.and(p, carry);
            carry = self.or(g, t);
        }
        out
    }

    /// `a < b`, unsigned: a carry chain over bit pairs for wide operands.
    fn less(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        // Drop high bits that are zero in both.
        let mut n = a.len();
        while n > 0 && a[n - 1] == FALSE && b[n - 1] == FALSE {
            n -= 1;
        }
        let (a, b) = (&a[..n], &b[..n]);
        let constant = a.iter().chain(b).all(|&l| l <= TRUE);
        if n <= 4 || constant {
            // Small or constant: plain logic, LSB first.
            let mut lt = FALSE;
            for (&x, &y) in a.iter().zip(b) {
                let bit_lt = self.and(x ^ 1, y);
                let eq = self.xor(x, y) ^ 1;
                let keep = self.and(eq, lt);
                lt = self.or(bit_lt, keep);
            }
            return lt;
        }
        // Each carry stage is one LUT whose two outputs (equal, less) share at
        // most five inputs: two bit pairs, or up to five bits compared with
        // constants; CARRY4s chain the stages.
        let mut inputs = Vec::new();
        for (start, end) in Self::groups(a, b, 5) {
            let terms: Vec<Lit> = (start..end).map(|i| self.xor(a[i], b[i]) ^ 1).collect();
            inputs.push(self.and_all(&terms));
        }
        let bits = inputs.len() as u32;
        let owner = self.current;
        self.cell_outputs(
            Cell {
                kind: CellKind::Carry { bits },
                inputs,
                owner,
            },
            1,
        )[0]
    }

    fn equal(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        // A LUT compares up to six inputs: three bit pairs, or six bits with
        // constants. More than four such groups are ANDed on a carry chain
        // (four to a CARRY4); fewer by a LUT.
        let mut level: Vec<Lit> = Vec::new();
        for (start, end) in Self::groups(a, b, 6) {
            let terms: Vec<Lit> = (start..end).map(|i| self.xor(a[i], b[i]) ^ 1).collect();
            level.push(self.and_all(&terms));
        }
        if level.len() > 4 && !level.iter().all(|&l| l <= TRUE) {
            let bits = level.len() as u32;
            let owner = self.current;
            return self.cell_outputs(
                Cell {
                    kind: CellKind::Carry { bits },
                    inputs: level,
                    owner,
                },
                1,
            )[0];
        }
        while level.len() > 1 {
            level = level.chunks(6).map(|c| self.and_all(c)).collect();
        }
        level.first().copied().unwrap_or(TRUE)
    }

    /// `terms` combined by `op` six at a time, level by level: a tree of
    /// full LUTs.
    fn reduce(&mut self, op: Binary, terms: &[Lit]) -> Lit {
        let mut level = terms.to_vec();
        while level.len() > 1 {
            level = level
                .chunks(6)
                .map(|c| match op {
                    Binary::And => self.and_all(c),
                    Binary::Or => {
                        let inverted: Vec<Lit> = c.iter().map(|&t| t ^ 1).collect();
                        self.and_all(&inverted) ^ 1
                    }
                    _ => self.xor_all(c),
                })
                .collect();
        }
        match (level.first(), op) {
            (Some(&x), _) => x,
            (None, Binary::And) => TRUE,
            (None, _) => FALSE,
        }
    }

    /// The XOR of `terms` as a balanced tree.
    fn xor_all(&mut self, terms: &[Lit]) -> Lit {
        match terms {
            [] => FALSE,
            [x] => *x,
            _ => {
                let (lo, hi) = terms.split_at(terms.len() / 2);
                let x = self.xor_all(lo);
                let y = self.xor_all(hi);
                self.xor(x, y)
            }
        }
    }

    /// Consecutive bit ranges of two operands, each reading at most `budget`
    /// signals: a bit costs one input per non-constant operand.
    fn groups(a: &[Lit], b: &[Lit], budget: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let (mut start, mut used) = (0, 0);
        for i in 0..a.len() {
            let cost = usize::from(a[i] > TRUE) + usize::from(b[i] > TRUE);
            if used + cost > budget && i > start {
                out.push((start, i));
                start = i;
                used = 0;
            }
            used += cost;
        }
        if start < a.len() {
            out.push((start, a.len()));
        }
        out
    }

    /// The AND of `terms` as a balanced tree.
    fn and_all(&mut self, terms: &[Lit]) -> Lit {
        match terms {
            [] => TRUE,
            [x] => *x,
            _ => {
                let (lo, hi) = terms.split_at(terms.len() / 2);
                let x = self.and_all(lo);
                let y = self.and_all(hi);
                self.and(x, y)
            }
        }
    }

    /// Significant width of an operand: drop constant-zero high bits (or,
    /// for a signed operand, copies of the sign bit).
    fn significant(bits: &[Lit], signed: bool) -> usize {
        let mut n = bits.len();
        if signed {
            while n > 1 && bits[n - 1] == bits[n - 2] {
                n -= 1;
            }
        } else {
            while n > 0 && bits[n - 1] == FALSE {
                n -= 1;
            }
        }
        n
    }

    fn mul(&mut self, a: &[Lit], b: &[Lit], width: usize, signed: bool) -> Vec<Lit> {
        let extend = |v: &[Lit]| -> Vec<Lit> {
            let fill = if signed {
                *v.last().unwrap_or(&FALSE)
            } else {
                FALSE
            };
            let mut out: Vec<Lit> = v.iter().copied().take(width).collect();
            out.resize(width, fill);
            out
        };
        let (a, b) = (extend(a), extend(b));
        let (wa, wb) = (Self::significant(&a, signed), Self::significant(&b, signed));
        if wa == 0 || wb == 0 {
            return vec![FALSE; width];
        }
        // A constant operand: shift and add.
        for (x, y) in [(&a, &b), (&b, &a)] {
            if let Some(k) = Self::constant_bits(x) {
                let mut acc = vec![FALSE; width];
                for i in 0..width {
                    if k.bit(i) {
                        let mut shifted = vec![FALSE; i];
                        shifted.extend(y.iter().take(width - i));
                        acc = self.add(&acc, &shifted, false);
                    }
                }
                return acc;
            }
        }
        // Small products are built from LUTs (Vivado 2025.2 uses a DSP from
        // 10 x 10 and 8 x 16, LUTs for 9 x 9, 4 x 16 and 3 x 32): partial
        // products shifted and added, each AND absorbed in its adder's LUT.
        if wa.min(wb) < 5 || wa + wb < 20 {
            let (long, short) = if wa >= wb { (&a, &b) } else { (&b, &a) };
            let mut acc = vec![FALSE; width];
            for (j, &bit) in short.iter().take(wa.min(wb)).enumerate() {
                let mut row = vec![FALSE; j];
                row.extend(long.iter().take(width - j).map(|&l| self.and(bit, l)));
                acc = self.add(&acc, &row, false);
            }
            return acc;
        }
        let (long, short) = (wa.max(wb), wa.min(wb));
        let (side_a, side_b) = if signed { (25, 18) } else { (24, 17) };
        let blocks = if long <= side_a && short <= side_b {
            1
        } else {
            // Vivado splits the longer operand into 17-bit slices cascaded
            // through the DSPs' shifted inputs, and the shorter across rows.
            (long.div_ceil(17) * short.div_ceil(side_a)) as u32
        };
        let rows = short.div_ceil(side_a) as u32;
        // Partial products that the DSP cascade does not add are added in
        // the fabric (Vivado: 48 x 8 is 3 DSPs and 22 LUTs, 32 x 32 is 4 and
        // 47, 48 x 32 is 6 and 78).
        let luts = if rows > 1 {
            (rows - 1) * width.min(wa + wb) as u32
        } else {
            (blocks - 1) * 11
        };
        let mut inputs = a[..wa].to_vec();
        inputs.extend_from_slice(&b[..wb]);
        let owner = self.current;
        let mut out = self.cell_outputs(
            Cell {
                kind: CellKind::Dsp { blocks, luts },
                inputs,
                owner,
            },
            width.min(wa + wb),
        );
        out.resize(width, FALSE);
        if signed && width > wa + wb {
            let top = out[wa + wb - 1];
            for o in &mut out[wa + wb..] {
                *o = top;
            }
        }
        out
    }

    // -- expanding a step function ----------------------------------------

    /// The bits of each output of `logic` given the bits of each input.
    fn expand(&mut self, logic: &Logic, inputs: &[Vec<Lit>]) -> Vec<Vec<Lit>> {
        let nodes = logic.nodes();
        // A chain of one associative operation whose links have no other use
        // is rebuilt as a balanced tree, as synthesis does: links are not
        // built, and the chain's last node gathers their operands.
        let associative = |op: &Operation| match op {
            Operation::Binary(
                op @ (Binary::And | Binary::Or | Binary::Xor | Binary::Add),
                _,
                _,
            ) => Some(*op),
            _ => None,
        };
        let mut uses = vec![0u32; nodes.len()];
        let mut user: Vec<Option<usize>> = vec![None; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            for o in crate::ir::operands(&node.operation) {
                uses[o.0] += 1;
                user[o.0] = Some(i);
            }
        }
        for p in logic.outputs() {
            uses[p.value.0] += 1;
        }
        let link: Vec<bool> = (0..nodes.len())
            .map(|i| {
                let op = associative(&nodes[i].operation);
                op.is_some()
                    && uses[i] == 1
                    && user[i].is_some_and(|u| associative(&nodes[u].operation) == op)
            })
            .collect();
        let mut bits: Vec<Vec<Lit>> = Vec::with_capacity(nodes.len());
        for (index, node) in nodes.iter().enumerate() {
            let w = usize::from(node.width);
            if link[index] {
                bits.push(Vec::new());
                continue;
            }
            let value = match &node.operation {
                Operation::Input(i) => inputs[*i].clone(),
                Operation::Constant(v) => Self::const_lits(v, w),
                Operation::Not(a) => bits[a.0].iter().map(|&l| l ^ 1).collect(),
                Operation::Binary(
                    op @ (Binary::And | Binary::Or | Binary::Xor | Binary::Add),
                    a,
                    b,
                ) => {
                    let mut leaves = Vec::new();
                    let mut stack = vec![b.0, a.0];
                    while let Some(x) = stack.pop() {
                        if link[x] {
                            if let Operation::Binary(_, p, q) = nodes[x].operation {
                                stack.push(q.0);
                                stack.push(p.0);
                            }
                        } else {
                            leaves.push(x);
                        }
                    }
                    if *op == Binary::Add {
                        let operands: Vec<Vec<Lit>> =
                            leaves.iter().map(|&l| bits[l].clone()).collect();
                        self.sum(operands)
                    } else {
                        (0..w)
                            .map(|bit| {
                                let terms: Vec<Lit> =
                                    leaves.iter().map(|&l| bits[l][bit]).collect();
                                self.reduce(*op, &terms)
                            })
                            .collect()
                    }
                }
                Operation::Binary(op, a, b) => {
                    let (x, y) = (bits[a.0].clone(), bits[b.0].clone());
                    match op {
                        Binary::And | Binary::Or | Binary::Xor | Binary::Add => {
                            unreachable!("handled above")
                        }
                        Binary::Sub => self.add(&x, &y, true),
                        Binary::Eq => vec![self.equal(&x, &y)],
                        Binary::Ne => vec![self.equal(&x, &y) ^ 1],
                        Binary::Lt => vec![self.less(&x, &y)],
                        Binary::Gt => vec![self.less(&y, &x)],
                        Binary::Le => vec![self.less(&y, &x) ^ 1],
                        Binary::Ge => vec![self.less(&x, &y) ^ 1],
                    }
                }
                Operation::Mux { condition, yes, no } => {
                    let c = bits[condition.0][0];
                    let (y, n) = (bits[yes.0].clone(), bits[no.0].clone());
                    y.iter().zip(&n).map(|(&p, &q)| self.mux(c, p, q)).collect()
                }
                Operation::Slice { value, offset } => {
                    let o = usize::from(*offset);
                    bits[value.0][o..o + w].to_vec()
                }
                Operation::Concat(high, low) => {
                    let mut v = bits[low.0].clone();
                    v.extend_from_slice(&bits[high.0]);
                    v
                }
                Operation::Shift {
                    value,
                    amount,
                    left,
                } => {
                    let v = &bits[value.0];
                    let k = *amount as usize;
                    (0..w)
                        .map(|i| {
                            if *left {
                                if i >= k { v[i - k] } else { FALSE }
                            } else {
                                v.get(i + k).copied().unwrap_or(FALSE)
                            }
                        })
                        .collect()
                }
                Operation::Mul { a, b, signed } => {
                    let (x, y) = (bits[a.0].clone(), bits[b.0].clone());
                    self.mul(&x, &y, w, *signed)
                }
                Operation::Reg(a) => {
                    let v = bits[a.0].clone();
                    v.iter().map(|&l| self.reg(l, false)).collect()
                }
            };
            debug_assert_eq!(value.len(), w);
            bits.push(value);
        }
        logic
            .outputs()
            .iter()
            .map(|p| bits[p.value.0].clone())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Sweeping and LUT mapping

/// The live part of a netlist: cells and AND gates something needed reads.
struct Live {
    cells: Vec<bool>,
    gates: Vec<bool>,
    /// Literals that must be produced: cell inputs and design roots.
    roots: Vec<Lit>,
}

fn sweep(n: &Netlist) -> Live {
    let mut live = Live {
        cells: vec![false; n.cells.len()],
        gates: vec![false; n.gates.len()],
        roots: Vec::new(),
    };
    let mut stack: Vec<Lit> = n.roots.clone();
    live.roots.extend(&n.roots);
    let mark_cell = |c: usize, live: &mut Live, stack: &mut Vec<Lit>| {
        if !live.cells[c] {
            live.cells[c] = true;
            stack.extend(&n.cells[c].inputs);
            live.roots.extend(&n.cells[c].inputs);
        }
    };
    for &c in &n.kept {
        mark_cell(c as usize, &mut live, &mut stack);
    }
    while let Some(l) = stack.pop() {
        let v = var(l);
        if live.gates[v] {
            continue;
        }
        live.gates[v] = true;
        match n.gates[v] {
            Gate::And(a, b) => {
                stack.push(a);
                stack.push(b);
            }
            Gate::Source if n.driver[v] != NONE => {
                mark_cell(n.driver[v] as usize, &mut live, &mut stack);
            }
            _ => {}
        }
    }
    live
}

#[derive(Clone, Copy)]
struct Cut {
    leaves: [u32; 6],
    size: u8,
    sign: u64,
    depth: u32,
    flow: f32,
    kind: Kind,
}

/// What implements a cut: a LUT, or a slice's MUXF7 (a 2:1 mux of two LUT
/// outputs) or MUXF8 (of two MUXF7 outputs), which cost no LUT.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Lut,
    F7,
    F8,
}

impl Kind {
    fn area(self) -> u32 {
        u32::from(self == Kind::Lut)
    }
}

impl Cut {
    fn leaves(&self) -> &[u32] {
        &self.leaves[..usize::from(self.size)]
    }
    fn trivial(v: u32) -> Self {
        let mut leaves = [0; 6];
        leaves[0] = v;
        Cut {
            leaves,
            size: 1,
            sign: 1 << (v % 64),
            depth: 0,
            flow: 0.0,
            kind: Kind::Lut,
        }
    }
    fn merge(a: &Cut, b: &Cut) -> Option<Cut> {
        if (a.sign | b.sign).count_ones() > 6 {
            return None;
        }
        let mut leaves = [0; 6];
        let (mut i, mut j, mut k) = (0, 0, 0);
        let (la, lb) = (a.leaves(), b.leaves());
        while i < la.len() || j < lb.len() {
            let next = match (la.get(i), lb.get(j)) {
                (Some(&x), Some(&y)) if x == y => {
                    i += 1;
                    j += 1;
                    x
                }
                (Some(&x), Some(&y)) if x < y => {
                    i += 1;
                    x
                }
                (Some(_), Some(&y)) => {
                    j += 1;
                    y
                }
                (Some(&x), None) => {
                    i += 1;
                    x
                }
                (None, Some(&y)) => {
                    j += 1;
                    y
                }
                (None, None) => unreachable!(),
            };
            if k == 6 {
                return None;
            }
            leaves[k] = next;
            k += 1;
        }
        Some(Cut {
            leaves,
            size: k as u8,
            sign: a.sign | b.sign,
            depth: 0,
            flow: 0.0,
            kind: Kind::Lut,
        })
    }
}

/// A LUT cover of the live AND gates.
struct Mapping {
    /// The chosen cut of each AND gate in the cover (`None` elsewhere).
    chosen: Vec<Option<Cut>>,
}

fn map_luts(n: &Netlist, live: &Live, options: &Options) -> Mapping {
    let count = n.gates.len();
    let is_and = |v: usize| matches!(n.gates[v], Gate::And(..));
    // Fanout estimate for area flow: references among live gates and roots.
    let mut fanout = vec![0u32; count];
    for v in 0..count {
        if let (true, Gate::And(a, b)) = (live.gates[v], n.gates[v]) {
            fanout[var(a)] += 1;
            fanout[var(b)] += 1;
        }
    }
    for &r in &live.roots {
        fanout[var(r)] += 1;
    }
    let mut refs: Vec<f32> = fanout.iter().map(|&f| f.max(1) as f32).collect();
    // Gates that are 2:1 muxes of two other gates: MUXF7/MUXF8 candidates.
    let muxes: Vec<Option<(usize, usize, usize)>> = (0..count)
        .map(|v| {
            if !live.gates[v] || !is_and(v) {
                return None;
            }
            let (c, y, n) = n.as_mux(lit(v) | 1)?;
            let (c, y, n) = (var(c), var(y), var(n));
            (is_and(y) && is_and(n) && y != n).then_some((c, y, n))
        })
        .collect();
    let mut required = vec![u32::MAX; count];
    let mut best: Vec<Option<Cut>> = vec![None; count];
    let mut cuts: Vec<Vec<Cut>> = vec![Vec::new(); count];

    for pass in 0..2 {
        for v in 0..count {
            let Gate::And(a, b) = n.gates[v] else {
                continue;
            };
            if !live.gates[v] {
                continue;
            }
            let fanin_cuts = |x: usize, cuts: &Vec<Vec<Cut>>| -> Vec<Cut> {
                let mut c = vec![Cut::trivial(x as u32)];
                if is_and(x) {
                    c.extend(cuts[x].iter().copied());
                }
                c
            };
            let (ca, cb) = (fanin_cuts(var(a), &cuts), fanin_cuts(var(b), &cuts));
            let mut merged: Vec<Cut> = Vec::new();
            for x in &ca {
                for y in &cb {
                    let Some(mut c) = Cut::merge(x, y) else {
                        continue;
                    };
                    if merged.iter().any(|m| m.leaves() == c.leaves()) {
                        continue;
                    }
                    let mut depth = 0;
                    let mut flow = 1.0;
                    for &leaf in c.leaves() {
                        let l = leaf as usize;
                        if let Some(bc) = &best[l] {
                            depth = depth.max(bc.depth);
                            flow += bc.flow / refs[l];
                        }
                    }
                    c.depth = depth + 1;
                    c.flow = flow;
                    merged.push(c);
                }
            }
            if let Some((c, y, n)) = muxes[v] {
                let kinds = (best[y].map(|x| x.kind), best[n].map(|x| x.kind));
                let kind = match kinds {
                    (Some(Kind::Lut), Some(Kind::Lut)) => Some(Kind::F7),
                    (Some(Kind::F7), Some(Kind::F7)) => Some(Kind::F8),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let mut leaves = [c as u32, y as u32, n as u32];
                    leaves.sort_unstable();
                    let mut cut = Cut::trivial(leaves[0]);
                    for &l in &leaves[1..] {
                        cut = Cut::merge(&cut, &Cut::trivial(l)).expect("three leaves");
                    }
                    let mut depth = 0;
                    let mut flow = 0.0;
                    for &leaf in cut.leaves() {
                        let l = leaf as usize;
                        if let Some(bc) = &best[l] {
                            depth = depth.max(bc.depth);
                            flow += bc.flow / refs[l];
                        }
                    }
                    cut.depth = depth;
                    cut.flow = flow;
                    cut.kind = kind;
                    merged.retain(|m| m.leaves() != cut.leaves());
                    merged.push(cut);
                }
            }
            if pass == 0 {
                merged.sort_by(|x, y| {
                    (x.depth, x.flow, x.size)
                        .partial_cmp(&(y.depth, y.flow, y.size))
                        .unwrap()
                });
            } else {
                let limit = required[v];
                merged.sort_by(|x, y| {
                    let (fx, fy) = (x.depth > limit, y.depth > limit);
                    (fx, x.flow, x.depth, x.size)
                        .partial_cmp(&(fy, y.flow, y.depth, y.size))
                        .unwrap()
                });
            }
            merged.truncate(options.cuts_per_node);
            best[v] = merged.first().copied();
            cuts[v] = merged;
        }
        // Cover from the roots, then required times and references.
        let chosen = cover(n, live, &best);
        let depth_of = |l: Lit| -> u32 {
            let v = var(l);
            chosen[v].map_or(0, |c| c.depth)
        };
        let max_depth = live.roots.iter().map(|&r| depth_of(r)).max().unwrap_or(0);
        required = vec![u32::MAX; count];
        for &r in &live.roots {
            let v = var(r);
            if chosen[v].is_some() {
                required[v] = max_depth;
            }
        }
        let mut new_refs = vec![0f32; count];
        for v in (0..count).rev() {
            if let Some(c) = chosen[v] {
                for &leaf in c.leaves() {
                    let l = leaf as usize;
                    required[l] = required[l].min(required[v].saturating_sub(c.kind.area()));
                    new_refs[l] += 1.0;
                }
            }
        }
        for &r in &live.roots {
            new_refs[var(r)] += 1.0;
        }
        refs = new_refs.iter().map(|&r| r.max(1.0)).collect();
    }

    // Exact area recovery: for each gate in the cover, pick the cut that adds
    // the fewest LUTs given the rest of the cover, within its required depth.
    let mut chosen = cover(n, live, &best);
    let mut uses = vec![0u32; count];
    for c in chosen.iter().flatten() {
        for &leaf in c.leaves() {
            uses[leaf as usize] += 1;
        }
    }
    for &r in &live.roots {
        uses[var(r)] += 1;
    }
    fn deref(
        v: usize,
        chosen: &[Option<Cut>],
        uses: &mut [u32],
        is_and: &dyn Fn(usize) -> bool,
    ) -> u32 {
        let cut = chosen[v].expect("in cover");
        let mut area = cut.kind.area();
        for &leaf in cut.leaves() {
            let l = leaf as usize;
            if is_and(l) {
                uses[l] -= 1;
                if uses[l] == 0 {
                    area += deref(l, chosen, uses, is_and);
                }
            }
        }
        area
    }
    fn reref(
        v: usize,
        chosen: &mut [Option<Cut>],
        best: &[Option<Cut>],
        uses: &mut [u32],
        is_and: &dyn Fn(usize) -> bool,
    ) -> u32 {
        let cut = chosen[v].expect("in cover");
        let mut area = cut.kind.area();
        for &leaf in cut.leaves() {
            let l = leaf as usize;
            if is_and(l) {
                if uses[l] == 0 {
                    if chosen[l].is_none() {
                        chosen[l] = best[l];
                    }
                    area += reref(l, chosen, best, uses, is_and);
                }
                uses[l] += 1;
            }
        }
        area
    }
    let depth_now = |c: &Cut, chosen: &[Option<Cut>]| -> u32 {
        c.kind.area()
            + c.leaves()
                .iter()
                .map(|&l| chosen[l as usize].map_or(0, |x| x.depth))
                .max()
                .unwrap_or(0)
    };
    for v in 0..count {
        if uses[v] == 0 || chosen[v].is_none() {
            continue;
        }
        deref(v, &chosen, &mut uses, &is_and);
        let mut pick = chosen[v].expect("in cover");
        let mut pick_area = u32::MAX;
        for c in cuts[v].clone() {
            let mut c = c;
            c.depth = depth_now(&c, &chosen);
            if c.depth > required[v] && pick_area != u32::MAX {
                continue;
            }
            chosen[v] = Some(c);
            let area = reref(v, &mut chosen, &best, &mut uses, &is_and);
            deref(v, &chosen, &mut uses, &is_and);
            if area < pick_area {
                pick_area = area;
                pick = c;
            }
        }
        chosen[v] = Some(pick);
        reref(v, &mut chosen, &best, &mut uses, &is_and);
    }
    // Keep only the gates still referenced.
    for v in 0..count {
        if uses[v] == 0 && !live.roots.iter().any(|&r| var(r) == v) {
            chosen[v] = None;
        }
    }
    let mut chosen = cover(n, live, &chosen);
    // A MUXF7 needs LUTs on both data inputs and a MUXF8 needs MUXF7s; one
    // whose inputs changed during area recovery is a LUT after all.
    for v in 0..count {
        let (Some(cut), Some((_, y, n))) = (chosen[v], muxes[v]) else {
            continue;
        };
        let want = match cut.kind {
            Kind::Lut => continue,
            Kind::F7 => Kind::Lut,
            Kind::F8 => Kind::F7,
        };
        if chosen[y].map(|c| c.kind) != Some(want) || chosen[n].map(|c| c.kind) != Some(want) {
            chosen[v] = Some(Cut {
                kind: Kind::Lut,
                ..cut
            });
        }
    }
    Mapping { chosen }
}

/// The gates that need a LUT, starting from the roots, with their cuts.
fn cover(n: &Netlist, live: &Live, best: &[Option<Cut>]) -> Vec<Option<Cut>> {
    let mut chosen: Vec<Option<Cut>> = vec![None; n.gates.len()];
    let mut stack: Vec<usize> = live.roots.iter().map(|&r| var(r)).collect();
    while let Some(v) = stack.pop() {
        if chosen[v].is_some() || !matches!(n.gates[v], Gate::And(..)) {
            continue;
        }
        let c = best[v].expect("live gate has a cut");
        chosen[v] = Some(c);
        stack.extend(c.leaves().iter().map(|&l| l as usize));
    }
    // Depths along the chosen cuts.
    for v in 0..n.gates.len() {
        if let Some(mut c) = chosen[v] {
            c.depth = c.kind.area()
                + c.leaves()
                    .iter()
                    .map(|&l| chosen[l as usize].map_or(0, |x| x.depth))
                    .max()
                    .unwrap_or(0);
            chosen[v] = Some(c);
        }
    }
    chosen
}

// ---------------------------------------------------------------------------
// Counting

struct Counted {
    by_owner: BTreeMap<u32, Estimate>,
    memories: Vec<(String, MemoryImpl, Resources)>,
}

fn count(n: &Netlist, live: &Live, mapping: &Mapping, memories: &[MemoryPlan]) -> Counted {
    let mut by_owner: BTreeMap<u32, Estimate> = BTreeMap::new();
    for (v, c) in mapping.chosen.iter().enumerate() {
        if let Some(c) = c {
            by_owner.entry(n.owner[v]).or_default().resources.luts += c.kind.area();
        }
    }
    // Two LUTs that share an input and together read at most five signals
    // fit one LUT6 with two outputs; Vivado's utilization counts the pair
    // once. Pair greedily, smallest first, within each owner.
    let mut small: Vec<(u32, &Cut)> = mapping
        .chosen
        .iter()
        .enumerate()
        .filter_map(|(v, c)| c.as_ref().map(|c| (n.owner[v], c)))
        .filter(|(_, c)| c.kind == Kind::Lut && c.size <= 4)
        .collect();
    small.sort_by_key(|(owner, c)| (*owner, c.size));
    let mut by_leaf: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (i, (owner, c)) in small.iter().enumerate() {
        for &leaf in c.leaves() {
            by_leaf.entry((*owner, leaf)).or_default().push(i);
        }
    }
    let mut paired = vec![false; small.len()];
    for i in 0..small.len() {
        if paired[i] {
            continue;
        }
        let (owner, a) = small[i];
        let mut partner = None;
        'search: for &leaf in a.leaves() {
            for &j in &by_leaf[&(owner, leaf)] {
                if j != i && !paired[j] && (a.sign | small[j].1.sign).count_ones() <= 5 {
                    let union = a
                        .leaves()
                        .iter()
                        .chain(small[j].1.leaves())
                        .collect::<std::collections::BTreeSet<_>>()
                        .len();
                    if union <= 5 {
                        partner = Some(j);
                        break 'search;
                    }
                }
            }
        }
        if let Some(j) = partner {
            paired[i] = true;
            paired[j] = true;
            by_owner.entry(owner).or_default().resources.luts -= 1;
        }
    }
    // Registers a DSP absorbs: its product register (fed by a DSP output)
    // and its operand registers (read only by DSP inputs).
    let mut readers = vec![0u32; n.gates.len()];
    let mut dsp_readers = vec![0u32; n.gates.len()];
    for v in 0..n.gates.len() {
        if let (true, Gate::And(a, b)) = (live.gates[v], n.gates[v]) {
            readers[var(a)] += 1;
            readers[var(b)] += 1;
        }
    }
    for (i, cell) in n.cells.iter().enumerate() {
        if live.cells[i] {
            for &l in &cell.inputs {
                readers[var(l)] += 1;
                if matches!(cell.kind, CellKind::Dsp { .. }) {
                    dsp_readers[var(l)] += 1;
                }
            }
        }
    }
    for &r in &n.roots {
        readers[var(r)] += 1;
    }
    let from_dsp = |l: Lit| {
        let v = var(l);
        n.driver[v] != NONE && matches!(n.cells[n.driver[v] as usize].kind, CellKind::Dsp { .. })
    };
    let mut q_of = vec![NONE; n.cells.len()];
    for v in 0..n.gates.len() {
        if n.driver[v] != NONE {
            q_of[n.driver[v] as usize] = v as u32;
        }
    }
    let mut mems: Vec<(String, MemoryImpl, Resources)> = memories
        .iter()
        .map(|m| (m.name.clone(), MemoryImpl::Removed, Resources::default()))
        .collect();
    for (i, cell) in n.cells.iter().enumerate() {
        if !live.cells[i] {
            continue;
        }
        let r = &mut by_owner.entry(cell.owner).or_default().resources;
        match &cell.kind {
            CellKind::Register => {
                let q = q_of[i] as usize;
                let operand = q_of[i] != NONE && readers[q] > 0 && readers[q] == dsp_readers[q];
                if !from_dsp(cell.inputs[0]) && !operand {
                    r.ffs += 1;
                }
            }
            CellKind::Carry { bits } => {
                r.carry4 += bits.div_ceil(4);
                // A propagate signal that is a plain source still takes a LUT.
                for &p in &cell.inputs {
                    if p > TRUE && !matches!(n.gates[var(p)], Gate::And(..)) {
                        r.luts += 1;
                    }
                }
            }
            CellKind::Dsp { blocks, luts } => {
                r.dsp += blocks;
                r.luts += luts;
            }
            CellKind::Memory { index } => {
                let plan = &memories[*index];
                mems[*index].1 = plan.implementation;
                mems[*index].2 = plan.resources;
            }
            CellKind::Wire => {}
        }
    }
    // A ROM built as logic: its LUTs and register are already counted under
    // its owner; report them on the memory too.
    for (i, plan) in memories.iter().enumerate() {
        if plan.implementation == MemoryImpl::Logic {
            let owner = plan.owner;
            let used = by_owner
                .get(&owner)
                .map(|e| e.resources)
                .unwrap_or_default();
            mems[i].2 = used;
            mems[i].1 = if used == Resources::default() {
                MemoryImpl::Removed
            } else {
                MemoryImpl::Logic
            };
        }
    }
    let _ = live;
    Counted {
        by_owner,
        memories: mems,
    }
}

/// Arrival times (ns) and LUT levels of every live variable, and the worst
/// at the roots of each owner.
fn timing(
    n: &Netlist,
    live: &Live,
    mapping: &Mapping,
    distributed: &[bool],
    by_owner: &mut BTreeMap<u32, Estimate>,
) {
    let t = XC7;
    let count = n.gates.len();
    let mut arrival = vec![0f64; count];
    let mut levels = vec![0u32; count];
    let lit_time = |l: Lit, arrival: &[f64]| arrival[var(l)];
    for v in 0..count {
        if !live.gates[v] {
            continue;
        }
        match n.gates[v] {
            Gate::Const => {}
            Gate::Source => {
                if n.driver[v] == NONE {
                    continue;
                }
                let cell = &n.cells[n.driver[v] as usize];
                let inputs = cell
                    .inputs
                    .iter()
                    .map(|&l| lit_time(l, &arrival))
                    .fold(0.0, f64::max);
                let input_levels = cell
                    .inputs
                    .iter()
                    .map(|&l| levels[var(l)])
                    .max()
                    .unwrap_or(0);
                match &cell.kind {
                    CellKind::Register => arrival[v] = t.clock_to_q,
                    CellKind::Carry { bits } => {
                        arrival[v] =
                            inputs + t.lut + t.carry_entry + t.carry4 * f64::from(bits.div_ceil(4));
                        levels[v] = input_levels + 1;
                    }
                    CellKind::Dsp { .. } => {
                        arrival[v] = inputs + t.net + t.dsp;
                        levels[v] = input_levels;
                    }
                    CellKind::Memory { index } => {
                        arrival[v] = if distributed.get(*index).copied().unwrap_or(false) {
                            t.clock_to_q
                        } else {
                            t.bram_clock_to_out
                        };
                    }
                    CellKind::Wire => {
                        arrival[v] = inputs;
                        levels[v] = input_levels;
                    }
                }
            }
            Gate::And(..) => {
                if let Some(c) = mapping.chosen[v] {
                    let mut a: f64 = 0.0;
                    let mut l = 0;
                    for &leaf in c.leaves() {
                        a = a.max(arrival[leaf as usize]);
                        l = l.max(levels[leaf as usize]);
                    }
                    if c.kind == Kind::Lut {
                        arrival[v] = a + t.net + t.lut;
                        levels[v] = l + 1;
                    } else {
                        // Inside the slice: no route, no LUT level.
                        arrival[v] = a + t.muxf;
                        levels[v] = l;
                    }
                }
            }
        }
    }
    let mut finish = |owner: u32, l: Lit| {
        let e = by_owner.entry(owner).or_default();
        let v = var(l);
        e.delay_ns = e.delay_ns.max(arrival[v] + t.net + t.setup);
        e.levels = e.levels.max(levels[v]);
    };
    for (i, cell) in n.cells.iter().enumerate() {
        if live.cells[i] {
            for &l in &cell.inputs {
                finish(cell.owner, l);
            }
        }
    }
    for &r in &n.roots {
        finish(0, r);
    }
}

// ---------------------------------------------------------------------------
// Memories

struct MemoryPlan {
    name: String,
    implementation: MemoryImpl,
    resources: Resources,
    owner: u32,
}

/// Block RAM primitives for a `depth` x `width` simple dual-port RAM:
/// `(ramb36, ramb18, banks)`.
fn block_ram(depth: u64, width: u64) -> (u32, u32, u64) {
    const RAMB18: [(u64, u64); 6] = [
        (16384, 1),
        (8192, 2),
        (4096, 4),
        (2048, 9),
        (1024, 18),
        (512, 36),
    ];
    const RAMB36: [(u64, u64); 7] = [
        (32768, 1),
        (16384, 2),
        (8192, 4),
        (4096, 9),
        (2048, 18),
        (1024, 36),
        (512, 72),
    ];
    let mut best = (u64::MAX, 0, 0, 0);
    for (configs, size) in [(&RAMB18[..], 1), (&RAMB36[..], 2)] {
        for &(d, w) in configs {
            let banks = depth.div_ceil(d);
            let n = banks * width.div_ceil(w);
            let cost = n * size;
            if cost < best.0 {
                best = (
                    cost,
                    if size == 2 { n } else { 0 },
                    if size == 1 { n } else { 0 },
                    banks,
                );
            }
        }
    }
    (best.1 as u32, best.2 as u32, best.3)
}

/// LUT RAM for a `depth` x `width` simple dual-port RAM with its read
/// register: `(lutram, luts, ffs)`.
fn distributed_ram(depth: u64, width: u64) -> (u32, u32, u32) {
    let (lutram, banks) = if depth <= 32 {
        (4 * width.div_ceil(6), 1)
    } else {
        let banks = depth.div_ceil(64);
        (banks * 4 * width.div_ceil(3), banks)
    };
    // Banks are selected by a mux per bit (four banks to a LUT).
    let luts = if banks > 1 {
        width * banks.div_ceil(4)
    } else {
        0
    };
    (lutram as u32, luts as u32, width as u32)
}

/// What Vivado builds for a memory without an explicit style.
fn auto_style(m: &MemorySpec, width: u64) -> RamStyle {
    if m.contents.is_some() {
        // Vivado builds ROMs from LUTs unless told otherwise (a 4096 x 24 ROM
        // in arty_ethernet's bytelm stayed in LUTs).
        return RamStyle::Distributed;
    }
    // Vivado 2025.2 put 64-deep RAMs of 32 to 64 bits in block RAM and kept
    // 4- and 8-deep ones in LUT RAM.
    let _ = width;
    if m.addr_bits >= 6 {
        RamStyle::Block
    } else {
        RamStyle::Distributed
    }
}

// ---------------------------------------------------------------------------
// Public entry points

impl Logic {
    /// Resources, LUT levels and delay of this graph as one block: inputs
    /// are free signals (as if from registers), outputs must be produced.
    pub fn estimate(&self) -> Estimate {
        self.estimate_with(&Options::default())
    }

    pub fn estimate_with(&self, options: &Options) -> Estimate {
        let mut n = Netlist::new(Registers::default());
        let inputs: Vec<Vec<Lit>> = self
            .inputs()
            .iter()
            .map(|p| (0..p.width).map(|_| n.source()).collect())
            .collect();
        let outputs = n.expand(self, &inputs);
        n.roots = outputs.into_iter().flatten().collect();
        n.finish_registers(options.enable_min_fanout);
        let live = sweep(&n);
        let mapping = map_luts(&n, &live, options);
        let mut counted = count(&n, &live, &mapping, &[]);
        timing(&n, &live, &mapping, &[], &mut counted.by_owner);
        let mut total = Estimate::default();
        for e in counted.by_owner.values() {
            total.resources.add(&e.resources);
            total.levels = total.levels.max(e.levels);
            total.delay_ns = total.delay_ns.max(e.delay_ns);
        }
        total
    }
}

impl Design {
    /// Resources and timing of the whole design, as Vivado would build its
    /// [`Design::verilog`] (parameters at their defaults).
    pub fn estimate(&self) -> Result<DesignEstimate, Error> {
        self.estimate_with(&Options::default())
    }

    pub fn estimate_with(&self, options: &Options) -> Result<DesignEstimate, Error> {
        // Registers that are constant or duplicates are found by rebuilding
        // until nothing changes.
        let mut registers = Registers::default();
        if options.constant_registers == ConstantRegisters::Optimistic {
            let (n, _) = self.build(Registers::default())?;
            registers = n.registers;
            for k in 0..registers.count {
                registers.constant[k] = !registers.keep[k];
            }
        }
        loop {
            let (n, _) = self.build(registers)?;
            let mut r = n.registers;
            let mut changed = false;
            let mut by_d: HashMap<Lit, u32> = HashMap::new();
            let previous = std::mem::take(&mut r.representative);
            r.representative = (0..r.constant.len() as u32).collect();
            for k in 0..r.count {
                if r.keep[k] {
                    continue;
                }
                let d = r.d[k];
                let zero = d == FALSE || d == NONE;
                if r.constant[k] != zero {
                    if options.constant_registers == ConstantRegisters::Conservative && !zero {
                        // Conservative sets only grow.
                    } else {
                        r.constant[k] = zero;
                        changed = true;
                    }
                }
                if r.constant[k] {
                    continue;
                }
                // Registers with the same input are one (computed afresh each
                // round: an input changes when an assumed constant is dropped).
                r.representative[k] = *by_d.entry(d).or_insert(k as u32);
            }
            changed |= r.representative != previous;
            registers = r;
            if !changed {
                break;
            }
        }
        let (mut n, plans) = self.build(registers)?;
        n.finish_registers(options.enable_min_fanout);
        let live = sweep(&n);
        let mapping = map_luts(&n, &live, options);
        let mut counted = count(&n, &live, &mapping, &plans);
        let distributed: Vec<bool> = plans
            .iter()
            .map(|p| p.implementation == MemoryImpl::Distributed)
            .collect();
        timing(&n, &live, &mapping, &distributed, &mut counted.by_owner);

        let mut result = DesignEstimate {
            memories: counted.memories,
            ..Default::default()
        };
        for (i, u) in self.units.iter().enumerate() {
            let e = counted
                .by_owner
                .get(&(i as u32 + 1))
                .cloned()
                .unwrap_or_default();
            result.units.push((u.name.to_string(), e));
        }
        result.core = counted.by_owner.get(&0).cloned().unwrap_or_default();
        let mut total = result.core.clone();
        for (_, e) in &result.units {
            total.resources.add(&e.resources);
            total.levels = total.levels.max(e.levels);
            total.delay_ns = total.delay_ns.max(e.delay_ns);
        }
        for (i, (_, implementation, r)) in result.memories.iter().enumerate() {
            // ROMs as logic are already in their owner's count.
            if *implementation != MemoryImpl::Logic {
                total.resources.add(r);
            }
            let _ = i;
        }
        // ROM owners are past the units; fold them into the total.
        for (owner, e) in &counted.by_owner {
            if *owner as usize > self.units.len() {
                total.resources.add(&e.resources);
                total.levels = total.levels.max(e.levels);
                total.delay_ns = total.delay_ns.max(e.delay_ns);
            }
        }
        result.total = total;
        Ok(result)
    }

    /// The design as one bit-level netlist.
    fn build(&self, registers: Registers) -> Result<(Netlist, Vec<MemoryPlan>), Error> {
        let mut n = Netlist::new(registers);
        let mut signals: HashMap<String, Vec<Lit>> = HashMap::new();
        let leaves = |schema: &Schema| -> Result<Vec<u16>, Error> {
            schema.leaves().iter().map(|(_, s)| s.width()).collect()
        };
        let bind =
            |signals: &mut HashMap<String, Vec<Lit>>, names: &[String], bits: Vec<Vec<Lit>>| {
                for (name, b) in names.iter().zip(bits) {
                    signals.insert(name.clone(), b);
                }
            };

        // Parameters are constants.
        for p in &self.params {
            let value = crate::system::param_signals(p);
            let widths = leaves(&p.schema)?;
            let bits = widths
                .iter()
                .zip(&p.default)
                .map(|(&w, v)| Netlist::const_lits(v, usize::from(w)))
                .collect();
            bind(&mut signals, &value, bits);
        }
        // Inputs, through their boundary registers.
        for i in &self.inputs {
            let used = crate::system::input_signals(i);
            let widths = leaves(&i.schema)?;
            let bits: Vec<Vec<Lit>> = widths
                .iter()
                .map(|&w| (0..w).map(|_| n.source()).collect())
                .collect();
            let bits = if i.registered {
                bits.into_iter()
                    .map(|b| b.into_iter().map(|l| n.reg(l, false)).collect())
                    .collect()
            } else {
                bits
            };
            bind(&mut signals, &used, bits);
        }
        // Port signals from outside.
        for p in &self.ports {
            signals.insert(format!("{}_req_ready", p.name), vec![n.source()]);
            signals.insert(format!("{}_rsp_valid", p.name), vec![n.source()]);
            let names = crate::system::port_signals(p, "rsp", &p.response);
            let widths = leaves(&p.response)?;
            let bits = widths
                .iter()
                .map(|&w| (0..w).map(|_| n.source()).collect())
                .collect();
            bind(&mut signals, &names, bits);
        }
        // Unit state registers (owner = unit index + 1).
        let mut state_keys: Vec<Vec<Vec<u32>>> = Vec::new();
        for (ui, u) in self.units.iter().enumerate() {
            n.current = ui as u32 + 1;
            let mut keys = Vec::new();
            for (_, name, w) in self.state_ports(u)? {
                let k: Vec<u32> = (0..w).map(|_| n.register(false)).collect();
                let bits = k.iter().map(|&key| n.q(key)).collect();
                signals.insert(name, bits);
                keys.push(k);
            }
            state_keys.push(keys);
        }
        n.current = 0;
        // Memory read data.
        let mut plans = Vec::new();
        let mut rom_reads: Vec<(usize, Vec<u32>)> = Vec::new();
        for (mi, m) in self.memories.iter().enumerate() {
            let width = u64::from(m.element.width()?);
            let depth = 1u64 << m.addr_bits;
            let style = match m.style {
                RamStyle::Auto => auto_style(m, width),
                s => s,
            };
            let name = format!("{}_rdata", m.name);
            let owner = (self.units.len() + 1 + mi) as u32;
            if m.contents.is_some() && style == RamStyle::Distributed {
                // A ROM as logic: its register is built below, once the
                // address is known; read data comes from that register.
                n.current = owner;
                let keys: Vec<u32> = (0..width).map(|_| n.register(false)).collect();
                let bits = keys.iter().map(|&k| n.q(k)).collect();
                n.current = 0;
                signals.insert(name, bits);
                rom_reads.push((mi, keys));
                plans.push(MemoryPlan {
                    name: m.name.to_string(),
                    implementation: MemoryImpl::Logic,
                    resources: Resources::default(),
                    owner,
                });
                continue;
            }
            let (implementation, resources) = if style == RamStyle::Block {
                let (ramb36, ramb18, banks) = block_ram(depth, width);
                let luts = if banks > 1 {
                    (width * banks.div_ceil(4)) as u32
                } else {
                    0
                };
                let ffs = if banks > 1 {
                    64 - (banks - 1).leading_zeros()
                } else {
                    0
                };
                (
                    MemoryImpl::Block,
                    Resources {
                        ramb36,
                        ramb18,
                        luts,
                        ffs,
                        ..Default::default()
                    },
                )
            } else {
                let (lutram, luts, ffs) = distributed_ram(depth, width);
                (
                    MemoryImpl::Distributed,
                    Resources {
                        lutram,
                        luts,
                        ffs,
                        ..Default::default()
                    },
                )
            };
            plans.push(MemoryPlan {
                name: m.name.to_string(),
                implementation,
                resources,
                owner,
            });
            // The memory cell is created once its inputs are known; reserve
            // its outputs now as sources it will drive.
            let bits: Vec<Lit> = (0..width).map(|_| n.source()).collect();
            signals.insert(name, bits);
        }
        // Crossings: synchronized values in their destination domain.
        let mut cross_out: Vec<Vec<Lit>> = Vec::new();
        for c in &self.crossings {
            let width: u16 = leaves(&c.schema)?.iter().sum();
            let bits: Vec<Lit> = (0..width).map(|_| n.source()).collect();
            signals.insert(format!("{}_sync", c.name), bits.clone());
            cross_out.push(bits);
        }

        let get =
            |signals: &HashMap<String, Vec<Lit>>, names: &[String]| -> Result<Vec<Lit>, Error> {
                let mut out = Vec::new();
                for name in names {
                    out.extend(
                        signals
                            .get(name)
                            .ok_or_else(|| Error(format!("estimate: unknown signal `{name}`")))?,
                    );
                }
                Ok(out)
            };

        // Units: their outputs, then their next state.
        for (ui, u) in self.units.iter().enumerate() {
            n.current = ui as u32 + 1;
            let pipelined = u.pipelined()?;
            let logic = &pipelined.logic;
            let state = self.state_ports(u)?;
            let (ins, outs) = self.unit_wiring(u)?;
            let mut inputs: Vec<Vec<Lit>> = Vec::new();
            for port in logic.inputs() {
                if let Some((_, name, _)) = state.iter().find(|(p, _, _)| *p == port.name) {
                    inputs.push(get(&signals, std::slice::from_ref(name))?);
                } else if let Some(name) = ins.get(&port.name) {
                    inputs.push(get(&signals, std::slice::from_ref(name))?);
                } else {
                    // The pipeline hold input: a small counter outside the
                    // step function drives it.
                    let key = n.register(false);
                    inputs.push(vec![n.q(key)]);
                    n.d(key, TRUE);
                }
            }
            let outputs = n.expand(logic, &inputs);
            for (oi, port) in logic.outputs().iter().enumerate() {
                if let Some(si) = state.iter().position(|(p, _, _)| *p == port.name) {
                    for (bit, &key) in state_keys[ui][si].iter().enumerate() {
                        n.d(key, outputs[oi][bit]);
                    }
                } else if let Some(name) = outs.get(&port.name) {
                    signals.insert(name.clone(), outputs[oi].clone());
                } else {
                    // The pipeline stall output feeds the hold counter.
                    n.roots.push(outputs[oi][0]);
                }
            }
        }
        n.current = 0;

        // Memories: their cells (or a ROM's logic) on the now-known ports.
        let mut rom_iter = rom_reads.into_iter().peekable();
        for (mi, m) in self.memories.iter().enumerate() {
            let read = self
                .reads
                .iter()
                .find(|r| r.memory == m.name)
                .ok_or_else(|| Error(format!("memory `{}` has no read", m.name)))?;
            let raddr = get(&signals, &self.source_signals(&read.address)?)?;
            if rom_iter.peek().is_some_and(|(i, _)| *i == mi) {
                let (_, keys) = rom_iter.next().expect("peeked");
                n.current = plans[mi].owner;
                let contents = m.contents.as_ref().expect("a ROM");
                for (bit, &key) in keys.iter().enumerate() {
                    let column: Vec<bool> = (0..1usize << m.addr_bits)
                        .map(|a| contents.get(a).is_some_and(|v| v.bit(bit)))
                        .collect();
                    let d = rom_bit(&mut n, &raddr, &column);
                    n.d(key, d);
                }
                n.current = 0;
                continue;
            }
            let mut inputs = raddr;
            if let Some(w) = self.writes.iter().find(|w| w.memory == m.name) {
                for s in [&w.enable, &w.address, &w.data] {
                    inputs.extend(get(&signals, &self.source_signals(s)?)?);
                }
            }
            let rdata = signals[&format!("{}_rdata", m.name)].clone();
            let index = n.cells.len() as u32;
            n.cells.push(Cell {
                kind: CellKind::Memory { index: mi },
                inputs,
                owner: 0,
            });
            for l in rdata {
                n.driver[var(l)] = index;
            }
        }

        // Crossings: a kept source register, two synchronizer stages, and
        // the Gray code around them.
        for (ci, c) in self.crossings.iter().enumerate() {
            let src = get(&signals, &self.source_signals(&c.source)?)?;
            let gray = matches!(c.kind, crate::system::CrossKind::Gray);
            let encoded: Vec<Lit> = if gray {
                (0..src.len())
                    .map(|i| match src.get(i + 1) {
                        Some(&next) => n.xor(src[i], next),
                        None => src[i],
                    })
                    .collect()
            } else {
                src
            };
            let q: Vec<Lit> = encoded.iter().map(|&l| n.reg(l, true)).collect();
            let s1: Vec<Lit> = q.iter().map(|&l| n.reg(l, true)).collect();
            let s2: Vec<Lit> = s1.iter().map(|&l| n.reg(l, true)).collect();
            let decoded: Vec<Lit> = if gray {
                let mut out = vec![FALSE; s2.len()];
                let mut acc = FALSE;
                for i in (0..s2.len()).rev() {
                    acc = n.xor(acc, s2[i]);
                    out[i] = acc;
                }
                out
            } else {
                s2
            };
            // The synchronized value drives the sources reserved earlier.
            for (&reserved, &value) in cross_out[ci].iter().zip(&decoded) {
                alias(&mut n, reserved, value);
            }
        }

        // Outputs and port requests leave the design.
        for o in &self.outputs {
            let bits = get(&signals, &self.source_signals(&o.source)?)?;
            for l in bits {
                let l = if o.registered { n.reg(l, false) } else { l };
                n.roots.push(l);
            }
        }
        for p in &self.ports {
            for s in [&p.req_valid, &p.req, &p.rsp_ready] {
                let bits = get(&signals, &self.source_signals(s)?)?;
                n.roots.extend(bits);
            }
        }
        Ok((n, plans))
    }

    fn source_signals(&self, source: &Source) -> Result<Vec<String>, Error> {
        self.source_names(source, "estimate")
    }
}

/// Make the reserved source `reserved` stand for `value` (a value used
/// before it is built, such as a crossing's output) through a cell that
/// costs nothing.
fn alias(n: &mut Netlist, reserved: Lit, value: Lit) {
    let index = n.cells.len() as u32;
    n.cells.push(Cell {
        kind: CellKind::Wire,
        inputs: vec![value],
        owner: 0,
    });
    n.driver[var(reserved)] = index;
}

/// One bit of a ROM as a mux tree on the address, shared by hashing.
fn rom_bit(n: &mut Netlist, addr: &[Lit], column: &[bool]) -> Lit {
    fn build(n: &mut Netlist, addr: &[Lit], column: &[bool]) -> Lit {
        if column.len() == 1 {
            return if column[0] { TRUE } else { FALSE };
        }
        let half = column.len() / 2;
        let top = addr[column.len().trailing_zeros() as usize - 1];
        let lo = build(n, addr, &column[..half]);
        let hi = build(n, addr, &column[half..]);
        n.mux(top, hi, lo)
    }
    build(n, addr, column)
}

#[cfg(test)]
mod tests {
    //! The expanded bit netlist must compute what the graph computes: random
    //! graphs of the operations expanded to gates only (no carry chains or
    //! DSPs, whose outputs the netlist leaves opaque) are simulated and
    //! compared with the IR interpreter.
    use super::*;
    use crate::ir::{Builder, NodeId};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// The value of every variable for one input assignment; equality
    /// chains (carry cells with one output) are the AND of their inputs.
    fn simulate(n: &Netlist, assign: &HashMap<usize, bool>) -> Vec<bool> {
        let mut value = vec![false; n.gates.len()];
        let lit_value = |value: &[bool], l: Lit| value[var(l)] ^ (l & 1 == 1);
        for v in 0..n.gates.len() {
            value[v] = match n.gates[v] {
                Gate::Const => false,
                Gate::And(a, b) => lit_value(&value, a) && lit_value(&value, b),
                Gate::Source if n.driver[v] == NONE => assign[&v],
                Gate::Source => {
                    let cell = &n.cells[n.driver[v] as usize];
                    match cell.kind {
                        CellKind::Carry { .. } => cell.inputs.iter().all(|&l| lit_value(&value, l)),
                        CellKind::Wire => lit_value(&value, cell.inputs[0]),
                        _ => panic!("unexpected cell"),
                    }
                }
            };
        }
        value
    }

    #[test]
    fn expanded_gates_compute_the_graph() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for trial in 0..300 {
            let mut b = Builder::default();
            let width = 1 + rng.below(9) as u16;
            let mut pool: Vec<NodeId> = (0..3)
                .map(|i| b.input(&format!("i{i}"), width).unwrap())
                .collect();
            for _ in 0..12 {
                let x = pool[rng.below(pool.len() as u64) as usize];
                let y = pool[rng.below(pool.len() as u64) as usize];
                let node = match rng.below(9) {
                    0 => b.binary(Binary::And, x, y),
                    1 => b.binary(Binary::Or, x, y),
                    2 => b.binary(Binary::Xor, x, y),
                    3 => b.not(x),
                    4 => {
                        let c = b.binary(Binary::Eq, x, y).unwrap();
                        let z = pool[rng.below(pool.len() as u64) as usize];
                        b.mux(c, y, z)
                    }
                    5 => {
                        let c = b.slice(x, 0, 1).unwrap();
                        b.mux(c, x, y)
                    }
                    6 => {
                        let k = b.constant(width, rng.next()).unwrap();
                        let c = b.binary(Binary::Ne, x, k).unwrap();
                        b.mux(c, k, y)
                    }
                    7 => {
                        let k = b.constant(width, rng.next()).unwrap();
                        b.binary(Binary::Xor, x, k)
                    }
                    _ => b.shift(x, rng.below(u64::from(width)) as u32, rng.below(2) == 0),
                }
                .unwrap();
                pool.push(node);
            }
            let out = *pool.last().unwrap();
            b.output("y", out).unwrap();
            let logic = b.finish().unwrap();

            let mut n = Netlist::new(Registers::default());
            let inputs: Vec<Vec<Lit>> = logic
                .inputs()
                .iter()
                .map(|p| (0..p.width).map(|_| n.source()).collect())
                .collect();
            let outputs = n.expand(&logic, &inputs);
            for _ in 0..16 {
                let values: Vec<u64> = (0..3).map(|_| rng.next() & ((1 << width) - 1)).collect();
                let mut assign = HashMap::new();
                for (port, &v) in inputs.iter().zip(&values) {
                    for (bit, &l) in port.iter().enumerate() {
                        assign.insert(var(l), (v >> bit) & 1 == 1);
                    }
                }
                let sim = simulate(&n, &assign);
                let expected = logic.evaluate(&values).unwrap()[0].to_u64().unwrap();
                let got = outputs[0].iter().enumerate().fold(0u64, |acc, (bit, &l)| {
                    acc | (u64::from(sim[var(l)] ^ (l & 1 == 1)) << bit)
                });
                assert_eq!(got, expected, "trial {trial}, inputs {values:?}");
            }
        }
    }
}
