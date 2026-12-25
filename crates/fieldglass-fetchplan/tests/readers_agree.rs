//! `KerchunkRefs` and a `ZarrStore` over the same reference document agree on
//! generated stores (#2415): which arrays there are, every finding in order,
//! and which nodes are left out because a document is not JSON.
//!
//! The stores are small and hostile: either edition, leading, doubled and
//! trailing slashes, documents that state no version, that are not JSON, or
//! that name the wrong kind of node. A fixed seed makes each run the same
//! stores, so a failure names a store that fails again.

// Thousands of stores take seconds under wasmtime for no more coverage.
#![cfg(not(target_arch = "wasm32"))]

use fieldglass_fetchplan::{FetchPlanError, Finding, KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::{ArraySource, ZarrStore};

const V2_ARRAY: &str = r#"{"zarr_format":2,"shape":[4],"chunks":[2],"dtype":"<f4","compressor":null,"fill_value":null,"filters":null,"order":"C"}"#;
const V2_UNSTATED: &str = r#"{"shape":[4],"chunks":[2],"dtype":"<f4","compressor":null,"fill_value":null,"filters":null,"order":"C"}"#;
const V3_ARRAY: &str = r#"{"zarr_format":3,"node_type":"array","shape":[4],"data_type":"float32","chunk_grid":{"name":"regular","configuration":{"chunk_shape":[2]}},"chunk_key_encoding":{"name":"default"},"fill_value":0,"codecs":[{"name":"bytes","configuration":{"endian":"little"}}]}"#;
const V3_GROUP: &str = r#"{"zarr_format":3,"node_type":"group"}"#;
const V2_GROUP: &str = r#"{"zarr_format":2}"#;

/// How many stores a run reads. `READERS_AGREE_STORES` sets more.
const STORES: u64 = 3000;

/// xorshift64: enough to vary stores, and the same on every platform.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[usize::try_from(self.below(of.len() as u64)).expect("small")]
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// A directory prefix up to two segments deep, with stray slashes.
fn directory(rng: &mut Rng) -> String {
    let depth = rng.below(3);
    let mut out = String::new();
    if rng.one_in(3) {
        out.push('/');
    }
    if rng.one_in(6) {
        out.push('/');
    }
    for i in 0..depth {
        out.push_str(rng.pick(&["a", "b", "t", "u"]));
        out.push('/');
        if i + 1 < depth && rng.one_in(5) || i + 1 == depth && rng.one_in(6) {
            out.push('/');
        }
    }
    out
}

/// One store's documents, by key.
fn store(rng: &mut Rng) -> Vec<(String, String)> {
    let v3 = rng.one_in(2);
    let mut documents: Vec<(String, String)> = Vec::new();
    if v3 {
        let root = if rng.one_in(5) { V3_ARRAY } else { V3_GROUP };
        documents.push(("zarr.json".into(), root.into()));
    } else {
        match rng.below(5) {
            0 => documents.push((".zarray".into(), V2_ARRAY.into())),
            1 => {
                documents.push((".zgroup".into(), V2_GROUP.into()));
                documents.push((".zattrs".into(), r#"{"x":1}"#.into()));
            }
            _ => documents.push((".zgroup".into(), V2_GROUP.into())),
        }
    }
    for _ in 0..=rng.below(7) {
        let dir = directory(rng);
        if dir.is_empty() {
            continue;
        }
        let (file, body) = if v3 && !rng.one_in(6) {
            let body = rng.pick(&[V3_ARRAY, V3_GROUP, "not json", "[1]", "{}"]);
            ("zarr.json", body)
        } else {
            let file = rng.pick(&[".zarray", ".zgroup", ".zattrs", "zarr.json"]);
            let body = match file {
                ".zarray" => rng.pick(&[V2_ARRAY, V2_UNSTATED, "not json", "{}"]),
                ".zgroup" => rng.pick(&[V2_GROUP, "{}", "not json", "[1]"]),
                ".zattrs" => rng.pick(&[r#"{"k":2}"#, "[]", "not json"]),
                _ => rng.pick(&[V3_ARRAY, V3_GROUP, "not json"]),
            };
            (file, body)
        };
        let key = format!("{dir}{file}");
        if !documents.iter().any(|(k, _)| *k == key) {
            documents.push((key, body.into()));
        }
    }
    // Now and then a key that is only slashes, which names a directory.
    if rng.one_in(10) {
        documents.push((rng.pick(&["/", "//"]).into(), "x".into()));
    }
    documents
}

fn refs_of(documents: &[(String, String)]) -> KerchunkRefs {
    let refs: serde_json::Map<String, serde_json::Value> = documents
        .iter()
        .map(|(key, body)| (key.clone(), body.as_str().into()))
        .collect();
    KerchunkRefs::parse(&serde_json::json!({ "version": 1, "refs": refs }).to_string())
        .expect("the document parses")
}

/// A name with its empty segments dropped, as a walk names a node.
fn plain(name: &str) -> String {
    name.split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// What one reader made of a store, in terms both can be held to.
#[derive(Debug, PartialEq)]
struct Read {
    arrays: Vec<String>,
    findings: Vec<Finding>,
    not_json: Vec<String>,
}

fn by_refs(documents: &[(String, String)]) -> Read {
    let refs = refs_of(documents);
    let mut arrays: Vec<String> = refs.arrays().iter().map(|n| plain(n)).collect();
    arrays.sort();
    let mut not_json: Vec<String> = documents
        .iter()
        .filter_map(|(key, _)| {
            let dir = key
                .strip_suffix(".zarray")
                .or_else(|| key.strip_suffix("zarr.json"))?;
            Some(dir.strip_suffix('/').unwrap_or(dir))
        })
        .filter(|name| {
            !name.is_empty()
                && match refs.array(name) {
                    Ok(_) | Err(FetchPlanError::NoSuchArray { .. }) => false,
                    Err(e) => e.to_string().contains("is not JSON"),
                }
        })
        .map(plain)
        .collect();
    not_json.sort();
    not_json.dedup();
    Read {
        arrays,
        findings: refs.findings(),
        not_json,
    }
}

fn by_store(store: &ZarrStore<KerchunkObjects<Vec<u8>>>) -> Read {
    let mut arrays: Vec<String> = store
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    arrays.sort();
    let mut not_json: Vec<String> = store
        .left_out()
        .into_iter()
        .filter(|left| left.reason.contains("is not JSON"))
        .map(|left| left.name)
        .collect();
    not_json.sort();
    Read {
        arrays,
        findings: store.findings(),
        not_json,
    }
}

#[test]
fn both_readers_agree_on_generated_stores() {
    let stores = std::env::var("READERS_AGREE_STORES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(STORES);
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut opened = 0;
    for i in 0..stores {
        let documents = store(&mut rng);
        // A store the walk refuses has nothing to compare: its root
        // document is not JSON, or its root is an array of the wrong kind.
        let Ok(store) = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs_of(&documents)))
        else {
            continue;
        };
        opened += 1;
        assert_eq!(
            by_refs(&documents),
            by_store(&store),
            "store {i}: {documents:?}"
        );
    }
    // Most stores open, so most are compared.
    assert!(opened * 10 > stores * 8, "opened {opened} of {stores}");
}

/// Past the cap, a rule's findings are counted and not built (#2419), and
/// both readers still count every one: a store whose every array has a
/// leading `/`, written inline, consolidated, or both with some taken by a
/// plain key beside them.
#[test]
fn both_readers_count_a_rule_past_the_cap() {
    const ARRAYS: usize = 250;
    let mut inline = vec![(".zgroup".to_string(), V2_GROUP.to_string())];
    let mut taken = inline.clone();
    let mut metadata = serde_json::Map::new();
    for i in 0..ARRAYS {
        inline.push((format!("/v{i}/.zarray"), V2_ARRAY.to_string()));
        // Every other one beside a plain key that takes it, and with a
        // document below it, which no walk reaches.
        taken.push((format!("/v{i}/.zarray"), V2_UNSTATED.to_string()));
        if i % 2 == 0 {
            taken.push((format!("v{i}/.zarray"), V2_ARRAY.to_string()));
            taken.push((format!("/v{i}/u/.zarray"), V2_ARRAY.to_string()));
        }
        metadata.insert(
            format!("/v{i}/.zarray"),
            serde_json::from_str(V2_ARRAY).expect("JSON"),
        );
    }
    let zmetadata = serde_json::json!({"zarr_consolidated_format": 1, "metadata": metadata});
    let mut consolidated = inline.clone();
    consolidated.push((".zmetadata".to_string(), zmetadata.to_string()));
    // One finding per `/v{i}/.zarray`, read, renamed or taken. A
    // `/v{i}/u/.zarray` is below the stored array `/v{i}`, which no walk
    // descends into, so it is not met.
    for documents in [inline, taken, consolidated] {
        let store = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs_of(&documents)))
            .expect("the store opens");
        let read = by_refs(&documents);
        assert_eq!(read, by_store(&store));
        let renamed: Vec<&Finding> = read
            .findings
            .iter()
            .filter(|f| f.rule().id() == "zarr.key.path")
            .collect();
        let met: u64 = renamed.iter().map(|f| 1 + f.unlisted()).sum();
        assert_eq!(renamed.len(), fieldglass_core::FINDINGS_PER_RULE);
        assert_eq!(met, ARRAYS as u64);
    }
}

/// `documents` with consolidated metadata written inline beside them: a v2
/// `.zmetadata`, or a v3 root group's `consolidated_metadata`, holding every
/// document there is, as JSON, or a string when it is not JSON.
fn consolidated(documents: &[(String, String)]) -> Vec<(String, String)> {
    let as_json = |body: &str| {
        serde_json::from_str(body).unwrap_or_else(|_| serde_json::Value::String(body.into()))
    };
    let mut out = documents.to_vec();
    let v3 = documents.iter().any(|(key, _)| key == "zarr.json");
    if v3 {
        let (_, root) = out
            .iter_mut()
            .find(|(key, _)| key == "zarr.json")
            .expect("root");
        let mut root_doc = as_json(root);
        let Some(object) = root_doc.as_object_mut() else {
            return out;
        };
        let metadata: serde_json::Map<String, serde_json::Value> = documents
            .iter()
            .filter_map(|(key, body)| {
                let path = key.strip_suffix("zarr.json")?;
                let path = path.strip_suffix('/').filter(|p| !p.is_empty())?;
                Some((path.to_string(), as_json(body)))
            })
            .collect();
        object.insert(
            "consolidated_metadata".into(),
            serde_json::json!({"kind": "inline", "must_understand": false, "metadata": metadata}),
        );
        *root = root_doc.to_string();
    } else {
        let metadata: serde_json::Map<String, serde_json::Value> = documents
            .iter()
            .map(|(key, body)| (key.clone(), as_json(body)))
            .collect();
        let zmetadata = serde_json::json!({"zarr_consolidated_format": 1, "metadata": metadata});
        out.push((".zmetadata".into(), zmetadata.to_string()));
    }
    out
}

#[test]
fn both_readers_agree_on_generated_consolidated_stores() {
    let stores = std::env::var("READERS_AGREE_STORES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(STORES);
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut opened = 0;
    for i in 0..stores {
        let documents = consolidated(&store(&mut rng));
        let Ok(store) = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs_of(&documents)))
        else {
            continue;
        };
        opened += 1;
        assert_eq!(
            by_refs(&documents),
            by_store(&store),
            "store {i}: {documents:?}"
        );
    }
    assert!(opened * 10 > stores * 8, "opened {opened} of {stores}");
}
