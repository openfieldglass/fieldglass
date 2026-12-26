//! `below_leaves` finds, for each directory, the shallowest leaf its
//! renamed name is below, with one lookup per directory (#2517).
//!
//! It used to look up every proper ancestor of each name in turn, which
//! costs the square of a deep name's length. That search is kept here as
//! the reference, and the two are compared on generated directories: deep
//! and shallow, with leading, doubled and trailing slashes, leaves below
//! leaves, the same node under several prefixes with leaves that disagree,
//! and names that continue another with a byte below `/`, such as `t-x`
//! beside `t`. A fixed seed makes each run the same.
//!
//! The cost is checked as a ratio, the fastest of five runs at each depth,
//! and reads no clock against a fixed budget. The lookups allocate nothing,
//! so only the time sees them. `KerchunkRefs::findings` calls this on a
//! reference set, which has no bound on how many directories it holds, so
//! a document of a megabyte took over a second there.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use fieldglass_zarr::below_leaves;

/// What [`below_leaves`] did before #2517, the ancestor of each name looked
/// up one at a time, shallowest first.
fn reference(dirs: &[(String, Option<bool>)]) -> BTreeMap<String, (String, bool)> {
    let name = |prefix: &str| -> String {
        prefix
            .split('/')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/")
    };
    let plain = |prefix: &str| {
        prefix.is_empty()
            || prefix
                .strip_suffix('/')
                .is_some_and(|dir| dir.split('/').all(|s| !s.is_empty()))
    };
    if dirs.iter().all(|(prefix, _)| plain(prefix)) {
        return BTreeMap::new();
    }
    let leaves: BTreeMap<String, bool> = dirs
        .iter()
        .filter_map(|(prefix, leaf)| Some((name(prefix), (*leaf)?)))
        .collect();
    let mut below = BTreeMap::new();
    for (prefix, _) in dirs {
        let name = name(prefix);
        for (at, _) in name.match_indices('/') {
            if let Some(unread) = leaves.get(&name[..at]) {
                below.insert(prefix.clone(), (name[..at].to_string(), *unread));
                break;
            }
        }
    }
    below
}

/// xorshift64: enough to vary the cases, and the same on every platform.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// A directory prefix up to `deepest` segments deep, with stray slashes.
fn directory(rng: &mut Rng, deepest: u64) -> String {
    let mut out = String::new();
    if rng.one_in(3) {
        out.push('/');
    }
    for _ in 0..rng.below(deepest + 1) {
        // Mostly `t`, so deep names share their ancestors.
        let segments = ["t", "u", "t-x", "t.u", "a"];
        let segment = if rng.one_in(3) {
            segments[usize::try_from(rng.below(5)).expect("small")]
        } else {
            "t"
        };
        out.push_str(segment);
        out.push('/');
        if rng.one_in(6) {
            out.push('/');
        }
    }
    out
}

fn compare(seed: u64, cases: u64, deepest: u64) {
    let mut rng = Rng(seed);
    let mut found = 0;
    for case in 0..cases {
        let dirs: Vec<(String, Option<bool>)> = (0..=rng.below(12))
            .map(|_| {
                let leaf = match rng.below(4) {
                    0 => Some(false),
                    1 => Some(true),
                    _ => None,
                };
                (directory(&mut rng, deepest), leaf)
            })
            .collect();
        let got = below_leaves(dirs.iter().map(|(prefix, leaf)| (prefix.as_str(), *leaf)));
        let want = reference(&dirs);
        found += want.len();
        assert_eq!(got, want, "case {case}: {dirs:?}");
    }
    // The cases reach the lookup, and many find a leaf.
    assert!(found as u64 > cases / 2, "{found} directories below a leaf");
}

#[test]
fn agrees_with_an_ancestor_search_on_shallow_directories() {
    compare(0x9e37_79b9_7f4a_7c15, 20_000, 4);
}

#[test]
fn agrees_with_an_ancestor_search_on_deep_directories() {
    compare(0x2545_f491_4f6c_dd1d, 5_000, 40);
}

/// A chain thousands of segments deep, each level an array stored under a
/// leading `/`, so every name is below every leaf above it: the leaf named
/// is the shallowest, `g`.
#[test]
fn a_chain_of_leaves_names_the_shallowest() {
    let prefixes: Vec<String> = (1..=3000)
        .map(|depth| format!("/{}/", vec!["g"; depth].join("/")))
        .collect();
    let below = below_leaves(prefixes.iter().map(|prefix| (prefix.as_str(), Some(false))));
    assert_eq!(below.len(), 2999);
    assert!(below.values().all(|(name, unread)| name == "g" && !unread));
    assert!(!below.contains_key("/g/"));
}

/// The fastest of five calls on what a walk of a reference set reads: 20
/// arrays below a chain of `depth` directories that hold no document, and
/// a group `/x/` whose prefix is not plain, so the lookup runs.
fn fastest(depth: usize) -> Duration {
    let chain = vec!["g"; depth].join("/");
    let mut dirs: Vec<(String, Option<bool>)> = vec![(String::new(), None), ("/x/".into(), None)];
    dirs.extend((0..20).map(|i| (format!("{chain}/a{i}/"), Some(false))));
    (0..5)
        .map(|_| {
            let start = Instant::now();
            let below = below_leaves(dirs.iter().map(|(prefix, leaf)| (prefix.as_str(), *leaf)));
            let took = start.elapsed();
            assert!(below.is_empty(), "{below:?}");
            took
        })
        .min()
        .expect("five runs")
}

/// A name `d` segments deep has `d` ancestors of up to `d` bytes each, so
/// a lookup of each made twice the depth four times as long.
#[test]
fn twice_the_depth_takes_about_twice_as_long() {
    let depth = 20_000;
    let (small, big) = (fastest(depth), fastest(2 * depth));
    // Linear is about 2; a lookup per ancestor is about 4.
    let ratio = big.as_secs_f64() / small.as_secs_f64().max(1e-9);
    println!("{small:?} at {depth} deep, {big:?} at twice that (x{ratio:.2})");
    assert!(
        ratio < 2.5,
        "{small:?} at {depth} deep and {big:?} at twice that (x{ratio:.2}), more than 2.5 times"
    );
}
