---
title: RustSys
description: "Synthesize a SystemVerilog subset, lint RTL and compare netlists."
---

# RustSys

Synthesize a SystemVerilog subset, lint RTL and compare netlists. Check proof scope and timeouts. Native equivalence uses SAT, FRAIG sweeping and induction. ABC supplies external PDR checks.

## Scope

On the historical PicoRV32 run the strict equivalence check returned `LEC004`. A completed physical run cannot override that result. Treat bounded and inconclusive proofs separately from proven equivalence.

## Read the guides

- [Benchmarks](guide/benchmarks.md)
- [CLI guide](reference/cli.md)
- [Performance](guide/performance.md)

## Acknowledgments

Yosys and ABC provide executable references. The [archive notices](../THIRD_PARTY_NOTICES.md) cover the SERV RTL, including its ISC files and Apache-2.0 decoder.
