# RustSys third-party notices

Project code is covered by the [Apache License 2.0](LICENSES/Apache-2.0.txt).
Retain [NOTICE](NOTICE) and all applicable upstream notices with copies.
Dependencies and external inputs keep their own terms.

## Archived benchmark inputs

The [design registry](verification/benchmarks/open-hardware/designs.json)
records revisions, file selections and configurations. It covers lowRISC
Ibex (Apache-2.0), Claire Xenia Wolf's PicoRV32 (ISC), Olof Kindgren's SERV
and the LiteX VexRiscv package (MIT). The package's generic license header
alone does not establish attribution for generated RTL. Verify the input and
generated design before reusing a netlist.

The [SERV inventory](verification/benchmarks/open-hardware/serv-members.json)
maps each historical copy and link to its upstream file and copyright line.
Retain [NOTICE](NOTICE), [ISC](LICENSES/ISC.txt) and
[Apache-2.0](LICENSES/Apache-2.0.txt). Run the
[streaming check](verification/benchmarks/open-hardware/audit_serv.py) before
handling the archives. Do not redistribute individual chunks.

[OpenC910](verification/benchmarks/open-hardware/large-designs.json) comes
from the XuanTie project under Apache-2.0. The [additional library record](verification/benchmarks/open-hardware/additional-pdks.json)
pins [ETH Zürich's EZ130 8T v1.1](https://iip.ethz.ch/ez-library/ihp130-8t.html)
(Apache-2.0). Cite Oscar Castañeda et al.,
[An Open-Source Standard-Cell Library for IHP 130 nm Developed by Students](https://arxiv.org/abs/2609.29965),
2026. Other evidence archives remain outside downloadable releases until
all embedded inputs and transformations have been reviewed.

## Documentation site

The standalone Material site includes [browser dependency notices](docs/_tools/site-notices.txt).
Run `python3 docs/_tools/package_material.py .work/docs-site` after a
fresh strict build and before sharing the export. This checks the
reviewed theme files, removes unused search languages and the unused
favicon, and includes `license.txt`, `notice.txt` and `site-notices.txt`.
Keep all three files with a copy of the site.
