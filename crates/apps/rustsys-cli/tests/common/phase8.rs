// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Bounded test inputs and local oracle discovery for the Phase 8 suites.

#![allow(dead_code)]
#![deny(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("phase8-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn write(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command.current_dir(&self.0);
        command
    }

    pub fn cli(&self) -> Command {
        self.command(env!("CARGO_BIN_EXE_rustsys"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn ok(command: &mut Command) -> Output {
    let output = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        string(&output.stdout),
        string(&output.stderr)
    );
    output
}

pub fn string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}\n{}\n{}",
            string(&output.stdout),
            string(&output.stderr)
        )
    })
}

pub fn external(name: &str) -> Option<PathBuf> {
    let candidates = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let home = std::env::var_os("HOME").map(|p| PathBuf::from(p).join("bin"));
    let found = candidates
        .into_iter()
        .chain(home)
        .map(|p| p.join(name))
        .find(|p| p.is_file());
    if found.is_none() {
        assert!(
            std::env::var_os("RUSTSYS_REQUIRE_PHASE8_ORACLES").is_none(),
            "missing oracle {name}"
        );
    }
    found
}

pub const PDKS: &[(&str, &str, &str)] = &[
    (
        "ihp",
        "RUSTSYS_IHP_LIB",
        "ihp-open-pdk/0fb193056ce47b8dcc2d6634037123ff14fc49e5e65948bd024a630380e08842/root/ihp-sg13g2/libs.ref/sg13g2_stdcell/lib/sg13g2_stdcell_typ_1p20V_25C.lib",
    ),
    (
        "sky130",
        "RUSTSYS_SKY130_LIB",
        "sky130/3f30905e77ada11356a5098441448049bb2084ef83d9dcb23642006b5acd1ec2/root/ciel/sky130/versions/e7a6777d157a9d94c7ac757457b9e4309e9e9000/sky130A/libs.ref/sky130_fd_sc_hd/lib/sky130_fd_sc_hd__tt_025C_1v80.lib",
    ),
    (
        "gf180",
        "RUSTSYS_GF180_LIB",
        "gf180mcu/ed7228f6a47790ce8d9f717d59513a0ae86a2c4e5d35bf605875e4b799dc0c09/root/share/pdk/gf180mcuD/libs.ref/gf180mcu_fd_sc_mcu7t5v0/lib/gf180mcu_fd_sc_mcu7t5v0__tt_025C_3v30.lib",
    ),
];

pub fn pdk(index: usize) -> Option<PathBuf> {
    let (name, env, relative) = PDKS[index];
    let path = std::env::var_os(env).map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("pdks").join(relative))
    });
    let path = path.filter(|p| p.is_file());
    if path.is_none() {
        assert!(
            std::env::var_os("RUSTSYS_REQUIRE_PHASE8_ORACLES").is_none(),
            "missing {name} Liberty. Set {env}"
        );
    }
    path
}

pub fn quoted(path: &Path) -> String {
    format!(
        "\"{}\"",
        path.display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

pub fn abc_cec(d: &Scratch, abc: &Path, a: &Path, b: &Path) {
    let command = format!("&cec -T 45 {} {}", quoted(a), quoted(b));
    let output = ok(d.command(abc).args(["-c", &command]));
    assert!(
        string(&output.stdout).contains("Networks are equivalent"),
        "{}\n{}",
        string(&output.stdout),
        string(&output.stderr)
    );
}

/// Canonicalizes combinational AIGER ports by bit symbol before ABC compares by position.
/// Flattening in Yosys can change wire IDs and therefore the order of aliased inputs.
pub fn canonical_aiger(ascii: &Path, binary: &Path) -> (Vec<String>, Vec<String>) {
    framed_aiger(ascii, binary, 1)
}

/// The external oracle observes each reset-initialized time frame with fresh inputs.
/// Canonical names make every frame's primary interface identical on the two sides.
pub fn framed_aiger(ascii: &Path, binary: &Path, frames: u32) -> (Vec<String>, Vec<String>) {
    use std::io::Write;
    let input = std::fs::read_to_string(ascii).unwrap();
    let mut lines = input.lines();
    let num = |text: &str| text.parse::<u32>().unwrap();
    let mut header = lines.next().unwrap().split_ascii_whitespace();
    assert_eq!(header.next(), Some("aag"));
    let counts: Vec<u32> = header.map(num).collect();
    let [max, n_in, n_latch, n_out, n_and] = *counts.as_slice() else {
        panic!("expected AIGER, {counts:?}")
    };
    if frames == 1 {
        assert_eq!(n_latch, 0);
    }
    let ins: Vec<_> = (0..n_in).map(|_| num(lines.next().unwrap())).collect();
    let latches: Vec<_> = (0..n_latch)
        .map(|_| {
            let values: Vec<_> = lines
                .next()
                .unwrap()
                .split_ascii_whitespace()
                .map(num)
                .collect();
            let [q, d, init @ ..] = values.as_slice() else {
                panic!("bad AIGER latch: {values:?}")
            };
            let init = init.first().copied().unwrap_or(0);
            assert!(init <= 1, "reset must initialize every latch: {values:?}");
            (*q, *d, init)
        })
        .collect();
    let outs: Vec<_> = (0..n_out).map(|_| num(lines.next().unwrap())).collect();
    let gates: Vec<_> = (0..n_and)
        .map(|_| {
            let values: Vec<_> = lines
                .next()
                .unwrap()
                .split_ascii_whitespace()
                .map(num)
                .collect();
            let [lhs, a, b] = *values.as_slice() else {
                panic!("bad AIGER gate: {values:?}")
            };
            (lhs, a, b)
        })
        .collect();
    let mut ports = [Vec::new(), Vec::new()];
    for line in lines.take_while(|line| *line != "c") {
        let (key, name) = line.split_once(' ').unwrap();
        let group = match key.as_bytes()[0] {
            b'i' => 0,
            b'o' => 1,
            b'l' => continue,
            _ => panic!("unexpected AIGER port: {line}"),
        };
        ports[group].push((name.to_owned(), num(&key[1..]) as usize));
    }
    let [mut inputs, mut outputs] = ports;
    assert_eq!(inputs.len(), n_in as usize);
    assert_eq!(outputs.len(), n_out as usize);
    inputs.sort_unstable();
    outputs.sort_unstable();
    let mut mapping = vec![0u32; max as usize + 1];
    let mut state: Vec<_> = latches.iter().map(|(_, _, v)| *v).collect();
    let literal = |l: u32, map: &[u32]| map[l as usize / 2] ^ (l & 1);
    let mut data = Vec::new();
    let mut logic = Vec::new();
    writeln!(
        data,
        "aig {} {} 0 {} {}",
        (n_in + n_and) * frames,
        n_in * frames,
        n_out * frames,
        n_and * frames
    )
    .unwrap();
    let varint = |data: &mut Vec<u8>, mut n: u32| {
        while n >= 128 {
            data.push((n as u8 & 127) | 128);
            n >>= 7;
        }
        data.push(n as u8);
    };
    for frame in 0..frames {
        for (index, (_, old)) in inputs.iter().enumerate() {
            mapping[ins[*old] as usize / 2] = 2 * (n_in * frame + index as u32 + 1);
        }
        for (&(q, _, _), current) in latches.iter().zip(&state) {
            mapping[q as usize / 2] = *current;
        }
        for (index, &(lhs, a, b)) in gates.iter().enumerate() {
            let new = 2 * (n_in * frames + n_and * frame + index as u32 + 1);
            let a = literal(a, &mapping);
            let b = literal(b, &mapping);
            varint(&mut logic, new - a.max(b));
            varint(&mut logic, a.abs_diff(b));
            mapping[lhs as usize / 2] = new;
        }
        for (_, old) in &outputs {
            writeln!(data, "{}", literal(outs[*old], &mapping)).unwrap();
        }
        for (&(_, d, _), current) in latches.iter().zip(&mut state) {
            *current = literal(d, &mapping);
        }
    }
    data.extend(logic);
    for (prefix, ports) in [('i', &inputs), ('o', &outputs)] {
        for frame in 0..frames as usize {
            for (index, (name, _)) in ports.iter().enumerate() {
                writeln!(
                    data,
                    "{prefix}{} f{frame}_{name}",
                    frame * ports.len() + index
                )
                .unwrap();
            }
        }
    }
    std::fs::write(binary, data).unwrap();
    (
        inputs.into_iter().map(|(n, _)| n).collect(),
        outputs.into_iter().map(|(n, _)| n).collect(),
    )
}
