# Planned architecture

The diagrams in the parent directory describe the workspace as it is, and a
pre-commit check keeps them true to the source. The diagrams here describe
the workspace as it will be once the open release milestone (0.7.0) and the
open epics are done. They're drawn at the same three levels (crates, trait
seams and composition), plus a new one for hosts, so you can put each pair
side by side. Milestones mean releases now, and the themes that used to be
milestones are epics, such as remote data (#1644) and verification (#205).

They were drawn on 2026-09-07, with milestone 13 added on 2026-09-29, from the
milestones below. All five have since closed, and their work is mostly built,
so these pages mark what shipped and keep what hasn't:

| Milestone | Title | What it adds to the picture |
| --- | --- | --- |
| [7](https://github.com/openfieldglass/fieldglass/milestone/7) | Formal verification of the decode kernel (Verus) | `fieldglass-verify` proofs over the decode arithmetic, outside the workspace. |
| [10](https://github.com/openfieldglass/fieldglass/milestone/10) | Grid geometry, local tables, and the byte-access seam | The spatial-index seam behind `SourceGrid`, with HEALPix ([§3.150](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp3-150.shtml)) and 2-D coordinate curvilinear grids as its first users. |
| [11](https://github.com/openfieldglass/fieldglass/milestone/11) | fieldglass-wasm: browser host surface | A second host (`fieldglass-wasm`); the `fieldglass` umbrella crate both hosts bind (ADR-0006), with its `Session`, `Error` and conformance suite; the `GridGeometry` type in core; `Palette` as the one color path (#485); `fieldglass-fetchplan`; and the Zarr store walker (#658) and its host command (#659). |
| [12](https://github.com/openfieldglass/fieldglass/milestone/12) | Cleanliness and refactor | The layered workspace of [ADR-0010](../../decisions/0010-a-common-array-model-and-containers-as-drivers.md): a common array model in `core` (#677, #678), `ObjectSource` beside `ByteSource` (#680, #681), the NetCDF view and HDF5 reader on those seams (#684, #682), one Zarr metadata parser (#686), `fetchplan` reshaped to take manifests in and hand a chunk plan out (#685, #687), and the Variables addressing mode under conformance (#679). |
| [13](https://github.com/openfieldglass/fieldglass/milestone/13) | Own the AEC decoder (CCSDS 121.0 / szip) | A codec crate, `fieldglass-aec` ([ADR-0012](../../decisions/0012-own-the-aec-decoder.md)), below the format crates and beside `core`. `grib2` takes it for [5.42](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-42.shtml) (#762), and `netcdf` for the szip filter (#421). |

Later work is folded in where it changes these pictures, such as the shared
JavaScript API (#1073) and its async twins (#1085).

## Rules

- These diagrams aren't checked. `tools/check_architecture_diagrams.py` reads
  only the top level of `docs/architecture/`, and nothing here is checked
  against the source, because a node here is tagged by its issue and may not
  exist yet. Don't move a file from here to the parent directory. Fold its
  changes into the checked diagram instead.
- Every planned Fieldglass node names its milestone or issue. In class
  diagrams the label is `<<planned #N>>`. In flowcharts the node is dashed and
  its label carries `#N`. A node with no tag exists today and is drawn for
  context. Nodes that belong to a consumer, such as the extension or the
  browser app, are tagged by the box they sit in, not by an issue here.
- When the work behind a picture ships, delete its changes here in the same
  pull request that updates the checked diagram. This directory should shrink to empty, not
  grow into a second architecture.
- Names are provisional. A planned type name is the one in the issue on the
  date the diagrams were drawn. If they disagree, the issue wins, so update
  this directory, not the issue.

| File | Scope | Compare with |
| --- | --- | --- |
| [`01-crates.md`](01-crates.md) | The workspace after the closed milestones 7, 11, 12 and 13, described as layers | [`../01-crates.md`](../01-crates.md) |
| [`02-trait-seams.md`](02-trait-seams.md) | New and widened dispatch points | [`../02-trait-seams.md`](../02-trait-seams.md) |
| [`03-composition.md`](03-composition.md) | New message parts, and the host boundary after #464 | [`../03-composition.md`](../03-composition.md) |
| [`04-hosts.md`](04-hosts.md) | The two hosts, and how a browser gets a field from a bucket | (a new level) |
