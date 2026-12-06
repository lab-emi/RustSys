<p align="center">
  <img src="docs/assets/rustsys-wordmark.svg" alt="RustSys — Bounded synthesis &amp; formal LEC" width="360">
</p>

<p align="center">
  <strong>Clean-room, pure-Rust SystemVerilog-2017 synthesis, RTL linting, automatic SRAM inference, and SAT/IC3 formal equivalence checking (LEC).</strong><br>
  33.8×–47.4× faster than Yosys + ABC · 6.6× less RAM · Zero <code>sv2v</code> · Zero Verilator · Pure-Rust LEC · Three open PDKs<br><br>
  <a href="https://lab-emi.github.io/RustEDA/modules/rustsys/">Documentation</a> ·
  <a href="https://github.com/lab-emi/RustEDA">RustEDA Suite</a> ·
  <a href="https://lab-emi.github.io/RustEDA/benchmarks/">Benchmarks</a> ·
  <a href="docs/development-status.md">Development Status</a> ·
  <a href="LICENSE">Apache-2.0</a>
</p>

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/rustsys-banner.svg">
  <img src="docs/assets/rustsys-banner.gif" alt="RustSys pipeline: Verilog RTL to AIG optimization, standard-cell mapping, and formal equivalence checking" width="1200">
</picture>

## Why RustSys?

Legacy open-source ASIC front-ends chain four separate tools — **sv2v** (SystemVerilog lowering), **Verilator** (RTL linting), **Yosys + ABC** (synthesis & mapping), and external **ABC / Eqy** scripts (equivalence checking) — taking minutes and hundreds of megabytes of RAM on medium RISC-V cores. **RustSys** replaces the entire front-end in a single clean-room Rust binary across **IHP SG13G2**, **SKY130A**, and **GF180MCU D**:

- **33.8×–47.4× Faster Synthesis & 6.6× Less RAM**: Synthesizes Ibex + 2 hard SRAMs in **3.07 s** (**2.19 s** direct) and **113.5 MiB RSS** vs **103.91 s / 747.7 MiB** in Yosys + ABC, with **−1.8% smaller area** and **4 fewer logic levels** (`36` vs `40`).
- **Native SystemVerilog-2017 (Zero `sv2v`)**: Directly elaborates packages, `typedef struct packed`, `interface`/`modport`, interface & instance arrays, `generate for`, `defparam`, `inout`, and `case` pragmas — matching `sv2v + Yosys + ABC` on **12 / 12** SV-2017 feature suites and proving bare Ibex directly from SV in **6.6–7.4 s** across all three PDKs.
- **Macro-Aware Timing-Driven Synthesis (`--goal delay` + `opt-timing`)**: Supports opaque hard SRAM macro buses during timing-driven AIG optimization (IHP `8.5 ns`: WNS `-1.11 → +0.89 ns`, `104.1 → 131.5 MHz`; GF180 `65 ns`: `+2.02 → +3.56 ns`, `0` DRVs, ABC `&cec` proven).
- **Built-In RTL Linter (`rustsys lint`) & Pure-Rust Formal LEC (`rustsys lec`)**: Catches **33 / 33** lint mutants in **4.88 ms** (`0` false positives, 8 Verilator-corroborated classes) and proves **24 / 24** 3-PDK equivalence checks matching ABC across **321 renamed** and **46 inverted** DFFs while catching **44 / 44** hostile mutants with concrete counterexamples.
- **Automatic Hard-SRAM & RegFile Inference (`--infer-sram`)**: Detects behavioral synchronous memories in RTL and emits `RustSRAM` compiler manifests — cutting standard-cell count by **10×–1,822×** (`0 / 3,200` `iverilog` mismatches) and closing full SoC RTL-to-GDS with **81.1× fewer stdcells** and **127.7× lower VCD power**.

---

## Verified Benchmarks & Oracle Parity

All measurements come from receipt-backed black-box comparisons against **Yosys 0.71**, **ABC 1.01**, **Verilator 5.054**, **OpenSTA 3.2.0**, and **Icarus Verilog 13.0** ([Benchmarks](https://lab-emi.github.io/RustEDA/benchmarks/) · [Phase 10 Campaign](https://lab-emi.github.io/RustEDA/benchmarks/phase10-pure-rust-campaign/)):

| Benchmark / Verification Gate | RustSys | Reference (`Yosys + ABC` / `Verilator`) | Delta / Verdict |
| --- | ---: | ---: | --- |
| **Ibex + 2 SRAMs synthesis** (IHP SG13G2, 3-run median) | **3.07 s** (`2.19 s` direct) | `103.91 s` (Yosys + ABC) | **33.8× faster** (`47.4×` direct) |
| **Peak memory** (same Ibex synthesis) | **113.5 MiB** | `747.7 MiB` | **6.6× less RAM** |
| **Post-synth QoR** (Ibex stdcell area / logic depth) | **145,227 µm² / 36** | `147,867 µm² / 40` | **−1.8% area, −4 levels** |
| **Macro-aware `--goal delay` + `opt-timing`** (IHP 8.5 ns) | **WNS `+0.89 ns` (`131.5 MHz`)** | Baseline `-1.11 ns` (`104.1 MHz`) | **0 DRVs, ABC `&cec` proven** |
| **Native SV-2017 (zero `sv2v`)** | **12 / 12** feature suites | `sv2v + Yosys + ABC` | **100% parity** |
| **Native RTL Lint (`rustsys lint`)** | **33 / 33 mutants** (`4.88 ms`) | `Verilator 5.054` (8 classes) | **0 false positives** |
| **Pure-Rust Formal LEC (`rustsys lec`)** | **24 / 24** proofs · **44 / 44** mut. | `ABC 1.01` (`321` ren. / `46` inv. FF) | **0 false proofs** |
| **Auto SRAM Inference (`--infer-sram`)** | **10 / 10** PDK cases | `iverilog` (`0/3,200` mismatches) | **10×–1,822× fewer stdcells** |

---

## Core Capabilities

- **Daemonless revisioned workspaces & unified CLI**: Uses `RustEDA-Common` (`--workspace`, `workspace.lock`, `--base-rev` optimistic concurrency, `rusteda.v1` JSON) or zero-overhead direct CLI mode (`rustsys synth`, `rustsys lint`, `rustsys lec`) with unified global `--device <auto|cpu|gpu|metal|cuda>` (default `auto`, honoring `$RUSTEDA_DEVICE`, with guaranteed CPU fallback when neither Metal nor CUDA is available), `--threads 0` (all logical cores), `--format <text|json>`, and multi-file `lec --gold` + `-I`/`-D` support.
- **Bit-Exact CPU, Apple Metal & CUDA Priority-Cut Mapping**: Supports pure-Rust Rayon CPU, Apple Silicon Metal (`--device metal`), and NVIDIA CUDA (`--device cuda`) priority-cut mapping passes producing **bit-identical mapped netlists** across CPU, Metal, CUDA, and `--device auto` (1.64× Metal speedup vs 1T on `K=32`; `--device auto` keeps narrow-level designs on multi-core CPU to avoid GPU overhead).
- **Bounded AIG optimization & tri-PDK Liberty mapping**: Explicit `max_cuts`, `max_expansions`, and memory budgets prevent blowups on reconvergent datapaths across `sky130_fd_sc_hd`, `gf180mcu_fd_sc_mcu7t5v0`/`9t5v0`, `ihp-sg13g2`, and `ez130_8t`.
- **Standalone & in-flow formal LEC**: Native SAT/IC3 equivalence (`rustsys lec`) accepting repeatable `--gold` files, `-I` include directories, and `-D` defines, plus bit-exact AIGER miter export for independent ABC CEC/DSEC corroboration; exhausted budgets always report coded `LEC003` (`unverified`), never a pass.

## Quick Start

```sh
# Build release CLI (or via superproject: ./dev build RustSys --release)
cargo build --release -p rustsys-cli

# Lint raw SystemVerilog-2017 directly (zero Verilator)
target/release/rustsys lint --format json --top chip -- rtl/*.sv

# Synthesize SV-2017 with automatic SRAM inference, macro-aware timing & --device auto (default)
target/release/rustsys synth --top chip --lib cells.lib \
  --goal delay --infer-sram --sram-manifest sram/manifest.json \
  --out mapped.v --report synth.json -- rtl/*.sv

# Prove formal equivalence across multi-file golden RTL and mapped/routed gate netlist
target/release/rustsys lec --format json --top chip --lib cells.lib \
  -I rtl/include --gold rtl/pkg.sv --gold rtl/chip.sv --gate mapped.v
```

See [Quickstart](docs/guide/quickstart.md), [Synthesis Guide](docs/guide/synthesis.md), [Equivalence Checking](docs/guide/checking.md), and [CLI Reference](docs/reference/cli.md).

## Honest Scope & Known Limits

- **Bounded formal proofs**: When a complex sequential cone hits its SAT/IC3 step or time budget, `rustsys lec` returns coded `LEC003` (`unverified`) rather than claiming equivalence.
- **Language coverage**: Targets synthesizable SystemVerilog-2017 and Verilog-2005; unsupported simulation-only constructs emit explicit diagnostics rather than silent drops.
- **Historical archive**: Withdrawn historical PULPissimo synthesis timings remain documented with full provenance in [PULPissimo Archive](https://lab-emi.github.io/RustEDA/benchmarks/pulpissimo/) and [Development Status](docs/development-status.md).

## License

Apache-2.0 — see [LICENSE](LICENSE).
