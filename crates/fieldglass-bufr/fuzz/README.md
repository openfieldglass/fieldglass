# fieldglass-bufr fuzzing

[`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz) targets for the BUFR
reader.

`scan` covers the message scan, sections 0 to 3 and the descriptor
expansion. The scan follows lengths the file states: each message's total
length and each section's length, and a descriptor list that Table D
sequences and replications expand. The target opens arbitrary bytes, walks
everything the result exposes and expands every message, and asserts nothing
panics, the messages lie inside the source in file order, and every section
a message reports lies inside it (#1994).

`decode` reads every subset of every message it lists, the last first so
the subset starts the reader records are used, and asserts nothing panics, a
message refused in the listing never decodes, and no subset holds more
entries than `MAX_SUBSET_DESCRIPTORS` allows (#1995). Section 4 is read at
widths the descriptors, the operators and the data choose, so replication
counts, 2 01, 2 03, 2 06 and 2 07 all reach it.

This crate is intentionally **not** a member of the workspace, so the standard
stable-toolchain gates (`cargo fmt/clippy/test --workspace`) never try to build
the nightly-only libFuzzer target.

## Run

```sh
# from crates/fieldglass-bufr/fuzz
cargo +nightly fuzz run scan --target x86_64-unknown-linux-gnu
cargo +nightly fuzz run decode corpus/decode --target x86_64-unknown-linux-gnu
```

The seed corpus under `corpus/scan/` is the crate's five reader fixtures (see
`../tests/fixtures/NOTICE.md`): DWD SYNOP and TEMP messages, ECMWF cyclone
tracks, a compressed ensemble message and a hand-built edition 3 message,
and two of the local-table fixtures (#2054): ECMWF messages under its local
tables, and NCEP's DX tables messages, which the scan decodes, with the
data messages that read with them.
The seeds under `corpus/decode/` are the decoder's fixtures: the TEMP
message, the hand-built operator, replication and divergence messages, and
the compressed ones: the ensemble track, the SYNOP of 13 stations and the
compressed cases; and the local-table ones: the DWD SYNOP, the ECMWF local
messages and the NCEP DX file.

`corpus/scan/` also holds `dx_no_subsets.bufr` (#2430), which `scan` found:
a DX tables message of no subsets whose descriptor list doesn't expand.

Both corpora also hold `empty_sequence.bufr` (#2243), built by
`empty_sequence_seed` in `../tests/local.rs`: a DX tables message defining a
Table D sequence with no members, then messages that replicate it, one
compressed with a count of 2^63, one with nested delayed repetitions, and a
fixed replication that reads.

Both corpora also hold `wide_element.bufr` (#2246), built by
`wide_element_seed` in `../tests/local.rs`: a DX tables message defining a
code table element, 0 31 001 and 0 31 031, each 100 bits wide, then messages
that read each.
