//! The IR as text and as a Mermaid flowchart, for reading what a `#[logic]`
//! function or a whole `system!` became.
//!
//! [`Logic::to_text`] lists a step function's dataflow graph: its input
//! leaves, every node an output depends on (in order, operands first) and
//! the node each output leaf reads. [`Design::to_text`] lists a `system!`'s
//! structure (clocks, params, inputs, memories, units and their
//! connections, reads, writes, outputs, crossings, ports), then each unit's
//! graph. [`Design::to_mermaid`] draws the same thing as a Mermaid
//! flowchart: one subgraph per unit holding its graph, and the registers,
//! memories and boundary signals between them. [`Logic::to_mermaid`] draws
//! one graph.
//!
//! ```
//! use bitlogic::{bits, logic, Bits, LogicValue};
//! #[derive(Clone, Copy, LogicValue)]
//! struct In { a: Bits<4>, b: Bits<4>, add: bool }
//! #[logic]
//! fn f(i: In) -> Bits<4> { if i.add { i.a + i.b } else { i.a } }
//! let text = f::ir()?.to_text();
//! assert!(text.contains("= add %0, %1"));
//! assert!(text.contains("= mux %2 ? %3 : %0"));
//! let chart = f::ir()?.to_mermaid();
//! assert!(chart.contains("n_2 -->|select| n_4"));
//! # Ok::<(), bitlogic::Error>(())
//! ```
use crate::ir::{Binary, Logic, NodeId, Operation, operands};
use crate::system::{Design, PortSignal, RamStyle, Source, UnitSpec};
use crate::{Error, Schema};
use std::fmt::Write;

impl Logic {
    /// This graph as text: input leaves, the nodes the outputs depend on,
    /// and output leaves. Nodes are numbered `%i` by their index.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        write_logic(&mut out, self, self.schemas(), "");
        out
    }

    /// This graph as a Mermaid flowchart: input leaves, the nodes the
    /// outputs depend on, and output leaves.
    pub fn to_mermaid(&self) -> String {
        let mut out = String::from(MERMAID_HEADER);
        let (inputs, outputs) = leaf_paths(self, self.schemas());
        let live = live(self);
        draw_nodes(&mut out, self, &live, &inputs, "n", "  ");
        for (k, (p, path)) in self.outputs().iter().zip(&outputs).enumerate() {
            let _ = writeln!(
                out,
                "  out_{k}[[\"{}\"]]\n  n_{} --> out_{k}",
                label(&format!("{path}: {}", p.width)),
                p.value.0
            );
        }
        out
    }
}

impl Design {
    /// This system as text: its structure, then each unit's graph (after
    /// the pipeline rules, for a `pipeline` unit).
    pub fn to_text(&self) -> Result<String, Error> {
        let mut out = String::new();
        self.write_structure(&mut out);
        for u in &self.units {
            let logic = unit_logic(u)?;
            let _ = writeln!(out, "\nunit {} step function", u.name);
            write_logic(&mut out, &logic, u.logic.schemas(), "  ");
        }
        Ok(out)
    }

    /// The structure alone, without the units' graphs.
    pub fn structure_text(&self) -> String {
        let mut out = String::new();
        self.write_structure(&mut out);
        out
    }

    /// This system as a Mermaid flowchart. With `units`, only those units'
    /// graphs are drawn in full; the others are one box each.
    pub fn to_mermaid(&self, units: Option<&[&str]>) -> Result<String, Error> {
        mermaid(self, units)
    }

    fn write_structure(&self, out: &mut String) {
        let _ = writeln!(out, "system {}", self.name);
        if self.clocks.is_empty() {
            let _ = writeln!(out, "  clock clk (one domain; reset rst)");
        }
        for c in &self.clocks {
            let period = c
                .period_ns
                .map(|p| format!(", period {p} ns"))
                .unwrap_or_default();
            let _ = writeln!(out, "  clock {}{period}", c.name);
        }
        for p in &self.params {
            let _ = writeln!(out, "  param {}: {}", p.name, schema_name(&p.schema));
            for ((path, leaf), value) in p.schema.leaves().iter().zip(&p.default) {
                let _ = writeln!(out, "    {} = {value}", join(p.name, path, leaf));
            }
        }
        for i in &self.inputs {
            let _ = writeln!(
                out,
                "  input {}: {}{}{}",
                i.name,
                schema_name(&i.schema),
                domain(i.clock),
                if i.registered { ", registered" } else { "" }
            );
        }
        for m in &self.memories {
            let kind = if m.contents.is_some() { "rom" } else { "ram" };
            let style = match m.style {
                RamStyle::Auto => "auto",
                RamStyle::Distributed => "distributed",
                RamStyle::Block => "block",
            };
            let _ = writeln!(
                out,
                "  {kind} {}: {} x {} words (addr_bits {}), style {style}, read latency 1",
                m.name,
                schema_name(&m.element),
                1u64 << m.addr_bits,
                m.addr_bits
            );
            if let Some(contents) = &m.contents {
                let shown: Vec<String> = contents.iter().take(16).map(|v| v.to_string()).collect();
                let more = if contents.len() > 16 { ", ..." } else { "" };
                let _ = writeln!(out, "    contents [{}{more}]", shown.join(", "));
            }
        }
        for u in &self.units {
            let _ = writeln!(
                out,
                "  unit {}: {}{}{}",
                u.name,
                schema_name(&u.state),
                domain(u.clock),
                if u.pipeline { ", pipeline" } else { "" }
            );
            let _ = writeln!(out, "    state register {}.state <- next state", u.name);
            for (field, source) in &u.connections {
                let _ = writeln!(out, "    in {field} <- {}", source_text(source));
            }
        }
        for w in &self.writes {
            let _ = writeln!(
                out,
                "  write {}{}: enable {}, address {}, data {}",
                w.memory,
                domain(w.clock),
                source_text(&w.enable),
                source_text(&w.address),
                source_text(&w.data)
            );
        }
        for r in &self.reads {
            let _ = writeln!(
                out,
                "  read {}{}: address {} -> {}.rdata next cycle",
                r.memory,
                domain(r.clock),
                source_text(&r.address),
                r.memory
            );
        }
        for c in &self.crossings {
            let _ = writeln!(
                out,
                "  cross {}: {} {:?}, {} -> {}, from {}",
                c.name,
                schema_name(&c.schema),
                c.kind,
                c.from,
                c.to,
                source_text(&c.source)
            );
        }
        for p in &self.ports {
            let _ = writeln!(
                out,
                "  port {}: request {}, response {}{}",
                p.name,
                schema_name(&p.request),
                schema_name(&p.response),
                domain(p.clock)
            );
            let _ = writeln!(
                out,
                "    request valid {}, request {}, response ready {}",
                source_text(&p.req_valid),
                source_text(&p.req),
                source_text(&p.rsp_ready)
            );
        }
        for o in &self.outputs {
            let _ = writeln!(
                out,
                "  output {}: {} = {}{}{}",
                o.name,
                schema_name(&o.schema),
                source_text(&o.source),
                domain(o.clock),
                if o.registered { ", registered" } else { "" }
            );
        }
    }
}

/// The graph a unit compiles to: its step function, after the pipeline
/// rules when it has `pipeline`.
fn unit_logic(u: &UnitSpec) -> Result<Logic, Error> {
    if u.pipeline {
        Ok(u.pipelined()?.logic)
    } else {
        Ok(u.logic.clone())
    }
}

fn domain(clock: Option<&str>) -> String {
    clock.map(|c| format!(", clock {c}")).unwrap_or_default()
}

/// `root.path: Type`, or `root: Type` for a scalar root.
fn join(root: &str, path: &str, leaf: &Schema) -> String {
    let name = if path.is_empty() {
        root.to_owned()
    } else {
        format!("{root}.{path}")
    };
    format!("{name}: {}", schema_name(leaf))
}

/// A schema as the Rust type it came from.
pub(crate) fn schema_name(schema: &Schema) -> String {
    match schema {
        Schema::Bool => "bool".into(),
        Schema::Bits(w) => format!("Bits<{w}>"),
        Schema::Struct { name, .. } | Schema::Enum { name, .. } | Schema::Tagged { name, .. } => {
            (*name).into()
        }
        Schema::Array { element, len } => format!("[{}; {len}]", schema_name(element)),
    }
}

/// A connection's source as `system!` writes it, with what it is.
fn source_text(source: &Source) -> String {
    fn dotted(root: &str, path: &[&str]) -> String {
        std::iter::once(root)
            .chain(path.iter().copied())
            .collect::<Vec<_>>()
            .join(".")
    }
    match source {
        Source::Param { name, path } => format!("{} (param)", dotted(name, path)),
        Source::Input { name, path } => format!("{} (input)", dotted(name, path)),
        Source::State { unit, path } => {
            format!(
                "{} (state register)",
                dotted(&format!("{unit}.state"), path)
            )
        }
        Source::Output { unit, path } => format!("{} (combinational)", dotted(unit, path)),
        Source::Rdata { memory } => format!("{memory}.rdata (read register)"),
        Source::Port { name, signal, path } => {
            let s = match signal {
                PortSignal::ReqReady => "req_ready",
                PortSignal::RspValid => "rsp_valid",
                PortSignal::Rsp => "rsp",
            };
            format!("{} (port)", dotted(&format!("{name}.{s}"), path))
        }
        Source::Cross { name } => format!("{name} (crossing)"),
    }
}

/// The leaf path of each port: from `schemas` (the step function's, which a
/// pipelined graph keeps the ports of, in order), else the port's name.
fn leaf_paths(logic: &Logic, schemas: Option<(&Schema, &Schema)>) -> (Vec<String>, Vec<String>) {
    let paths = |schema: Option<&Schema>, ports: &[crate::Port]| -> Vec<String> {
        let mut names: Vec<String> = schema
            .map(|s| s.leaves().into_iter().map(|(p, _)| p).collect())
            .unwrap_or_default();
        // A pipelined graph's extra ports (stall, hold) come last.
        for p in ports.iter().skip(names.len()) {
            names.push(p.name.clone());
        }
        names.truncate(ports.len());
        names
            .into_iter()
            .map(|n| if n.is_empty() { "(value)".into() } else { n })
            .collect()
    };
    (
        paths(schemas.map(|s| s.0), logic.inputs()),
        paths(schemas.map(|s| s.1), logic.outputs()),
    )
}

/// Which nodes some output depends on.
fn live(logic: &Logic) -> Vec<bool> {
    let nodes = logic.nodes();
    let mut live = vec![false; nodes.len()];
    for p in logic.outputs() {
        live[p.value.0] = true;
    }
    for i in (0..nodes.len()).rev() {
        if live[i] {
            for id in operands(&nodes[i].operation) {
                live[id.0] = true;
            }
        }
    }
    live
}

fn binary_name(op: Binary) -> &'static str {
    match op {
        Binary::And => "and",
        Binary::Or => "or",
        Binary::Xor => "xor",
        Binary::Add => "add",
        Binary::Sub => "sub",
        Binary::Eq => "eq",
        Binary::Ne => "ne",
        Binary::Lt => "lt",
        Binary::Le => "le",
        Binary::Gt => "gt",
        Binary::Ge => "ge",
    }
}

/// A node's operation, with operands as `%i`.
fn operation_text(logic: &Logic, id: usize, inputs: &[String]) -> String {
    let node = &logic.nodes()[id];
    let n = |id: &NodeId| format!("%{}", id.0);
    match &node.operation {
        Operation::Input(i) => format!("input {}", inputs[*i]),
        Operation::Constant(v) => format!("const {v}"),
        Operation::Not(a) => format!("not {}", n(a)),
        Operation::Binary(op, a, b) => format!("{} {}, {}", binary_name(*op), n(a), n(b)),
        Operation::Mux { condition, yes, no } => {
            format!("mux {} ? {} : {}", n(condition), n(yes), n(no))
        }
        Operation::Slice { value, offset } => {
            let hi = offset + node.width - 1;
            format!("slice {}[{hi}:{offset}]", n(value))
        }
        Operation::Concat(a, b) => format!("concat {} (high), {} (low)", n(a), n(b)),
        Operation::Shift {
            value,
            amount,
            left,
        } => format!(
            "{} {}, {amount}",
            if *left { "shl" } else { "shr" },
            n(value)
        ),
        Operation::Mul { a, b, signed } => {
            format!("mul{} {}, {}", if *signed { ".s" } else { "" }, n(a), n(b))
        }
        Operation::Reg(a) => format!("reg {} (one cycle later)", n(a)),
    }
}

fn write_logic(out: &mut String, logic: &Logic, schemas: Option<(&Schema, &Schema)>, indent: &str) {
    let (inputs, outputs) = leaf_paths(logic, schemas);
    let live = live(logic);
    let shown = live.iter().filter(|&&l| l).count();
    let _ = writeln!(
        out,
        "{indent}{} inputs, {} outputs, {shown} nodes{}",
        logic.inputs().len(),
        logic.outputs().len(),
        match logic.nodes().len() - shown {
            0 => String::new(),
            n => format!(" ({n} unused, not shown)"),
        }
    );
    for (id, node) in logic.nodes().iter().enumerate() {
        if live[id] {
            let _ = writeln!(
                out,
                "{indent}  %{id}: {} = {}",
                node.width,
                operation_text(logic, id, &inputs)
            );
        }
    }
    // Inputs nothing reads are left out of the node list; name them here.
    for (i, p) in logic.inputs().iter().enumerate() {
        if !live[p.value.0] {
            let _ = writeln!(out, "{indent}  (unread input {})", inputs[i]);
        }
    }
    for (p, name) in logic.outputs().iter().zip(&outputs) {
        let _ = writeln!(out, "{indent}  output {name} = %{}", p.value.0);
    }
}

/// Mermaid's defaults refuse graphs this large; raise its limits.
const MERMAID_HEADER: &str =
    "---\nconfig:\n  maxEdges: 200000\n  maxTextSize: 10000000\n---\nflowchart LR\n";

/// Text for inside a quoted Mermaid label.
fn label(s: &str) -> String {
    s.replace('&', "#amp;")
        .replace('"', "#quot;")
        .replace('<', "#lt;")
        .replace('>', "#gt;")
        .replace('\n', "<br/>")
}

/// A graph's live nodes, `{prefix}_{i}`, and the edges between them. Inputs
/// are stadiums, constants plain boxes, and pipeline registers grey.
fn draw_nodes(
    out: &mut String,
    logic: &Logic,
    live: &[bool],
    inputs: &[String],
    prefix: &str,
    indent: &str,
) {
    for (n, node) in logic.nodes().iter().enumerate() {
        if !live[n] {
            continue;
        }
        let id = format!("{prefix}_{n}");
        if let Operation::Input(i) = node.operation {
            let _ = writeln!(
                out,
                "{indent}{id}([\"{}\"])",
                label(&format!("{}: {}", inputs[i], node.width))
            );
            continue;
        }
        let text = operation_text(logic, n, inputs);
        let mut words = text.split_whitespace();
        let op = words.next().unwrap_or("");
        let shown = if op == "const" {
            format!("{}: {}", words.next().unwrap_or(""), node.width)
        } else {
            format!("%{n} {op}: {}", node.width)
        };
        let class = if op == "reg" { ":::reg" } else { "" };
        let _ = writeln!(out, "{indent}{id}[\"{}\"]{class}", label(&shown));
        let names: &[&str] = match node.operation {
            Operation::Mux { .. } => &["select", "1", "0"],
            Operation::Concat(..) => &["high", "low"],
            _ => &[],
        };
        for (k, a) in operands(&node.operation).iter().enumerate() {
            match names.get(k) {
                Some(name) => {
                    let _ = writeln!(out, "{indent}{prefix}_{} -->|{name}| {id}", a.0);
                }
                None => {
                    let _ = writeln!(out, "{indent}{prefix}_{} --> {id}", a.0);
                }
            }
        }
    }
}

fn mermaid(design: &Design, units: Option<&[&str]>) -> Result<String, Error> {
    let mut out = String::from(MERMAID_HEADER);
    let _ = writeln!(out, "  %% system {}", design.name);
    let _ = writeln!(out, "  classDef reg fill:#ddd,stroke:#555");
    let _ = writeln!(out, "  classDef boundary fill:#eef,stroke:#669");
    let _ = writeln!(out, "  classDef memory fill:#efe,stroke:#696");
    // Boundary and storage elements, one node each.
    for p in &design.params {
        let _ = writeln!(
            out,
            "  param__{}[/\"{}\"/]:::boundary",
            p.name,
            label(&format!("param {}: {}", p.name, schema_name(&p.schema)))
        );
    }
    for i in &design.inputs {
        let _ = writeln!(
            out,
            "  input__{}>\"{}\"]:::boundary",
            i.name,
            label(&format!(
                "input {}: {}{}",
                i.name,
                schema_name(&i.schema),
                if i.registered { "\nregistered" } else { "" }
            ))
        );
    }
    for m in &design.memories {
        let _ = writeln!(
            out,
            "  memory__{}[(\"{}\")]:::memory",
            m.name,
            label(&format!(
                "{} {}: {} x {}",
                if m.contents.is_some() { "rom" } else { "ram" },
                m.name,
                schema_name(&m.element),
                1u64 << m.addr_bits
            ))
        );
    }
    for c in &design.crossings {
        let _ = writeln!(
            out,
            "  cross__{}{{{{\"{}\"}}}}:::boundary",
            c.name,
            label(&format!(
                "cross {} ({:?})\n{} -> {}",
                c.name, c.kind, c.from, c.to
            ))
        );
    }
    for p in &design.ports {
        let _ = writeln!(
            out,
            "  port__{}{{{{\"{}\"}}}}:::boundary",
            p.name,
            label(&format!("port {}", p.name))
        );
    }
    for o in &design.outputs {
        let _ = writeln!(
            out,
            "  output__{}[[\"{}\"]]:::boundary",
            o.name,
            label(&format!(
                "output {}: {}{}",
                o.name,
                schema_name(&o.schema),
                if o.registered { "\nregistered" } else { "" }
            ))
        );
    }

    // Each unit: its state register, then its graph (or one box).
    let full = |name: &str| units.is_none_or(|list| list.contains(&name));
    // Per unit, the node each output leaf path leaves from.
    let mut unit_outputs: Vec<(&str, Vec<(String, String)>)> = Vec::new();
    for u in &design.units {
        let state = format!("state__{}", u.name);
        let _ = writeln!(
            out,
            "  {state}[\"{}\"]:::reg",
            label(&format!(
                "{}.state: {}\nregister",
                u.name,
                schema_name(&u.state)
            ))
        );
        let logic = unit_logic(u)?;
        let (inputs, outputs) = leaf_paths(&logic, u.logic.schemas());
        let _ = writeln!(
            out,
            "  subgraph unit__{}[\"{}\"]",
            u.name,
            label(&format!("unit {}", u.name))
        );
        let _ = writeln!(out, "    direction LR");
        let mut outs = Vec::new();
        if full(u.name) {
            let live = live(&logic);
            let prefix = format!("{}__n", u.name);
            draw_nodes(&mut out, &logic, &live, &inputs, &prefix, "    ");
            for (i, p) in logic.inputs().iter().enumerate() {
                if !live[p.value.0] {
                    let _ = writeln!(
                        out,
                        "    {prefix}_{}([\"{}\"])",
                        p.value.0,
                        label(&format!("{} (unread)", inputs[i]))
                    );
                }
            }
            for (k, (p, path)) in logic.outputs().iter().zip(&outputs).enumerate() {
                let node = format!("{}__out_{k}", u.name);
                let _ = writeln!(
                    out,
                    "    {node}[[\"{}\"]]\n    {prefix}_{} --> {node}",
                    label(&format!("{path}: {}", p.width)),
                    p.value.0
                );
                outs.push((path.clone(), node));
            }
            let _ = writeln!(out, "  end");
            // Input leaves are named by their graph node.
            let input_nodes: Vec<String> = logic
                .inputs()
                .iter()
                .map(|p| format!("{prefix}_{}", p.value.0))
                .collect();
            connect(&mut out, u, &inputs, false, |i| input_nodes[i].clone());
        } else {
            let boxed = format!("{}__box", u.name);
            let count = live(&logic).iter().filter(|&&l| l).count();
            let _ = writeln!(out, "    {boxed}[\"{count} nodes\"]");
            let _ = writeln!(out, "  end");
            for path in &outputs {
                outs.push((path.clone(), boxed.clone()));
            }
            connect(&mut out, u, &inputs, true, |_| boxed.clone());
        }
        // The next state goes back to the state register.
        let mut seen = std::collections::BTreeSet::new();
        for (path, node) in &outs {
            if (path == "state" || path.starts_with("state.")) && seen.insert(node.clone()) {
                let _ = writeln!(out, "  {node} ==>|next| {state}");
            }
        }
        unit_outputs.push((u.name, outs));
    }

    // Everything a unit output drives outside its unit.
    let edge = |out: &mut String, source: &Source, to: &str, text: &str| {
        for from in source_nodes(&unit_outputs, source) {
            if text.is_empty() {
                let _ = writeln!(out, "  {from} --> {to}");
            } else {
                let _ = writeln!(out, "  {from} -->|\"{}\"| {to}", label(text));
            }
        }
    };
    for w in &design.writes {
        let to = format!("memory__{}", w.memory);
        edge(&mut out, &w.enable, &to, "write enable");
        edge(&mut out, &w.address, &to, "write address");
        edge(&mut out, &w.data, &to, "write data");
    }
    for r in &design.reads {
        edge(
            &mut out,
            &r.address,
            &format!("memory__{}", r.memory),
            "read address",
        );
    }
    for c in &design.crossings {
        edge(&mut out, &c.source, &format!("cross__{}", c.name), "");
    }
    for p in &design.ports {
        let to = format!("port__{}", p.name);
        edge(&mut out, &p.req_valid, &to, "req valid");
        edge(&mut out, &p.req, &to, "req");
        edge(&mut out, &p.rsp_ready, &to, "rsp ready");
    }
    for o in &design.outputs {
        edge(&mut out, &o.source, &format!("output__{}", o.name), "");
    }
    Ok(out)
}

/// Edges into unit `u`'s input leaves: from its state register for
/// `state.*`, else from each connection's source.
/// A boxed unit's edges carry whole fields, so they are labelled with the
/// field rather than the leaf.
fn connect(
    out: &mut String,
    u: &UnitSpec,
    inputs: &[String],
    boxed: bool,
    node: impl Fn(usize) -> String,
) {
    let mut drawn = std::collections::BTreeSet::new();
    for (i, path) in inputs.iter().enumerate() {
        let field = path.split('.').next().unwrap_or(path);
        let to = node(i);
        let sources: Vec<String> = if field == "state" {
            vec![format!("state__{}", u.name)]
        } else if let Some((_, source)) = u.connections.iter().find(|(f, _)| *f == field) {
            // Only element nodes here: unit outputs never feed units.
            source_nodes(&[], source)
        } else {
            continue;
        };
        for from in sources {
            if drawn.insert((from.clone(), to.clone())) {
                let text = if boxed { field } else { path };
                let _ = writeln!(out, "  {from} -->|\"{}\"| {to}", label(text));
            }
        }
    }
}

/// The diagram nodes a source's value leaves from.
fn source_nodes(unit_outputs: &[(&str, Vec<(String, String)>)], source: &Source) -> Vec<String> {
    match source {
        Source::Param { name, .. } => vec![format!("param__{name}")],
        Source::Input { name, .. } => vec![format!("input__{name}")],
        Source::State { unit, .. } => vec![format!("state__{unit}")],
        Source::Rdata { memory } => vec![format!("memory__{memory}")],
        Source::Port { name, .. } => vec![format!("port__{name}")],
        Source::Cross { name } => vec![format!("cross__{name}")],
        Source::Output { unit, path } => {
            let prefix = path.join(".");
            let mut nodes: Vec<String> = unit_outputs
                .iter()
                .filter(|(u, _)| u == unit)
                .flat_map(|(_, outs)| outs.iter())
                .filter(|(p, _)| {
                    prefix.is_empty() || *p == prefix || p.starts_with(&format!("{prefix}."))
                })
                .map(|(_, n)| n.clone())
                .collect();
            nodes.dedup();
            nodes
        }
    }
}
