<p align="center">
  <img src="docs/assets/rustsys-wordmark.svg" alt="RustSys — Bounded synthesis &amp; formal LEC" width="360">
</p>

<p align="center">
  <strong>Clean-room, pure-Rust SystemVerilog-2017 synthesis, RTL linting, automatic SRAM inference, and SAT/IC3 formal equivalence checking (LEC).</strong><br>
  1.08×–6.61× faster same-host synthesis vs Yosys 0.71+ABC (0.48–0.60 s, 0% GPU audited) · Zero <code>sv2v</code> · 33/33 lint · 24/24 SAT/IC3 LEC<br><br>
  <a href="https://lab-emi.github.io/RustEDA/modules/rustsys/">Documentation</a> ·
  <a href="https://github.com/lab-emi/RustEDA">RustEDA Suite</a> ·
  <a href="https://lab-emi.github.io/RustEDA/benchmarks/multi-design/">Apple M6 Benchmarks</a> ·
  <a href="docs/development-status.md">Development Status</a> ·
  <a href="LICENSE">Apache-2.0</a>
</p>

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/rustsys-banner.svg">
  <img src="docs/assets/rustsys-banner.gif" alt="RustSys pipeline: Verilog RTL to AIG optimization, standard-cell mapping, and formal equivalence checking" width="1200">
</picture>

## Why RustSys?

Legacy open-source ASIC front-ends chain four separate tools — **sv2v** (SystemVerilog lowering), **Verilator** (RTL linting), **Yosys + ABC** (synthesis & mapping), and external **ABC / Eqy** scripts (equivalence checking). **RustSys** replaces the entire front-end in a single clean-room Rust binary across **IHP SG13G2**, **SKY130A**, and **GF180MCU D**:

- **1.08×–6.61× Faster Same-Host Synthesis vs. Live Yosys 0.71 + ABC (`0% GPU` / `100% CPU`, empirically audited)**: Measured head-to-head on the exact same Apple M6 Mac (`12` cores, `macOS 27.3 arm64`) on SHA-256-identical standard-cell libraries (`sg13g2_stdcell` and `sky130_fd_sc_hd`), `RustSys` synthesizes `ihp_aes_core` in **`0.60 s`** vs `3.99 s` (**`6.61×` faster**), `ihp_picorv32_top` in **`0.48 s`** vs `1.79 s` (**`3.74×` faster**), `ihp_sha256_core` in **`0.48 s`** vs `0.64 s` (**`1.34×` faster**), and `sky130_sha256_core` in **`0.58 s`** vs `0.63 s` (**`1.08×` faster**).
- **Native SystemVerilog-2017 (Zero `sv2v`)**: Directly elaborates packages, `typedef struct packed`, `interface`/`modport`, interface & instance arrays, `generate for`, `defparam`, `inout`, and `case` pragmas — matching `sv2v + Yosys + ABC` on **12 / 12** SV-2017 feature suites.
- **Macro-Aware Timing-Driven Synthesis (`--goal delay` + `opt-timing`)**: Supports opaque hard SRAM macro buses during timing-driven AIG optimization (IHP `8.5 ns`: WNS `-1.11 → +0.89 ns`, `104.1 → 131.5 MHz`; GF180 `65 ns`: `+2.02 → +3.56 ns`, `0` DRVs, ABC `&cec` proven).
- **Built-In RTL Linter (`rustsys lint`) & Pure-Rust Formal LEC (`rustsys lec`)**: Catches **33 / 33** lint mutants in **4.88 ms** (`0` false positives, 8 Verilator-corroborated classes) and proves **24 / 24** 3-PDK equivalence checks matching ABC across **321 renamed** and **46 inverted** DFFs while catching **44 / 44** hostile mutants with concrete counterexamples.
- **Automatic Hard-SRAM & RegFile Inference (`--infer-sram`)**: Detects behavioral synchronous memories in RTL and emits `RustSRAM` compiler manifests — cutting standard-cell count by **10×–1,822×** (`0 / 3,200` `iverilog` mismatches) and closing full SoC RTL-to-GDS with **24.55×** fewer stdcells on `sv_sram_soc` and **81.1×** fewer stdcells / **127.7×** lower VCD power on `memory_top`.
- **Exact RTL Interface Extraction (`rustsys inspect-interface`)**: Extracts resolved module port directions, packed vector ranges, signedness, and parameters directly from SystemVerilog-2017/Verilog RTL (verified across a `200` positive / `100` negative interface corpus), powering `RustSchem`'s live RTL symbol import and geometry-preserving re-sync (`112 ms` P95 warm sync).

---

## Verified Same-Host Apple M6 Benchmarks & Oracle Parity

All measurements come from live black-box comparisons against **Yosys 0.71**, **ABC 1.01**, **Verilator 5.054**, **OpenSTA 3.2.0**, and **Icarus Verilog 13.0** on the exact same Apple M6 Mac ([Same-Host Multi-Design](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/) · [Phase 10 Campaign](https://lab-emi.github.io/RustEDA/benchmarks/phase10-pure-rust-campaign/)):

| Benchmark / Verification Gate (Apple M6) | RustSys | Reference (`Yosys 0.71+ABC` / `Verilator`) | Delta / Verdict | Compute / GPU |
| --- | ---: | ---: | --- | :---: |
| **`ihp_aes_core` synthesis** (`sg13g2_stdcell`) | **0.60 s** | `3.99 s` (Yosys 0.71+ABC) | **6.61× faster**, native `lec` PROVEN | **CPU (0% GPU)** |
| **`ihp_picorv32_top` synthesis** (`sg13g2_stdcell`) | **0.48 s** | `1.79 s` (Yosys 0.71+ABC) | **3.74× faster**, Yosys post-PnR CEC PASS¹ | **CPU (0% GPU)** |
| **`ihp_sha256_core` / `sky130_sha256_core`** | **0.48 s** / **0.58 s** | `0.64 s` / `0.63 s` (Yosys 0.71+ABC) | **1.34× / 1.08× faster**, native `lec` PROVEN | **CPU (0% GPU)** |
| **Macro-aware `--goal delay` + `opt-timing`** (IHP 8.5 ns) | **WNS `+0.89 ns` (`131.5 MHz`)** | Baseline `-1.11 ns` (`104.1 MHz`) | **0 DRVs, ABC `&cec` proven** | **CPU (0% GPU)** |
| **Native SV-2017 (zero `sv2v`)** | **12 / 12** feature suites | `sv2v + Yosys + ABC` | **100% parity** | **CPU (0% GPU)** |
| **Native RTL Lint (`rustsys lint`)** | **33 / 33 mutants** (`6.13 ms`) | `Verilator 5.054` (8 classes) | **0 false positives** | **CPU (0% GPU)** |
| **Pure-Rust Formal LEC (`rustsys lec`)** | **24 / 24** proofs · **44 / 44** mut. | `ABC 1.01` (`321` ren. / `46` inv. FF) | **0 false proofs** | **CPU (0% GPU)** |
| **Auto SRAM Inference (`--infer-sram`)** | **10 / 10** PDK cases | `iverilog` (`0/3,200` mismatches) | **10×–1,822× fewer stdcells** | **CPU (0% GPU)** |
| **Priority-cut mapping (`K = 32`, opt-in GPU)** | **Bit-identical mapped netlist** | `1T` CPU baseline | **Opt-in Metal (`--device auto` keeps E2E on CPU)** | **Opt-in Metal GPU** |

¹ On `ihp_picorv32_top`, strict native `rustsys lec` reports `LEC004` on uninitialized `cpuregs` (`2,143/2,143` state bits, `0` CEX); `--assume-full-case --uninitialized-dont-care` and live Yosys post-PnR CEC both pass.

---

## Core Capabilities

- **Daemonless revisioned workspaces & unified CLI**: Uses `RustEDA-Common` (`--workspace`, `workspace.lock`, `--base-rev` optimistic concurrency, `rusteda.v1` JSON) or zero-overhead direct CLI mode (`rustsys synth`, `rustsys lint`, `rustsys lec`) with unified global `--device <auto|cpu|gpu|metal|cuda>` (default `auto`, honoring `$RUSTEDA_DEVICE`, guaranteed CPU fallback), `--threads 0`, `--format <text|json>`, and multi-file `lec --gold` + `-I`/`-D` support.
- **Bit-Exact CPU, Apple Metal & CUDA Priority-Cut Mapping**: Supports pure-Rust Rayon CPU, Apple Silicon Metal (`--device metal`), and NVIDIA CUDA (`--device cuda`) priority-cut mapping passes producing **bit-identical mapped netlists** across CPU, Metal, CUDA, and `--device auto` (standard E2E synthesis stays **100% CPU / 0% GPU** under `--device auto`).
- **Bounded AIG optimization & tri-PDK Liberty mapping**: Explicit `max_cuts`, `max_expansions`, and memory budgets prevent blowups on reconvergent datapaths across `sky130_fd_sc_hd`, `gf180mcu_fd_sc_mcu7t5v0`/`9t5v0`, and `sg13g2_stdcell`.
- **Standalone & in-flow formal LEC**: Native SAT/IC3 equivalence (`rustsys lec`) plus bit-exact AIGER miter export for independent ABC CEC/DSEC corroboration; exhausted budgets always report coded `LEC003` (`unverified`), never a pass.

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

## License

Apache-2.0 — see [LICENSE](LICENSE).
