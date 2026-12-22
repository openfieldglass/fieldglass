# fieldglass-bufr

The WMO BUFR tables in pure Rust. It is part of
[Fieldglass](https://github.com/openfieldglass/fieldglass).

It holds Tables B, C and D and the code and flag tables, generated from the
WMO's machine-readable release, with lookups that take the master table
version a message names. It does not read BUFR messages yet.
