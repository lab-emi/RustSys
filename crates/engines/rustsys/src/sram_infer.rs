// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! The interchange format and simulation interface of inferred memories.

#![deny(unsafe_code)]

use serde::{Deserialize, Serialize};

pub const DEFAULT_MIN_BITS: u64 = 512;
pub const MANIFEST_FORMAT: &str = "rustsram.infer.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[serde(rename = "1p")]
    SinglePort,
    #[serde(rename = "1r1w")]
    OneReadOneWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadPolicy {
    ReadFirst,
    WriteFirst,
    NoChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub name: String,
    pub direction: PinDirection,
    pub width: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinDirection {
    Input,
    Output,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Macro {
    pub cell_name: String,
    pub instance_path: String,
    pub kind: Kind,
    pub depth: u32,
    pub width: u32,
    pub has_write_mask: bool,
    /// Number of data bits controlled by each RTL mask bit. An unmasked write is one full word.
    pub mask_granularity: u32,
    /// Observable RTL policy. The macro itself is read-first, with any forwarding in the netlist.
    pub read_policy: ReadPolicy,
    pub bits: u64,
    pub pins: Vec<Pin>,
}

impl Macro {
    pub(crate) fn new(
        instance_path: String,
        kind: Kind,
        depth: u32,
        width: u32,
        mask: Option<u32>,
        read_policy: ReadPolicy,
    ) -> Self {
        let (port_kind, addresses) = match kind {
            Kind::SinglePort => ("1p", &["addr"][..]),
            Kind::OneReadOneWrite => ("1r1w", &["raddr", "waddr"][..]),
        };
        let cell_name = format!("rustsram_{port_kind}_{depth}x{width}");
        let address_width = (depth - 1).ilog2() + 1;
        let pins = [("clk", 1), ("en", 1), ("we", 1), ("wmask", width)]
            .into_iter()
            .chain(addresses.iter().map(|&name| (name, address_width)))
            .chain([("din", width), ("dout", width)])
            .map(|(name, width)| Pin {
                name: name.into(),
                direction: if name == "dout" {
                    PinDirection::Output
                } else {
                    PinDirection::Input
                },
                width,
            })
            .collect();
        Self {
            cell_name,
            instance_path,
            kind,
            depth,
            width,
            has_write_mask: mask.is_some(),
            mask_granularity: mask.unwrap_or(width),
            read_policy,
            bits: u64::from(depth) * u64::from(width),
            pins,
        }
    }

    /// Untimed, positive-edge, active-high interface with independent read and write enables.
    /// All geometrically identical instances share this model. Byte masks arrive expanded to
    /// one bit per data bit, and an unmasked write ties all mask bits high.
    pub fn behavioral_verilog(&self) -> String {
        use std::fmt::Write as _;

        let mut text = format!("module {}(\n", self.cell_name);
        for (i, pin) in self.pins.iter().enumerate() {
            let dir = match pin.direction {
                PinDirection::Input => "input wire",
                PinDirection::Output => "output reg",
            };
            let range = if pin.width > 1 {
                format!(" [{}:0]", pin.width - 1)
            } else {
                String::new()
            };
            let comma = if i + 1 < self.pins.len() { "," } else { "" };
            writeln!(text, "  {dir}{range} {}{comma}", pin.name).unwrap();
        }
        let (read_addr, write_addr) = match self.kind {
            Kind::SinglePort => ("addr", "addr"),
            Kind::OneReadOneWrite => ("raddr", "waddr"),
        };
        writeln!(
            text,
            ");\n  reg [{msb}:0] mem [0:{last}];\n  integer bit_index;\n\
             \x20 always @(posedge clk) begin\n\
             \x20   if (en) dout <= mem[{read_addr}];\n\
             \x20   if (we) begin\n\
             \x20     for (bit_index = 0; bit_index < {width}; bit_index = bit_index + 1)\n\
             \x20       if (wmask[bit_index]) mem[{write_addr}][bit_index] <= din[bit_index];\n\
             \x20   end\n  end\nendmodule",
            msb = self.width - 1,
            last = self.depth - 1,
            width = self.width,
        )
        .unwrap();
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub macros: Vec<Macro>,
}

impl Manifest {
    pub(crate) fn new(mut macros: Vec<Macro>) -> Self {
        macros.sort_by(|a, b| a.instance_path.cmp(&b.instance_path));
        Self {
            format: MANIFEST_FORMAT.into(),
            macros,
        }
    }
}
