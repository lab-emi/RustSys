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

## Scope

On the historical PicoRV32 run the strict equivalence check returned `LEC004`. A completed physical run cannot override that result. Treat bounded and inconclusive proofs separately from proven equivalence.

Check proof scope and timeouts. Native equivalence uses SAT, FRAIG sweeping and induction. ABC supplies external PDR checks.

## Quick start

Build the command-line tool from a recursive checkout and inspect its
supported options before selecting a backend or process.

```sh
cargo build --locked --release --bin rustsys
target/release/rustsys --help
```

## Documentation

- [Benchmarks](docs/guide/benchmarks.md)
- [CLI guide](docs/reference/cli.md)
- [Performance](docs/guide/performance.md)

## Acknowledgments

Yosys and ABC provide executable references. The [archive notices](THIRD_PARTY_NOTICES.md) cover the SERV RTL, including its ISC files and Apache-2.0 decoder.

## License

See the [Apache license](LICENSE), [project notice](NOTICE) and
[third-party notices](THIRD_PARTY_NOTICES.md).
