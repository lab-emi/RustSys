<p align="center">
  <img src="docs/assets/rustsys-wordmark.svg" alt="RustSys" width="360">
</p>

# RustSys

Synthesis and equivalence, implemented in Rust. Synthesize a SystemVerilog subset, lint RTL and compare netlists.

[Documentation](docs/index.md) · [RustEDA](https://github.com/lab-emi/RustEDA) · [License](LICENSE)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/rustsys-banner.svg">
  <img src="docs/assets/rustsys-banner.gif" alt="RustSys workflow for synthesis and equivalence" width="1200">
</picture>

## What it does

Start here when you have synthesizable RTL and want to know what hardware it
describes. RustSys elaborates a supported SystemVerilog subset, checks for common
mistakes and maps logic into cells from a selected library. The mapped netlist can
then enter placement. Keep the original module and parameters available for a
separate equivalence check.

## Try it

From this repository, use the pinned Rust toolchain. This command builds the CLI and
shows the available inputs without installing a PDK.

```console
$ cargo run --locked --release --bin rustsys -- synth --help
```

Look for the options that select the top module, input files and target library. For
a first design, inspect the elaborated ports before synthesis. A wrong parameter or
signedness can change the circuit even when mapping completes.

## Use it with other tools

Pass the mapped Verilog and matching Liberty data to RustSTA for timing or to
RustROAD for placement. Keep the clock and reset assumptions with the design. To
compare with Yosys, give both tools the same source list, parameter values and
library. Compare behavior before using cell counts to judge the result.

## How it is checked

Use `lint` to catch width and connectivity problems and `lec` to compare RTL against
a netlist. Native equivalence uses SAT solving, FRAIG sweeping and induction. ABC
supplies external PDR checks in separate experiments. A failing proof needs a
counterexample or a precise record of where the prover stopped.

See the [CLI guide](docs/reference/cli.md) for details.

## Results

<!-- facts:RustSys -->
The historical PicoRV32 run returned `LEC004`. A completed physical run cannot override an inconclusive proof.
<!-- /facts:RustSys -->

## Limits

An inconclusive result leaves the candidate unverified. Review proof depth, black
boxes, initialization assumptions and any timeout. Unsupported language features may
require a smaller reproducer. Preserve the failing configuration when simplifying
the source.

## Acknowledgements

Yosys and ABC provide executable references. The [archive notices](THIRD_PARTY_NOTICES.md) cover the SERV RTL, including its ISC files and Apache-2.0 decoder.

## Contribute and license

For synthesis issues include the top name, port declarations, relevant library cells
and the smallest input that reproduces the problem. Sign off contributions with `git
commit -s`. See the [Apache license](LICENSE), [project notice](NOTICE) and
[third-party notices](THIRD_PARTY_NOTICES.md).
