---
title: RustSys — Pure-Rust SystemVerilog-2017 Synthesis, Lint & Formal LEC
description: Clean-room pure-Rust RTL synthesis (33.8x-47.4x faster than Yosys+ABC), zero-sv2v SystemVerilog-2017, native lint, --infer-sram, and SAT/IC3 formal equivalence checking.
---

# RustSys

Clean-room, pure-Rust **SystemVerilog-2017 synthesis**, **RTL linting (`rustsys lint`)**, **macro-aware timing optimization (`--goal delay`)**, **automatic SRAM inference (`--infer-sram`)**, and **SAT/IC3 formal equivalence checking (`rustsys lec`)** — replacing `sv2v`, `Verilator --lint-only`, `Yosys + ABC`, and external LEC scripts across **IHP SG13G2**, **SKY130A**, and **GF180MCU D**.

[All RustEDA modules](https://lab-emi.github.io/RustEDA/) · [Benchmarks](https://lab-emi.github.io/RustEDA/benchmarks/) · [Phase 10 Campaign](https://lab-emi.github.io/RustEDA/benchmarks/phase10-pure-rust-campaign/) · [Development status](development-status.md)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="assets/rustsys-banner.svg">
  <img src="assets/rustsys-banner.gif" alt="RustSys pipeline: Verilog RTL to AIG optimization, standard-cell mapping, and formal equivalence checking" width="1200">
</picture>

## Highlights

| Benchmark / Gate (receipt-backed) | RustSys | Reference (`Yosys + ABC` / `Verilator`) | Delta |
| --- | ---: | ---: | --- |
| **Ibex + 2 SRAMs** (IHP SG13G2 / EZ130, 3-run median) | **3.07 s** (`2.19 s` direct) | `103.91 s` | **33.8× faster** (`47.4×` direct) |
| **Same-lib `ihp_aes_core` / `ihp_picorv32_top`** (M6, live Yosys 0.71) | **1.03 s** (`263.4k µm²`) / **0.47 s** | `5.60 s` (`265.7k µm²`) / `1.99 s` | **5.46× faster & −0.9% area** / **4.23× faster** |
| **Peak memory** (same Ibex synthesis) | **113.5 MiB** | `747.7 MiB` | **6.6× less RAM** |
| **Post-synth QoR** (area / logic depth) | **145,227 µm² / 36** | `147,867 µm² / 40` | **−1.8% area, −4 levels** |
| **Macro-aware `--goal delay` + `opt-timing`** (IHP 8.5 ns) | **WNS `+0.89 ns` (`131.5 MHz`)** | Baseline `-1.11 ns` | **0 DRVs, ABC `&cec` proven** |
| **SV-2017 zero-`sv2v` / `rustsys lint` / `rustsys lec`** | **12/12 SV · 33/33 lint · 24/24 LEC** | `sv2v` / `Verilator` / `ABC 1.01` | **44/44 LEC mutants caught** |
| **Auto SRAM inference (`--infer-sram`)** | **10 / 10 PDK cases** | `iverilog` (`0/3,200` mismatches) | **10×–1,822× fewer stdcells** |
| **Compute & CLI (`--device auto`)** | **CPU, Apple Metal & CUDA** | Unified suite CLI (`--threads 0`) | **Bit-identical netlists; guaranteed CPU fallback** |

## Guides & Reference

- **Get started**: [Installation](guide/installation.md) · [Quickstart](guide/quickstart.md) · [Synthesis](guide/synthesis.md) · [AI Agents](guide/agents.md)
- **Verification**: [Equivalence checking](guide/checking.md) · [Dual-PDK testing](verification/pdk.md) · [Requirements](verification/requirements.md)
- **Reference**: [CLI](reference/cli.md) · [Language support](reference/language-support.md) · [Reports](reference/reports.md) · [Architecture](architecture/index.md)

## Known Limits

- Exhausted SAT/IC3 equivalence budgets always report coded `LEC003` (`unverified`), never a pass.
- Non-synthesizable simulation constructs emit explicit diagnostics instead of silent drops.
- Historical campaign receipts and the withdrawn full-SoC PULPissimo measurements are archived under [Development status](development-status.md) and [RustEDA Benchmarks](https://lab-emi.github.io/RustEDA/benchmarks/).
