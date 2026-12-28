//! A store names the arrays a read cannot decode in this build, from their
//! metadata, with the read's refusal and a code (#1136).
//!
//! `v2_problems`' `bz` is stored through numcodecs' `bz2`, which this crate
//! does not decode, so with the `codecs` feature it alone is named, as
//! `unsupported_codec` naming `bz2`. Without the feature no chunk is decoded,
//! so every array the store lists is named, and a build without it still
//! lists the same arrays. Runs both ways:
//! `cargo test -p fieldglass-zarr --test undecodable` and the same with
//! `--no-default-features`.

use fieldglass_core::array::{ArraySource, LeftOutCause};
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;
use std::path::Path;

/// Every object under `dir`, keyed by its path from there, as a host's map
/// of fetched objects would hold them. Relative, so the suite also runs
/// under `wasmtime --dir=.`.
fn load(dir: &str) -> MemoryObjects {
    fn walk(root: &Path, at: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(at).expect("a fixture directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((key, std::fs::read(&path).expect("readable")));
            }
        }
    }
    let mut out = Vec::new();
    walk(Path::new(dir), Path::new(dir), &mut out);
    MemoryObjects::from_iter(out)
}

#[test]
fn the_arrays_a_read_cannot_decode_are_named_with_its_refusal() {
    let store = ZarrStore::open(load("tests/fixtures/stores/v2_problems")).expect("opens");
    let listed: Vec<String> = store
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    // The same arrays either way: `names` is left out, not listed, and
    // `x2`, which gives `x` a second length, is listed (#2459).
    assert_eq!(listed, ["bz", "ok", "x1", "x2"]);

    let named = store.undecodable();
    for entry in &named {
        let whole: Vec<_> = store
            .array(&entry.name)
            .expect("in the group")
            .dimensions
            .iter()
            .map(|d| {
                let length = store
                    .group()
                    .dimensions_qualified()
                    .into_iter()
                    .find(|(n, _)| n == d)
                    .map_or(1, |(_, dim)| dim.length);
                0..length
            })
            .collect();
        let read = store
            .read_region(&entry.name, &whole)
            .expect_err("a read refuses it");
        assert_eq!(entry.reason, read.to_string(), "{}", entry.name);
        assert!(
            !store.left_out().iter().any(|l| l.name == entry.name),
            "{} is listed, not left out",
            entry.name
        );
    }

    let codes: Vec<(&str, &LeftOutCause)> =
        named.iter().map(|l| (l.name.as_str(), &l.cause)).collect();
    if cfg!(feature = "codecs") {
        assert_eq!(codes, [("bz", &LeftOutCause::unsupported_codec("bz2"))]);
    } else {
        assert_eq!(
            codes,
            [
                ("bz", &LeftOutCause::Unsupported),
                ("ok", &LeftOutCause::Unsupported),
                ("x1", &LeftOutCause::Unsupported),
                ("x2", &LeftOutCause::Unsupported),
            ]
        );
        assert!(
            named[0].reason.contains("`codecs` feature"),
            "{}",
            named[0].reason
        );
    }
}
