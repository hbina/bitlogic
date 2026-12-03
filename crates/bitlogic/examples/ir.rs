//! Print a `system!`'s IR: a producer and a consumer joined through a RAM,
//! with a ROM, a param, inputs and outputs (the system of
//! `tests/system.rs`).
//!
//! ```text
//! cargo run --example ir                      # structure and every unit's graph
//! cargo run --example ir -- structure         # structure only
//! cargo run --example ir -- mermaid > pipe.mmd  # Mermaid flowchart of everything
//! cargo run --example ir -- mermaid cons         # draw only `cons` in full
//! ```
//!
//! Any other `system!` prints the same way: `my_system::ir_text()`, or
//! `my_system::design()?.to_mermaid(None)`.
use bitlogic::{Bits, LogicValue, bits, logic};
use std::error::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct Cfg {
    step: Bits<8>,
    enable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct Ctl {
    go: bool,
    bump: Bits<8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct ProdState {
    wr: Bits<4>,
    count: Bits<8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct ProdIn {
    state: ProdState,
    cfg: Cfg,
    ctl: Ctl,
    rd: Bits<4>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct ProdOut {
    state: ProdState,
    we: bool,
    waddr: Bits<4>,
    wdata: Bits<8>,
}

/// Write `count` into the ring while `go` and there is room.
#[logic]
fn produce(i: ProdIn) -> ProdOut {
    let s = i.state;
    let full = s.wr + bits::<4>(1) == i.rd;
    let we = i.cfg.enable && i.ctl.go && !full;
    ProdOut {
        state: ProdState {
            wr: if we { s.wr + bits::<4>(1) } else { s.wr },
            count: if we {
                s.count + i.cfg.step + i.ctl.bump
            } else {
                s.count
            },
        },
        we,
        waddr: s.wr,
        wdata: s.count,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub enum Phase {
    Idle,
    Wait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct ConsState {
    rd: Bits<4>,
    phase: Phase,
    sum: Bits<16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct ConsIn {
    state: ConsState,
    wr: Bits<4>,
    data: Bits<8>,
    scale: Bits<6>,
    poke: Bits<8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, LogicValue)]
pub struct ConsOut {
    state: ConsState,
    raddr: Bits<4>,
    rom_addr: Bits<3>,
    odd: bool,
}

/// Address a filled slot (Idle), then add it, its ROM scale and `poke` (Wait).
#[logic]
fn consume(i: ConsIn) -> ConsOut {
    let s = i.state;
    ConsOut {
        state: match s.phase {
            Phase::Idle => ConsState {
                rd: s.rd,
                phase: if i.wr != s.rd {
                    Phase::Wait
                } else {
                    Phase::Idle
                },
                sum: s.sum,
            },
            Phase::Wait => ConsState {
                rd: s.rd + bits::<4>(1),
                phase: Phase::Idle,
                sum: s.sum
                    + bits::<8>(0).concat::<8, 16>(i.data)
                    + bits::<10>(0).concat::<6, 16>(i.scale)
                    + bits::<8>(0).concat::<8, 16>(i.poke),
            },
        },
        raddr: s.rd,
        rom_addr: s.rd.slice::<3>(0),
        odd: s.sum.bit(0),
    }
}

const SCALES: [u64; 8] = [3, 1, 4, 1, 5, 9, 2, 6];

bitlogic::system! {
    /// Producer and consumer joined through a RAM.
    pub mod pipe {
        param cfg: Cfg = Cfg { step: bits(3), enable: true };
        input ctl: Ctl, registered;
        input poke: Bits<8>;
        ram ring: Bits<8>, addr_bits = 4, style = distributed;
        rom scale: Bits<6>, addr_bits = 3, contents = SCALES.map(bits::<6>);
        unit prod: ProdState = produce(ProdIn { state, cfg, ctl, rd: cons.state.rd });
        unit cons: ConsState = consume(ConsIn {
            state,
            wr: prod.state.wr,
            data: ring.rdata,
            scale: scale.rdata,
            poke,
        });
        write ring(prod.we, prod.waddr, prod.wdata);
        read ring(cons.raddr);
        read scale(cons.rom_addr);
        output sum: Bits<16> = cons.state.sum;
        output odd: bool = cons.odd, registered;
        output going: bool = ctl.go;
        output step: Bits<8> = cfg.step;
        output peek: Bits<8> = ring.rdata;
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let design = pipe::design()?;
    match args.first().map(String::as_str) {
        None | Some("text") => print!("{}", pipe::ir_text()?),
        Some("structure") => print!("{}", design.structure_text()),
        Some("mermaid") => {
            let units: Vec<&str> = args[1..].iter().map(String::as_str).collect();
            let only = (!units.is_empty()).then_some(units.as_slice());
            print!("{}", design.to_mermaid(only)?);
        }
        Some(other) => {
            return Err(format!("unknown mode `{other}`: use text, structure or mermaid").into());
        }
    }
    Ok(())
}
