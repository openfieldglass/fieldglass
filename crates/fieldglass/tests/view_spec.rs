//! A view as a document (#1528, ADR-0023): read, written, checked, and carried
//! inside a PNG.
//!
//! The documents and PNGs are `tests/fixtures/views/`, built by
//! `tools/build_view_fixtures.py`. The PNG with a view in it was written there
//! by Python and checked with Pillow, so `png_with_view` is compared with a
//! second writer, not with itself.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(
    not(all(feature = "grib1", feature = "grib2")),
    allow(dead_code, unused_imports)
)]

use std::collections::BTreeSet;

use fieldglass::{
    Error, IDENTITY_KEYS, MessageIdentity, Session, VIEW_PNG_KEYWORD, VIEW_VERSION, ViewSelection,
    ViewSource, ViewSpec, png_with_view, read_view, view_in_png, write_view,
};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("tests/fixtures/views/{name}");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn text(name: &str) -> String {
    String::from_utf8(fixture(name)).expect("a view document is UTF-8")
}

/// The refusal `read_view` gives `doc`, as its code and its text.
fn refusal(doc: &str) -> (String, String) {
    let e = read_view(doc).expect_err("the view is refused");
    (e.code().to_string(), e.message())
}

fn refused_with(doc: &str, says: &str) {
    let (code, message) = refusal(doc);
    assert_eq!(code, "invalid_view", "{doc}: {message}");
    assert!(
        message.contains(says),
        "{doc}: `{message}` does not say `{says}`"
    );
}

/// A whole view, with every group set: a document of every key.
fn whole() -> ViewSpec {
    read_view(&text("message.fgview.json")).expect("the fixture reads")
}

#[test]
fn a_view_reads_and_writes_back_to_the_same_document() {
    for name in ["message.fgview.json", "variable.fgview.json"] {
        let doc = text(name);
        let view = read_view(&doc).unwrap_or_else(|e| panic!("{name}: {}", e.message()));
        assert_eq!(write_view(&view).expect("it writes"), doc, "{name}");
        assert_eq!(
            read_view(&write_view(&view).unwrap()).unwrap(),
            view,
            "{name}"
        );
    }
}

#[test]
fn every_group_is_read_into_its_type() {
    let view = whole();
    assert_eq!(view.version, VIEW_VERSION);
    assert_eq!(view.fieldglass.as_deref(), Some("0.7.0"));
    let ViewSelection::Message {
        index, identity, ..
    } = view.selection.clone().unwrap()
    else {
        panic!("a message selection");
    };
    assert_eq!(index, 0);
    assert_eq!(
        serde_json::to_value(&identity).unwrap()["parameterNumber"],
        1
    );
    let value = serde_json::to_value(&view).unwrap();
    assert_eq!(value["scaleMode"], "log10");
    assert_eq!(value["projection"]["target"], "polar_stereographic");
    assert_eq!(value["projection"]["preset"], "south");
    assert_eq!(value["projection"]["orientation"], "flipped");
    assert_eq!(value["projection"]["resampling"], "bilinear");
    assert_eq!(value["range"]["mode"], "manual");
    assert_eq!(value["range"]["max"], 100.0);
    assert_eq!(
        value["overlays"]["layers"]["coastlines"]["color"],
        "#ff8800"
    );
    assert_eq!(value["compare"]["fieldB"]["identity"]["edition"], "grib1");

    let variable = read_view(&text("variable.fgview.json")).unwrap();
    let value = serde_json::to_value(&variable).unwrap();
    assert_eq!(value["selection"]["indices"]["time"], 3);
    assert_eq!(value["camera"]["lonMax"], 250.0);
    assert_eq!(value["animation"]["loop"], true);
}

/// Arrows name their u and v as the field drawn is named, and whether the
/// user picked them (#1048): messages by index and identity, variables held
/// at the map's slice by dimension name.
#[test]
fn arrows_name_their_u_and_v_and_whether_they_were_picked() {
    let view = read_view(&text("arrows.fgview.json")).expect("the arrows view reads");
    let arrows = serde_json::to_value(&view).unwrap()["overlays"]["arrows"].clone();
    assert_eq!(arrows["on"], true);
    assert_eq!(arrows["u"]["index"], 1);
    assert_eq!(arrows["u"]["identity"]["parameterNumber"], 2);
    assert_eq!(arrows["v"]["index"], 2);
    assert_eq!(arrows["v"]["identity"]["parameterNumber"], 3);
    assert_eq!(arrows["picked"], true);

    let slice = read_view(&text("slice_arrows.fgview.json")).expect("the slice arrows view reads");
    let value = serde_json::to_value(&slice).unwrap();
    let arrows = &value["overlays"]["arrows"];
    assert_eq!(arrows["u"]["kind"], "variable");
    assert_eq!(arrows["u"]["variable"], "u10");
    assert_eq!(arrows["v"]["variable"], "v10");
    assert_eq!(arrows["u"]["indices"], value["selection"]["indices"]);
    assert_eq!(arrows["picked"], false);

    // Written again, the arrows say the same, key for key.
    for (name, view) in [("arrows", &view), ("slice_arrows", &slice)] {
        let doc: serde_json::Value =
            serde_json::from_str(&text(&format!("{name}.fgview.json"))).unwrap();
        let written: serde_json::Value = serde_json::from_str(&write_view(view).unwrap()).unwrap();
        assert_eq!(written["overlays"], doc["overlays"], "{name}");
        assert_eq!(
            read_view(&write_view(view).unwrap()).unwrap(),
            *view,
            "{name}"
        );
    }

    // A view from before u could be picked names only v, and its u is the
    // field drawn: `null`, and not picked.
    let older = read_view(
        r#"{"version":2,"overlays":{"arrows":{"on":true,"v":null,"spacing":null,"color":null,"width":null}}}"#,
    )
    .expect("a view without u reads");
    let arrows = serde_json::to_value(&older).unwrap()["overlays"]["arrows"].clone();
    assert_eq!(arrows["u"], serde_json::Value::Null);
    assert_eq!(arrows["picked"], false);

    // A variable u or v is held where the map is, or the view is refused,
    // naming the key that differs (#1048).
    refused_with(
        &text("arrows_elsewhere.fgview.json"),
        "overlays.arrows.u.indices",
    );
    let held = |key: &str, edit: &dyn Fn(&mut serde_json::Value)| {
        let mut doc: serde_json::Value =
            serde_json::from_str(&text("slice_arrows.fgview.json")).unwrap();
        edit(&mut doc);
        refused_with(&doc.to_string(), key);
    };
    held("overlays.arrows.v.indices", &|d| {
        d["overlays"]["arrows"]["v"]["indices"]["lat"] = 1.into();
    });
    held("overlays.arrows.v.indices", &|d| {
        d["overlays"]["arrows"]["v"]["indices"]
            .as_object_mut()
            .unwrap()
            .remove("time");
    });
    held("overlays.arrows.u.y", &|d| {
        d["overlays"]["arrows"]["u"]["y"] = "time".into();
    });
    held("overlays.arrows.v.x", &|d| {
        d["overlays"]["arrows"]["v"]["x"] = "time".into();
    });
    held("overlays.arrows.u is a variable", &|d| {
        d["selection"] = serde_json::from_str(&text("arrows.fgview.json"))
            .map(|a: serde_json::Value| a["selection"].clone())
            .unwrap();
    });
    held("overlays.arrows.u is a variable", &|d| {
        d.as_object_mut().unwrap().remove("selection");
    });

    // A u is checked as v is: an identity that does not say which message is
    // refused, named by its key.
    refused_with(
        r#"{"version":2,"overlays":{"arrows":{"on":true,"u":{"kind":"message","index":0,"identity":{"edition":"grib2"}}}}}"#,
        "overlays.arrows.u",
    );
}

#[test]
fn a_view_names_only_what_it_sets() {
    let view = read_view(&text("minimal.fgview.json")).expect("a minimal view reads");
    assert!(view.colormap.is_none() && view.range.is_none() && view.projection.is_none());
    // Written whole: a group left out is written as null.
    let written: serde_json::Value = serde_json::from_str(&write_view(&view).unwrap()).unwrap();
    assert_eq!(written["camera"], serde_json::Value::Null);
}

#[test]
fn a_key_no_reader_knows_is_ignored() {
    let view = read_view(&text("extra_keys.fgview.json")).expect("unknown keys are ignored");
    assert_eq!(view, whole());
}

#[test]
fn a_newer_view_is_refused_with_its_version() {
    let e = read_view(&text("newer.fgview.json")).unwrap_err();
    assert_eq!(e.code(), "invalid_view");
    match &e {
        Error::InvalidView { newer_version, .. } => assert_eq!(*newer_version, Some(3)),
        other => panic!("{other:?}"),
    }
    assert!(e.help().is_some_and(|h| h.contains("update")));
    // Refused as newer before any key is read: version 3 names a selection
    // of a kind this build does not know.
    let wire = serde_json::to_value(&e).unwrap();
    assert_eq!(wire["newerVersion"], 3);
}

#[test]
fn a_version_one_record_is_left_to_the_extension() {
    refused_with(
        &text("record_v1.fgview.json"),
        "VS Code extension's own record",
    );
    // Version 2 is the one this build reads, and nothing newer is "older".
    assert_eq!(VIEW_VERSION, 2);
}

#[test]
fn what_is_not_a_view_is_refused() {
    refused_with("", "not JSON");
    refused_with("{\"version\": 2", "not JSON");
    refused_with("[2]", "not a JSON object");
    refused_with("{}", "states no version");
    refused_with("{\"version\": \"2\"}", "is not a version");
    refused_with("{\"version\": 2.5}", "is not a version");
    refused_with("{\"version\": 0}", "is not a version");
    refused_with("{\"version\": -1}", "is not a version");
    refused_with("{\"version\": 4294967296}", "is not a version");
    // A newer version is told apart from one that is not a version.
    let e = read_view("{\"version\": 4294967295}").unwrap_err();
    assert!(matches!(
        e,
        Error::InvalidView {
            newer_version: Some(4_294_967_295),
            ..
        }
    ));
    let e = read_view("{\"version\": 3}").unwrap_err();
    assert!(matches!(
        e,
        Error::InvalidView {
            newer_version: Some(3),
            ..
        }
    ));
    let e = read_view("{\"version\": 2, \"colormap\": 7}").unwrap_err();
    assert!(matches!(
        e,
        Error::InvalidView {
            newer_version: None,
            ..
        }
    ));
}

#[test]
fn a_name_no_list_holds_is_refused_with_the_nearest() {
    refused_with(&text("unknown_target.fgview.json"), "lambert_conformal");
    let doc = |scale: &str| format!("{{\"version\": 2, \"scaleMode\": \"{scale}\"}}");
    refused_with(&doc("log"), "log10");
    let doc = |source: &str| format!("{{\"version\": 2, \"source\": {source}}}");
    refused_with(&doc("{\"kind\": \"url\", \"uri\": \"https://x\"}"), "url");
    refused_with(
        &doc("{\"kind\": \"file\", \"uri\": \"\"}"),
        "source.uri is empty",
    );
    let doc = |orientation: &str| {
        format!("{{\"version\": 2, \"projection\": {{\"orientation\": \"{orientation}\"}}}}")
    };
    refused_with(&doc("upside_down"), "upside_down");
    refused_with(
        "{\"version\": 2, \"compare\": {\"op\": \"a_times_b\"}}",
        "compare.op",
    );
}

/// A view of this version that a newer Fieldglass wrote, refused for a name,
/// a kind or a variant this build does not know, says so, so a host can say
/// to update (#1528). The code stays `invalid_view`.
#[test]
fn a_refusal_names_a_newer_writer() {
    let ours = env!("CARGO_PKG_VERSION");
    let refused = |writer: &str, rest: &str| {
        read_view(&format!(
            "{{\"version\": 2, \"fieldglass\": \"{writer}\", {rest}}}"
        ))
        .expect_err("the view is refused")
    };
    let newer = |e: &Error| match e {
        Error::InvalidView { newer_writer, .. } => newer_writer.clone(),
        other => panic!("{other:?}"),
    };
    for rest in [
        "\"scaleMode\": \"cube_root\"",
        "\"source\": {\"kind\": \"kernel\", \"uri\": \"x\"}",
        "\"projection\": {\"preset\": \"dymaxion\"}",
        "\"selection\": {\"kind\": \"station\", \"id\": \"x\"}",
        "\"compare\": {\"op\": \"a_times_b\"}",
        "\"selection\": {\"kind\": \"message\", \"index\": 0, \"identity\": {\"edition\": \"grib3\"}}",
        "\"compare\": {\"fieldB\": {\"kind\": \"message\", \"index\": 0, \"identity\": {\"edition\": \"bufr\"}}}",
    ] {
        for writer in ["999.0.0", "999.0.0-beta.1", "0.999.0"] {
            let e = refused(writer, rest);
            assert_eq!(e.code(), "invalid_view");
            assert_eq!(newer(&e).as_deref(), Some(writer), "{rest}");
            assert!(
                e.message()
                    .contains(&format!("written by Fieldglass {writer}, newer than")),
                "{}",
                e.message()
            );
            assert_eq!(e.help().as_deref(), Some("update Fieldglass to read it"));
            let wire = serde_json::to_value(&e).unwrap();
            assert_eq!(wire["newerWriter"], writer);
            assert_eq!(wire["newerVersion"], serde_json::Value::Null);
        }
        // Not newer, or not a version: the refusal is the plain one.
        for writer in [ours, "0.0.1", "next", "1.2", "1.2.3.4", "1.x.0", "+1.0.0"] {
            let e = refused(writer, rest);
            assert_eq!(newer(&e), None, "{writer}");
            assert_eq!(e.help(), None, "{writer}");
            assert!(!e.message().contains("written by"), "{}", e.message());
        }
    }
    let e = read_view(&text("newer_writer.fgview.json")).unwrap_err();
    assert_eq!(newer(&e).as_deref(), Some("99.0.0"));
    // A value out of range, a wrong type or a short identity is wrong
    // whoever wrote it: no newer writer, no "update".
    for rest in [
        "\"camera\": {\"latMin\": 91.0}",
        "\"range\": {\"min\": \"low\"}",
        "\"range\": {\"min\": \"unknown variant\"}",
        "\"overlays\": {\"graticuleSpacing\": -1.0}",
        "\"selection\": {\"kind\": \"message\", \"index\": 0, \"identity\": {\"edition\": \"grib2\"}}",
        "\"selection\": {\"kind\": \"message\", \"index\": 0, \"identity\": {}}",
        "\"source\": {\"kind\": \"file\", \"uri\": \"\"}",
    ] {
        let e = refused("99.0.0", rest);
        assert_eq!(e.code(), "invalid_view", "{rest}");
        assert_eq!(newer(&e), None, "{rest}: {}", e.message());
        assert_eq!(e.help(), None, "{rest}");
        assert!(!e.message().contains("written by"), "{}", e.message());
    }
    // A view no rule refuses reads whoever wrote it.
    assert!(read_view("{\"version\": 2, \"fieldglass\": \"999.0.0\"}").is_ok());
    // And a newer version is said as one, not as a newer writer.
    let e = read_view("{\"version\": 3, \"fieldglass\": \"999.0.0\"}").unwrap_err();
    assert!(matches!(
        e,
        Error::InvalidView {
            newer_version: Some(3),
            newer_writer: None,
            ..
        }
    ));
}

/// A writer keeps no key this build does not know: a view read and written
/// again holds only its own keys (ADR-0023 decision 2).
#[test]
fn a_key_no_reader_knows_is_not_written_back() {
    let again = write_view(&read_view(&text("extra_keys.fgview.json")).unwrap()).unwrap();
    assert_eq!(again, write_view(&whole()).unwrap());
}

/// The identity of `edition` the fixtures state: the GRIB2 one is
/// `message.fgview.json`'s field, the GRIB1 one its Field B.
fn stated(edition: &str) -> serde_json::Value {
    let doc: serde_json::Value = serde_json::from_str(&text("message.fgview.json")).unwrap();
    let identity = match edition {
        "grib2" => doc["selection"]["identity"].clone(),
        "grib1" => doc["compare"]["fieldB"]["identity"].clone(),
        other => panic!("no fixture states a {other} identity"),
    };
    assert_eq!(identity["edition"], edition);
    identity
}

/// A view whose field is the message of `identity`.
fn naming(identity: &serde_json::Value) -> String {
    serde_json::json!({
        "version": 2,
        "selection": { "kind": "message", "index": 0, "identity": identity }
    })
    .to_string()
}

#[test]
fn an_identity_has_to_say_which_parameter_level_and_time() {
    refused_with(&text("short_identity.fgview.json"), "leaves out discipline");
    let with = |identity: &str| {
        format!(
            "{{\"version\": 2, \"selection\": {{\"kind\": \"message\", \"index\": 0, \"identity\": {identity}}}}}"
        )
    };
    refused_with(&with("{}"), "states no edition");
    refused_with(&with("{\"edition\": \"bufr\"}"), "edition \"bufr\"");
    // Each key, left out alone, is refused by its name.
    for (edition, keys) in IDENTITY_KEYS {
        for left_out in *keys {
            let mut identity = serde_json::Map::new();
            identity.insert("edition".into(), (*edition).into());
            for k in *keys {
                if k != left_out {
                    identity.insert((*k).into(), serde_json::Value::Null);
                }
            }
            refused_with(
                &with(&serde_json::Value::Object(identity).to_string()),
                &format!("leaves out {left_out}"),
            );
        }
    }
    // Each key stated as null, alone or all together, is refused by its name.
    let filled = |edition: &str, keys: &[&str], null: &[&str], extra: &[(&str, &str)]| {
        let mut identity = serde_json::Map::new();
        identity.insert("edition".into(), edition.into());
        for k in keys {
            let v = if null.contains(k) {
                serde_json::Value::Null
            } else {
                stated(edition)[*k].clone()
            };
            identity.insert((*k).into(), v);
        }
        for (k, v) in extra {
            identity.insert((*k).into(), (*v).into());
        }
        with(&serde_json::Value::Object(identity).to_string())
    };
    for (edition, keys) in IDENTITY_KEYS {
        assert!(read_view(&filled(edition, keys, &[], &[])).is_ok());
        for null in *keys {
            refused_with(
                &filled(edition, keys, &[null], &[]),
                &format!("states {null} as null"),
            );
        }
        refused_with(&filled(edition, keys, keys, &[]), "as null");
    }
    // A GRIB2 message of a template the reader does not parse states the
    // six it cannot read as null, together, and its octets say them.
    let (_, grib2) = IDENTITY_KEYS.iter().find(|(e, _)| *e == "grib2").unwrap();
    let unread: Vec<&str> = grib2
        .iter()
        .copied()
        .filter(|k| !matches!(*k, "discipline" | "referenceTime"))
        .collect();
    let octets = [("productOctets", "0a0b0c")];
    assert!(read_view(&filled("grib2", grib2, &unread, &octets)).is_ok());
    refused_with(&filled("grib2", grib2, &unread, &[]), "as null");
    refused_with(
        &filled("grib2", grib2, &unread, &[("productOctets", "")]),
        "as null",
    );
    refused_with(&filled("grib2", grib2, &unread[1..], &octets), "as null");
    let mut and_time = unread.clone();
    and_time.push("referenceTime");
    refused_with(&filled("grib2", grib2, &and_time, &octets), "referenceTime");
    let (_, grib1) = IDENTITY_KEYS.iter().find(|(e, _)| *e == "grib1").unwrap();
    refused_with(
        &filled("grib1", grib1, &["parameter"], &octets),
        "states parameter as null",
    );
    // The same rule holds for Field B and the v component.
    let mut view = whole();
    let field_b = |view: &mut ViewSpec| view.compare.as_mut().unwrap().field_b.clone();
    assert!(field_b(&mut view).is_some());
    let doc = write_view(&view)
        .unwrap()
        .replace("\"tableVersion\": 2,\n", "");
    refused_with(
        &doc,
        "compare.fieldB names a message whose identity leaves out tableVersion",
    );
}

/// Every key `IDENTITY_KEYS` names is a key of a real message's fingerprint, so
/// a rename of one in `MessageFingerprint` fails here rather than refusing
/// every view. The full key list of each edition is pinned as well: a key
/// renamed or removed from the fingerprint is a key of version 2 of the view,
/// and that takes a new view version (ADR-0023).
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn identity_keys_are_fingerprint_keys() {
    let pinned: &[(&str, &str, &[&str])] = &[
        (
            "grib2",
            "tests/fixtures/gfs_0p25_rh_2mb.grib2",
            &[
                "edition",
                "discipline",
                "productTemplate",
                "productOctets",
                "ensembleType",
                "ensembleMember",
                "derivedForecast",
                "localCentre",
                "parameterCategory",
                "parameterNumber",
                "firstSurface",
                "secondSurface",
                "referenceTime",
                "forecastTimeUnit",
                "forecastTime",
                "rangeEnd",
                "statistics",
                "gridTemplate",
                "dimensions",
                "dataPoints",
            ],
        ),
        (
            "grib1",
            "../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib",
            &[
                "edition",
                "tableVersion",
                "parameter",
                "localCentre",
                "levelType",
                "levelOctets",
                "referenceTime",
                "timeUnit",
                "p1",
                "p2",
                "timeRange",
                "extensionOctets",
                "gridType",
                "gridNumber",
                "dimensions",
            ],
        ),
    ];
    for (edition, file, all) in pinned {
        let session = Session::open(std::fs::read(file).unwrap()).unwrap();
        let fingerprint = serde_json::to_value(session.message(0).unwrap().fingerprint).unwrap();
        let keys: BTreeSet<&str> = fingerprint
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(fingerprint["edition"], *edition);
        assert_eq!(
            keys,
            all.iter().copied().collect::<BTreeSet<_>>(),
            "the {edition} fingerprint's keys changed: a view saves them, so a key renamed or \
             removed takes a new view version (ADR-0023); a key added needs only this list"
        );
        let required = IDENTITY_KEYS
            .iter()
            .find(|(e, _)| e == edition)
            .map(|(_, k)| *k)
            .unwrap();
        for k in required {
            assert!(
                keys.contains(k),
                "{edition}: IDENTITY_KEYS names {k}, which the fingerprint lacks"
            );
        }
    }
    assert_eq!(IDENTITY_KEYS.len(), pinned.len(), "every edition is pinned");
}

#[test]
fn values_a_reader_refuses() {
    let set = |path: &str, value: &str| {
        let mut v: serde_json::Value = serde_json::from_str(&text("message.fgview.json")).unwrap();
        let mut at = &mut v;
        let keys: Vec<&str> = path.split('.').collect();
        for k in &keys[..keys.len() - 1] {
            at = &mut at[*k];
        }
        at[keys[keys.len() - 1]] = serde_json::from_str(value).unwrap();
        v.to_string()
    };
    // Each is read when it is in range, so the refusal is the check's.
    assert!(read_view(&set("projection.centerLat", "90.0")).is_ok());
    refused_with(
        &set("projection.centerLat", "90.5"),
        "projection.centerLat is 90.5",
    );
    refused_with(&set("projection.centerLat", "-91"), "past a pole");
    assert!(read_view(&set("camera.latMin", "-90")).is_ok());
    refused_with(&set("camera.latMin", "-90.01"), "camera.latMin");
    refused_with(&set("camera.latMax", "100"), "camera.latMax");
    refused_with(
        &set("overlays.layers.coastlines.color", "\"orange\""),
        "not a color written #rrggbb",
    );
    refused_with(
        &set("overlays.layers.coastlines.color", "\"#ff880\""),
        "#rrggbb",
    );
    refused_with(
        &set("overlays.layers.coastlines.color", "\"#ff880g\""),
        "#rrggbb",
    );
    // One hex digit too many is not a color either.
    refused_with(
        &set("overlays.layers.coastlines.color", "\"#ff88000\""),
        "#rrggbb",
    );
    refused_with(
        &set("overlays.layers.coastlines.color", "\"ff8800f\""),
        "#rrggbb",
    );
    refused_with(
        &set("overlays.layers.coastlines.width", "0"),
        "must be above 0",
    );
    refused_with(
        &set("overlays.graticuleSpacing", "-5"),
        "overlays.graticuleSpacing",
    );
    refused_with(
        &set("overlays.contours.interval", "0"),
        "overlays.contours.interval",
    );
    refused_with(
        &set("overlays.contours.width", "0"),
        "overlays.contours.width",
    );
    refused_with(
        &set("overlays.contours.color", "\"red\""),
        "overlays.contours.color",
    );
    refused_with(
        &set("overlays.arrows", "{\"on\": true, \"spacing\": 0}"),
        "overlays.arrows.spacing",
    );
    refused_with(
        &set("overlays.arrows", "{\"on\": true, \"width\": -1}"),
        "overlays.arrows.width",
    );
    refused_with(
        &set("overlays.arrows", "{\"on\": true, \"color\": \"#12\"}"),
        "overlays.arrows.color",
    );
    refused_with(
        &set(
            "overlays.arrows",
            "{\"on\": true, \"v\": {\"kind\": \"message\", \"index\": 1, \"identity\": {}}}",
        ),
        "overlays.arrows.v",
    );
    refused_with(&set("animation", "{\"speed\": 0}"), "animation.speed");
    refused_with(
        &set(
            "selection",
            "{\"kind\": \"variable\", \"variable\": \"t\", \"y\": \"lat\", \"x\": \"lat\", \"indices\": {}}",
        ),
        "twice",
    );
    refused_with(
        &set(
            "selection",
            "{\"kind\": \"variable\", \"variable\": \"\", \"y\": \"lat\", \"x\": \"lon\", \"indices\": {}}",
        ),
        "no name",
    );
    refused_with(
        &set(
            "selection",
            "{\"kind\": \"variable\", \"variable\": \"t\", \"y\": \"lat\", \"x\": \"lon\", \"indices\": {\"time\": -1}}",
        ),
        "invalid value",
    );
}

/// Each value of an identity holds the type `MessageFingerprint` gives its
/// field, and is refused naming the key otherwise (#2149).
#[test]
fn an_identity_value_of_the_wrong_type_is_refused() {
    let wrong = |edition: &str, key: &str, value: serde_json::Value| {
        let mut identity = stated(edition);
        identity[key] = value;
        naming(&identity)
    };
    // The three the issue names, then one of every shape a field has.
    for (edition, key, value) in [
        ("grib2", "discipline", serde_json::json!({"nested": [1, 2]})),
        ("grib2", "parameterCategory", serde_json::json!("abc")),
        ("grib2", "referenceTime", serde_json::json!(true)),
        ("grib2", "parameterNumber", serde_json::json!(256)),
        ("grib2", "parameterNumber", serde_json::json!(-1)),
        ("grib2", "forecastTime", serde_json::json!(1.5)),
        ("grib2", "firstSurface", serde_json::json!(100)),
        (
            "grib2",
            "firstSurface",
            serde_json::json!({"surfaceType": "x", "scaleFactor": 0, "scaledValue": 0}),
        ),
        ("grib2", "statistics", serde_json::json!([1])),
        ("grib2", "productOctets", serde_json::json!(12)),
        ("grib2", "dimensions", serde_json::json!([1440, 721, 1])),
        ("grib2", "dataPoints", serde_json::Value::Null),
        ("grib2", "productTemplate", serde_json::json!("0")),
        ("grib1", "levelOctets", serde_json::json!([1])),
        ("grib1", "parameter", serde_json::json!([32])),
        ("grib1", "extensionOctets", serde_json::json!(false)),
    ] {
        let doc = wrong(edition, key, value.clone());
        refused_with(&doc, &format!("selection.identity.{key}"));
        let (_, message) = refusal(&doc);
        // In plain words: what it holds and what the field does, not
        // serde's account or the name of a Rust type.
        assert!(
            message.contains(&format!("where a {edition} message has")),
            "{key} = {value}: {message}"
        );
        for jargon in ["fingerprint", "expected", "invalid", "u8", "struct"] {
            assert!(!message.contains(jargon), "{key} = {value}: {message}");
        }
    }
    // Named at the key or item that is wrong, however deep.
    for (edition, key, value, said) in [
        (
            "grib2",
            "parameterCategory",
            serde_json::json!("1"),
            "selection.identity.parameterCategory holds the text \"1\", where a grib2 \
             message has a whole number from 0 to 255",
        ),
        (
            "grib2",
            "firstSurface",
            serde_json::json!({"surfaceType": 100, "scaleFactor": 0, "scaledValue": "x"}),
            "selection.identity.firstSurface.scaledValue holds the text \"x\", where a \
             grib2 message has a whole number",
        ),
        (
            "grib2",
            "statistics",
            serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6}, 2]),
            "selection.identity.statistics[1] holds the number 2, where a grib2 message \
             has an object",
        ),
        (
            "grib2",
            "dimensions",
            serde_json::json!([1440, 721, 1]),
            "selection.identity.dimensions holds a list of 3, where a grib2 message has a \
             list of 2",
        ),
        (
            "grib1",
            "levelOctets",
            serde_json::json!([1, 300]),
            "selection.identity.levelOctets[1] holds the number 300, where a grib1 message \
             has a whole number from 0 to 255",
        ),
    ] {
        let (_, message) = refusal(&wrong(edition, key, value));
        assert_eq!(
            message.strip_prefix("not a view this build reads: "),
            Some(said)
        );
    }
    // Field B and the arrows' components are held to it as the field is.
    let mut doc: serde_json::Value = serde_json::from_str(&text("message.fgview.json")).unwrap();
    doc["compare"]["fieldB"]["identity"]["timeUnit"] = "hours".into();
    refused_with(&doc.to_string(), "compare.fieldB.identity.timeUnit");
    let mut doc: serde_json::Value = serde_json::from_str(&text("arrows.fgview.json")).unwrap();
    doc["overlays"]["arrows"]["v"]["identity"]["forecastTime"] = "0".into();
    refused_with(&doc.to_string(), "overlays.arrows.v.identity.forecastTime");
    // The committed case the conformance suite replays.
    refused_with(
        &text("identity_wrong_type.fgview.json"),
        "selection.identity.parameterCategory",
    );
    // Every value a real fingerprint holds is of its type, nulls of an
    // optional field among them.
    for edition in ["grib1", "grib2"] {
        assert!(read_view(&naming(&stated(edition))).is_ok(), "{edition}");
    }
    let mut ensemble = stated("grib2");
    ensemble["ensembleMember"] = 3.into();
    ensemble["statistics"] = serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6}]);
    assert!(read_view(&naming(&ensemble)).is_ok());
    // A surface states its three keys and a step its process, unit and
    // length (#2153): one of `{}`, or of its type alone, would match any
    // level, so leaving one out is refused, naming each key left out.
    for (field, value, left_out) in [
        (
            "firstSurface",
            serde_json::json!({}),
            "firstSurface.surfaceType, firstSurface.scaleFactor, firstSurface.scaledValue",
        ),
        (
            "secondSurface",
            serde_json::json!({"surfaceType": 100}),
            "secondSurface.scaleFactor, secondSurface.scaledValue",
        ),
        (
            "statistics",
            serde_json::json!([{}]),
            "statistics[0].process, statistics[0].lengthUnit, statistics[0].length",
        ),
        (
            "statistics",
            serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6}, {"lengthUnit": 1}]),
            "statistics[1].process, statistics[1].length",
        ),
    ] {
        let mut partial = stated("grib2");
        partial[field] = value;
        refused_with(&naming(&partial), &format!("leaves out {left_out}:"));
    }
    // Written by its keys, not as a list of its values in order, which
    // serde would read and a later reader would have to go on reading.
    for (field, value, said) in [
        (
            "firstSurface",
            serde_json::json!([100, 0, 200]),
            "selection.identity.firstSurface holds a list of 3, where a grib2 message has an \
             object or null",
        ),
        (
            "secondSurface",
            serde_json::json!(true),
            "selection.identity.secondSurface holds true, where a grib2 message has an object or \
             null",
        ),
        (
            "statistics",
            serde_json::json!([[1, 1, 6]]),
            "selection.identity.statistics[0] holds a list of 3, where a grib2 message has an \
             object",
        ),
        (
            "statistics",
            serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6}, null]),
            "selection.identity.statistics[1] holds null, where a grib2 message has an object",
        ),
    ] {
        let mut listed = stated("grib2");
        listed[field] = value;
        let (_, message) = refusal(&naming(&listed));
        assert_eq!(
            message.strip_prefix("not a view this build reads: "),
            Some(said)
        );
        let identity: MessageIdentity = serde_json::from_value(listed.clone()).unwrap();
        let fingerprint: fieldglass::MessageFingerprint =
            serde_json::from_value(stated("grib2")).unwrap();
        assert!(
            !identity.matches(&fingerprint),
            "{field} = {}",
            listed[field]
        );
    }
    // `null` is stated, for a surface without a scaled value.
    let mut unscaled = stated("grib2");
    unscaled["secondSurface"] =
        serde_json::json!({"surfaceType": 1, "scaleFactor": null, "scaledValue": null});
    assert!(read_view(&naming(&unscaled)).is_ok());
    // The committed cases the conformance suite replays.
    refused_with(
        &text("empty_surface.fgview.json"),
        "leaves out firstSurface.surfaceType",
    );
    refused_with(
        &text("partial_surface.fgview.json"),
        "leaves out firstSurface.scaleFactor",
    );
}

/// A key `MessageFingerprint` does not have is dropped when the view is
/// read, so it is not written back; a key the view left out stays left out
/// (#2149, ADR-0023 decision 2).
#[test]
fn an_identity_keeps_only_the_fingerprint_keys_it_states() {
    let extra = read_view(&text("extra_keys.fgview.json")).unwrap();
    let written: serde_json::Value = serde_json::from_str(&write_view(&extra).unwrap()).unwrap();
    assert!(written["selection"]["identity"].get("mysteryKey").is_none());
    // `productOctets` is a GRIB2 field: a GRIB1 identity drops it too.
    assert!(
        written["compare"]["fieldB"]["identity"]
            .get("productOctets")
            .is_none()
    );
    assert_eq!(written, serde_json::to_value(whole()).unwrap());

    let mut older = stated("grib2");
    let keys = older.as_object_mut().unwrap();
    for gone in [
        "dataPoints",
        "statistics",
        "productTemplate",
        "gridTemplate",
    ] {
        keys.remove(gone);
    }
    keys.insert("mysteryKey".into(), true.into());
    let again: serde_json::Value =
        serde_json::from_str(&write_view(&read_view(&naming(&older)).unwrap()).unwrap()).unwrap();
    let identity = again["selection"]["identity"].as_object().unwrap();
    older.as_object_mut().unwrap().remove("mysteryKey");
    assert_eq!(
        identity,
        older.as_object().unwrap(),
        "left out stays left out"
    );
    assert!(!identity.contains_key("dataPoints"), "not written as null");

    // Within a field the same: a key a surface or a step does not have is
    // dropped, and a step's increment keys left out stay left out (#2153).
    assert!(
        written["selection"]["identity"]["firstSurface"]
            .get("mysteryKey")
            .is_none()
    );
    let mut nested = stated("grib2");
    nested["firstSurface"] = serde_json::json!({"surfaceType": 100, "scaleFactor": 0, "scaledValue": 200, "mysteryKey": [1]});
    nested["statistics"] =
        serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6, "extra": "x"}]);
    let again: serde_json::Value =
        serde_json::from_str(&write_view(&read_view(&naming(&nested)).unwrap()).unwrap()).unwrap();
    let identity = &again["selection"]["identity"];
    assert_eq!(
        identity["firstSurface"],
        serde_json::json!({"surfaceType": 100, "scaleFactor": 0, "scaledValue": 200})
    );
    assert_eq!(
        identity["statistics"],
        serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6}]),
        "a step saved before it gained its increment keys stays without them"
    );
}

/// `MessageIdentity` is built from a fingerprint, and matches a file's on
/// the keys both have (ADR-0023 decision 5).
#[cfg(feature = "grib2")]
#[test]
fn an_identity_matches_its_message_on_the_keys_both_have() {
    let session =
        Session::open(std::fs::read("tests/fixtures/gfs_0p25_rh_2mb.grib2").unwrap()).unwrap();
    let fingerprint = session.message(0).unwrap().fingerprint;
    let identity = MessageIdentity::from(&fingerprint);
    assert!(identity.matches(&fingerprint));
    // It is the identity a view saves: the fixture's own.
    assert_eq!(serde_json::to_value(&identity).unwrap(), stated("grib2"));
    // Saved before the fingerprint gained a field: still the message.
    let mut older = stated("grib2");
    older.as_object_mut().unwrap().remove("dataPoints");
    let older: MessageIdentity = serde_json::from_value(older).unwrap();
    assert!(older.matches(&fingerprint));
    // Another parameter is another message.
    let mut other = stated("grib2");
    other["parameterNumber"] = 2.into();
    let other: MessageIdentity = serde_json::from_value(other).unwrap();
    assert!(!other.matches(&fingerprint));
    // One that does not say which parameter, level and time names none,
    // even of fields the message shares.
    let mut short = stated("grib2");
    short.as_object_mut().unwrap().remove("forecastTime");
    let short: MessageIdentity = serde_json::from_value(short).unwrap();
    assert!(!short.matches(&fingerprint));
    // Nor does one of the wrong type, or of another edition.
    let mut wrong = stated("grib2");
    wrong["dataPoints"] = "1038240".into();
    let wrong: MessageIdentity = serde_json::from_value(wrong).unwrap();
    assert!(!wrong.matches(&fingerprint));
    let grib1: MessageIdentity = serde_json::from_value(stated("grib1")).unwrap();
    assert!(!grib1.matches(&fingerprint));

    // Within a field, the keys both have are compared too (#2153): a step
    // saved by 0.6.1, before it gained its increment keys, still finds its
    // message, while a nested value that differs is another message.
    let mut file = stated("grib2");
    file["statistics"] = serde_json::json!([{
        "process": 1, "lengthUnit": 1, "length": 6,
        "incrementType": 2, "incrementUnit": 1, "increment": 0
    }]);
    let with_step: fieldglass::MessageFingerprint = serde_json::from_value(file.clone()).unwrap();
    let saved = |f: &dyn Fn(&mut serde_json::Value)| {
        let mut v = file.clone();
        f(&mut v);
        serde_json::from_value::<MessageIdentity>(v).unwrap()
    };
    assert!(saved(&|_| {}).matches(&with_step));
    assert!(
        saved(&|v| v["statistics"] =
            serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6}]))
        .matches(&with_step),
        "a step without the increment keys"
    );
    // Any other key of a surface or a step is required: one left out names
    // no message, though everything it states agrees (#2153).
    for (what, f) in [
        (
            "an empty surface",
            &(|v: &mut serde_json::Value| v["firstSurface"] = serde_json::json!({}))
                as &dyn Fn(&mut serde_json::Value),
        ),
        (
            "a surface of its type alone",
            &|v: &mut serde_json::Value| {
                v["firstSurface"] = serde_json::json!({"surfaceType": 100})
            },
        ),
        (
            "a surface without its scaled value",
            &|v: &mut serde_json::Value| {
                v["secondSurface"]
                    .as_object_mut()
                    .unwrap()
                    .remove("scaledValue");
            },
        ),
        ("an empty step", &|v: &mut serde_json::Value| {
            v["statistics"] = serde_json::json!([{}])
        }),
        (
            "a step without its process",
            &|v: &mut serde_json::Value| {
                v["statistics"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("process");
            },
        ),
    ] {
        assert!(!saved(f).matches(&with_step), "{what}");
    }
    assert!(
        !saved(&|v| v["firstSurface"]["scaledValue"] = 850.into()).matches(&with_step),
        "a surface at another level"
    );
    assert!(
        !saved(&|v| v["statistics"][0]["increment"] = 1.into()).matches(&with_step),
        "a step of another increment"
    );
    assert!(
        !saved(&|v| v["statistics"] = serde_json::json!([])).matches(&with_step),
        "a list of another length"
    );
    // A required field the message states as null: the identity built from
    // it names no message, as `matches` documents.
    let mut unstated = stated("grib2");
    unstated["forecastTime"] = serde_json::Value::Null;
    let unstated: fieldglass::MessageFingerprint = serde_json::from_value(unstated).unwrap();
    assert!(!MessageIdentity::from(&unstated).matches(&unstated));
}

/// Values wrong whoever wrote them (#2149): a map dimension with no name, a
/// source URI of white space, and a manual window or range upside down or of
/// no extent.
#[test]
fn an_unnamed_axis_a_blank_uri_and_inverted_ends_are_refused() {
    refused_with(&text("empty_axis.fgview.json"), "selection.x is empty");
    refused_with(
        &text("blank_uri.fgview.json"),
        "source.uri holds only white space",
    );
    refused_with(
        &text("inverted_window.fgview.json"),
        "camera.latMin is 60.5, above camera.latMax (-10)",
    );
    refused_with(
        &text("inverted_range.fgview.json"),
        "range.min is 100, above range.max (0.5)",
    );
    // Equal ends and a window running west past its east edge are refused
    // as the renderer does (#2153).
    refused_with(
        &text("equal_range.fgview.json"),
        "range.min is 5, the same as range.max",
    );
    refused_with(
        &text("equal_window.fgview.json"),
        "camera.latMin is 20, the same as camera.latMax",
    );
    // A west edge east of the east one is a window across the date line, as
    // the renderer reads it (#2695, #2791); a whole turn apart is none.
    assert!(read_view(&text("inverted_lon_window.fgview.json")).is_ok());
    assert!(read_view(&text("dateline_window.fgview.json")).is_ok());
    refused_with(
        &text("turn_lon_window.fgview.json"),
        "camera.lonMax is -350, a whole turn or more west of camera.lonMin (10)",
    );
    // A manual window with only some of its edges is refused, naming them.
    refused_with(
        &text("partial_window.fgview.json"),
        "camera.lonMax is missing: a manual window needs all four edges",
    );
    let edit = |name: &str, f: &dyn Fn(&mut serde_json::Value)| {
        let mut doc: serde_json::Value = serde_json::from_str(&text(name)).unwrap();
        f(&mut doc);
        doc.to_string()
    };
    assert!(
        read_view(&edit(
            "partial_window.fgview.json",
            &|d| d["camera"]["mode"] = "auto".into()
        ))
        .is_ok(),
        "an automatic window keeps the edges it holds"
    );
    refused_with(
        &edit("minimal.fgview.json", &|d| d["selection"]["y"] = "".into()),
        "selection.y is empty",
    );
    refused_with(
        &edit("slice_arrows.fgview.json", &|d| {
            d["overlays"]["arrows"]["u"]["x"] = "".into();
        }),
        "overlays.arrows.u.x is empty",
    );
    refused_with(
        &edit("minimal.fgview.json", &|d| {
            d["source"]["uri"] = "\t\n".into()
        }),
        "white space",
    );
    refused_with(
        &edit("minimal.fgview.json", &|d| d["source"]["uri"] = "".into()),
        "source.uri is empty",
    );
    refused_with(
        &edit("minimal.fgview.json", &|d| {
            d["source"] = serde_json::json!({"kind": "store", "uri": " "});
        }),
        "white space",
    );
    // The ends are read only when manual, so an automatic window or range
    // keeps what it holds. A manual range with one end null is in order; a
    // manual window with one edge null is refused (#2791).
    for (name, group, lo, hi) in [
        ("inverted_window.fgview.json", "camera", "latMin", "latMax"),
        ("turn_lon_window.fgview.json", "camera", "lonMin", "lonMax"),
        ("inverted_range.fgview.json", "range", "min", "max"),
        ("equal_window.fgview.json", "camera", "latMin", "latMax"),
        ("equal_range.fgview.json", "range", "min", "max"),
    ] {
        let auto = edit(name, &|d| d[group]["mode"] = "auto".into());
        assert!(read_view(&auto).is_ok(), "{name} on auto");
        for end in [hi, lo] {
            let open = edit(name, &|d| d[group][end] = serde_json::Value::Null);
            if group == "range" {
                assert!(read_view(&open).is_ok(), "{name} with {end} null");
            } else {
                refused_with(&open, &format!("camera.{end} is missing"));
            }
        }
    }
    // A URI with spaces around a name is a name, and read.
    assert!(
        read_view(&edit("minimal.fgview.json", &|d| d["source"]["uri"] =
            " t.nc ".into()))
        .is_ok()
    );
}

/// `ViewSpec::default()` is a view of this version, which a reader takes
/// (#2149).
#[test]
fn the_default_view_is_one_a_reader_takes() {
    let view = ViewSpec::default();
    assert_eq!(view.version, VIEW_VERSION);
    view.check().expect("the default view is checked");
    assert_eq!(read_view(&write_view(&view).unwrap()).unwrap(), view);
}

#[test]
fn a_view_built_in_rust_is_checked_before_it_is_written() {
    let mut view = ViewSpec::new(
        ViewSource::file("t.nc"),
        ViewSelection::variable("t", "lat", "lon", Default::default()),
    );
    assert_eq!(view.version, VIEW_VERSION);
    assert_eq!(view.fieldglass.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert!(write_view(&view).is_ok());
    let mut range = fieldglass::ViewRange::default();
    range.min = Some(f64::NAN);
    view.range = Some(range);
    let e = write_view(&view).unwrap_err();
    assert!(e.message().contains("range.min is NaN"), "{}", e.message());
    let e = png_with_view(&fixture("no_view.png"), &view).unwrap_err();
    assert_eq!(e.code(), "invalid_view");
    view.range = None;
    view.version = 1;
    assert_eq!(write_view(&view).unwrap_err().code(), "invalid_view");
    // Nor a version this build does not write: a view it wrote as 3 would
    // claim rules it does not keep.
    view.version = VIEW_VERSION + 1;
    assert_eq!(write_view(&view).unwrap_err().code(), "invalid_view");
}

// ---------------------------------------------------------------------------
// In a PNG
// ---------------------------------------------------------------------------

#[test]
fn a_png_carries_its_view_as_the_second_writer_wrote_it() {
    let view = whole();
    let written = png_with_view(&fixture("no_view.png"), &view).unwrap();
    assert_eq!(
        written,
        fixture("with_view.png"),
        "the same bytes the Python writer produced and Pillow read"
    );
    assert_eq!(view_in_png(&written).unwrap(), Some(view));
    assert_eq!(view_in_png(&fixture("no_view.png")).unwrap(), None);
}

#[test]
fn a_png_exported_again_names_one_view() {
    let first = png_with_view(&fixture("no_view.png"), &whole()).unwrap();
    let other = read_view(&text("variable.fgview.json")).unwrap();
    let again = png_with_view(&first, &other).unwrap();
    assert_eq!(view_in_png(&again).unwrap(), Some(other.clone()));
    // The old chunk went: written onto the plain picture, it is the same.
    assert_eq!(
        again,
        png_with_view(&fixture("no_view.png"), &other).unwrap()
    );
}

/// `png` with `extra` appended as one more chunk just before IEND.
fn with_chunk(png: &[u8], kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let iend = png.len() - 12;
    let mut out = png[..iend].to_vec();
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = kind.to_vec();
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc(&crc_input).to_be_bytes());
    out.extend_from_slice(&png[iend..]);
    out
}

/// An independent CRC-32, bit by bit, for building damaged chunks.
fn crc(bytes: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in bytes {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 == 1 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn view_chunk(flag: u8, text: &[u8]) -> Vec<u8> {
    let mut data = VIEW_PNG_KEYWORD.as_bytes().to_vec();
    data.extend_from_slice(&[0, flag, 0, 0, 0]);
    data.extend_from_slice(text);
    data
}

#[test]
fn a_damaged_or_doubled_view_chunk_is_refused() {
    let plain = fixture("no_view.png");
    let doc = serde_json::to_string(&whole()).unwrap();

    // Two view chunks: nothing says which one is the view.
    let two = with_chunk(
        &fixture("with_view.png"),
        b"iTXt",
        &view_chunk(0, doc.as_bytes()),
    );
    let e = view_in_png(&two).unwrap_err();
    assert_eq!(e.code(), "invalid_view");
    assert!(e.message().contains("two view chunks"));
    // Writing over it keeps one.
    let one = png_with_view(&two, &whole()).unwrap();
    assert_eq!(one, fixture("with_view.png"));

    // Compressed, which Fieldglass does not write.
    let e = view_in_png(&with_chunk(&plain, b"iTXt", &view_chunk(1, b"x"))).unwrap_err();
    assert_eq!(e.code(), "unsupported");
    // A flag that is neither: damaged.
    let e = view_in_png(&with_chunk(&plain, b"iTXt", &view_chunk(2, b"x"))).unwrap_err();
    assert_eq!(e.code(), "decode");
    assert!(e.message().contains("flag 2"), "{}", e.message());
    // Uncompressed with a method other than 0 is read: the specification
    // has a decoder ignore the method of uncompressed text (§11.3.4.5).
    let mut method = view_chunk(0, doc.as_bytes());
    method[VIEW_PNG_KEYWORD.len() + 2] = 8;
    assert_eq!(
        view_in_png(&with_chunk(&plain, b"iTXt", &method)).unwrap(),
        Some(whole())
    );

    // A view that is not one.
    let e = view_in_png(&with_chunk(
        &plain,
        b"iTXt",
        &view_chunk(0, b"{\"version\":3}"),
    ))
    .unwrap_err();
    assert!(matches!(
        e,
        Error::InvalidView {
            newer_version: Some(3),
            ..
        }
    ));
    let e = view_in_png(&with_chunk(&plain, b"iTXt", &view_chunk(0, &[0xFF, 0xFE]))).unwrap_err();
    assert!(e.message().contains("not UTF-8"), "{}", e.message());

    // Cut before its text.
    let mut short = VIEW_PNG_KEYWORD.as_bytes().to_vec();
    short.extend_from_slice(&[0, 0, 0, 0]);
    let e = view_in_png(&with_chunk(&plain, b"iTXt", &short)).unwrap_err();
    assert_eq!(e.code(), "decode");
    let mut shorter = VIEW_PNG_KEYWORD.as_bytes().to_vec();
    shorter.push(0);
    let e = view_in_png(&with_chunk(&plain, b"iTXt", &shorter)).unwrap_err();
    assert_eq!(e.code(), "decode");

    // A text chunk of another keyword, and a tEXt of ours, are not views.
    let mut other = b"Comment".to_vec();
    other.extend_from_slice(&[0, 0, 0, 0, 0]);
    other.extend_from_slice(doc.as_bytes());
    assert_eq!(
        view_in_png(&with_chunk(&plain, b"iTXt", &other)).unwrap(),
        None
    );
    let mut text_chunk = VIEW_PNG_KEYWORD.as_bytes().to_vec();
    text_chunk.push(0);
    text_chunk.extend_from_slice(doc.as_bytes());
    assert_eq!(
        view_in_png(&with_chunk(&plain, b"tEXt", &text_chunk)).unwrap(),
        None
    );

    // A view chunk whose CRC does not match is damaged.
    let mut damaged = fixture("with_view.png");
    let crc_at = damaged.len() - 12 - 4;
    damaged[crc_at] ^= 0x01;
    let e = view_in_png(&damaged).unwrap_err();
    assert_eq!(e.code(), "decode");
    assert!(e.message().contains("CRC"));
    // Exported again, the damaged view is replaced, not refused: the new one
    // is the only view the PNG names.
    let other = read_view(&text("variable.fgview.json")).unwrap();
    let again = png_with_view(&damaged, &other).unwrap();
    assert_eq!(
        again,
        png_with_view(&fixture("no_view.png"), &other).unwrap()
    );
}

#[test]
fn what_is_not_a_png_is_refused() {
    let view = whole();
    for bytes in [&b""[..], b"GIF89a", &b"\x89PNG\r\n\x1a"[..]] {
        assert_eq!(
            png_with_view(bytes, &view).unwrap_err().code(),
            "unsupported_format"
        );
        assert_eq!(view_in_png(bytes).unwrap_err().code(), "unsupported_format");
    }
    let png = fixture("no_view.png");
    // Cut anywhere before IEND's end, the chunks run past the end.
    for cut in [9, 16, 20, 40, png.len() - 1] {
        let e = view_in_png(&png[..cut]).unwrap_err();
        assert_eq!(e.code(), "decode", "cut at {cut}: {}", e.message());
        assert_eq!(
            png_with_view(&png[..cut], &view).unwrap_err().code(),
            "decode"
        );
    }
    // A chunk stating more than a chunk may hold, or more than is there.
    let mut huge = png.clone();
    huge[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(
        view_in_png(&huge)
            .unwrap_err()
            .message()
            .contains("more than a chunk may hold")
    );
    huge[8..12].copy_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
    assert!(
        view_in_png(&huge)
            .unwrap_err()
            .message()
            .contains("the file ends first")
    );
    // The first chunk has to be IHDR.
    let mut wrong = png.clone();
    wrong[12..16].copy_from_slice(b"IDAT");
    assert!(
        view_in_png(&wrong)
            .unwrap_err()
            .message()
            .contains("not IHDR")
    );
}

#[test]
fn bytes_after_iend_are_kept() {
    let mut png = fixture("no_view.png");
    png.extend_from_slice(b"trailing");
    let out = png_with_view(&png, &whole()).unwrap();
    assert!(out.ends_with(b"IEND\xAE\x42\x60\x82trailing"));
    assert_eq!(view_in_png(&out).unwrap(), Some(whole()));
}

/// The checked-in schema describes the keys a written view has, at the top
/// and in every group.
#[test]
fn the_schema_names_every_key_a_view_is_written_with() {
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("schema/api.schema.json").unwrap()).unwrap();
    let defs = &schema["$defs"];
    let written: serde_json::Value = serde_json::to_value(whole()).unwrap();
    let keys = |v: &serde_json::Value| -> BTreeSet<String> {
        v.as_object().unwrap().keys().cloned().collect()
    };
    let props = |name: &str| keys(&defs[name]["properties"]);
    assert_eq!(keys(&written), props("ViewSpec"));
    assert_eq!(keys(&written["colormap"]), props("ViewColormap"));
    assert_eq!(keys(&written["range"]), props("ViewRange"));
    assert_eq!(keys(&written["projection"]), props("ViewProjection"));
    assert_eq!(keys(&written["camera"]), props("ViewCamera"));
    assert_eq!(keys(&written["overlays"]), props("ViewOverlays"));
    assert_eq!(
        keys(&written["overlays"]["contours"]),
        props("ViewContours")
    );
    assert_eq!(
        keys(&written["overlays"]["layers"]["coastlines"]),
        props("ViewLayer")
    );
    let arrows = serde_json::to_value(read_view(&text("arrows.fgview.json")).unwrap()).unwrap();
    assert_eq!(keys(&arrows["overlays"]["arrows"]), props("ViewArrows"));
    assert_eq!(keys(&written["compare"]), props("ViewCompare"));
    assert_eq!(keys(&written["plots"]), props("ViewPlots"));
    let variable = serde_json::to_value(read_view(&text("variable.fgview.json")).unwrap()).unwrap();
    assert_eq!(keys(&variable["animation"]), props("ViewAnimation"));
    // A sent type: no key is required but the version.
    assert_eq!(
        defs["ViewSpec"]["required"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0),
        0,
        "every key of a view may be left out; read_view requires the version itself"
    );
}

/// The committed views are append-only (ADR-0023 decision 14): a view a
/// released Fieldglass wrote has to keep opening, so each file is pinned by
/// SHA-256 and may never change. A new case is a new file, added here with
/// its hash; every file in the folder has to be listed.
#[test]
fn the_committed_views_never_change() {
    use sha2::{Digest, Sha256};
    const PINNED: &[(&str, &str)] = &[
        (
            "arrows.fgview.json",
            "7cea79b1e24761cd522ab64275c6e82505b571605485299ec5b858e1e23d6c80",
        ),
        (
            "arrows_elsewhere.fgview.json",
            "01082df252f307f8fa98343c36a84c02c490f58f488a59fa561b29d6ca3b10ad",
        ),
        (
            "blank_uri.fgview.json",
            "e050a8a3f242f60519d46d2c92054c4a11d7d3e328b6484c27821695e5418cb5",
        ),
        (
            "compressed_view.png",
            "6f119678fe0b0e0de4797824bccdec2487e1284154b1bfab1e3ce7c33d6fdb32",
        ),
        (
            "dateline_window.fgview.json",
            "17278264ec58cdc21eae2adba4431bde3343d4d8972619f96685e37576ed917c",
        ),
        (
            "empty_axis.fgview.json",
            "c884caf8cc807d2753779f6e32acdecf4fc000e0f31b55e3ee09dc7722a77b8b",
        ),
        (
            "empty_surface.fgview.json",
            "cd6b55c48c150cf81eca9e5b2b4df7eb2de53361ff86b1369a5c184510a75bdf",
        ),
        (
            "equal_range.fgview.json",
            "5fa2bd2c232f7784c6138aab7470ad3bddbc1094d06ee1323eb36b552583db8c",
        ),
        (
            "equal_window.fgview.json",
            "31450248fcbfea35e7af63790192f45bbf67984ea4373d66641483ec39db41f6",
        ),
        (
            "extra_keys.fgview.json",
            "ef3eec532d5b8d10162a2f48f38310e11db50f842cea12d9e664bee0b17e93b7",
        ),
        (
            "identity_wrong_type.fgview.json",
            "44f3d5eebc2726b2418f9fc0f303ecd25f95d3f8c30dd8e7a6de6229710e8fbf",
        ),
        (
            "inverted_lon_window.fgview.json",
            "333d13e32186dbd89efd163ab5b589ded8af2572183b73a52e6b0075e058d4fc",
        ),
        (
            "inverted_range.fgview.json",
            "eea0881817d020c226bb9009834b432a64287a35dab1b9ed2b3f6d2a2a4f104c",
        ),
        (
            "inverted_window.fgview.json",
            "8f7e9bf0f0334ec67cc6e73d741a046bff785470740f266cee3600ea028d5086",
        ),
        (
            "message.fgview.json",
            "2a741b2e466ecf2f33a1228d52a85945b930cdce62b87309908b496856c73011",
        ),
        (
            "minimal.fgview.json",
            "6d3540bc7d86dd55e93ec1caacc93b90118bf57e1a67e36f93f2ecb56c3670a4",
        ),
        (
            "newer.fgview.json",
            "3e31bdd61524a01eff3689ceb60eb1d1af9caf1cb3eea615bcc858b625fb66ed",
        ),
        (
            "newer_writer.fgview.json",
            "5ddbf23c93f9ffd92e7d9df7b247010e1009687722bfa4f1b414f76db2f8ad6b",
        ),
        (
            "no_view.png",
            "3d27b4ed2fdfdb12b533f2ddf6e113f5f6ad516b1acd9ebb3ed1de5476ec51c6",
        ),
        (
            "partial_surface.fgview.json",
            "49c91c617c0f9c4489e8761e04dfc2c9ea19d7f66249efe27011d23b1d92aa1c",
        ),
        (
            "partial_window.fgview.json",
            "384f98effe9be2417359002ba7d5b5121506fd4e1a2f82444ea80c3aeb34f801",
        ),
        (
            "record_v1.fgview.json",
            "e8498b1b04756254ad6b6ab7ac77e64f8740d3881d959bd5583471c0cfcc69b0",
        ),
        (
            "short_identity.fgview.json",
            "de33b7964f1a3647e26dbb7484fcf06165f77babf4df369e6196aae4ccbc12ba",
        ),
        (
            "slice_arrows.fgview.json",
            "0de6263fc4e616287e21cc645e83df6b0be35bbdd095073a26c99c40cc0456bf",
        ),
        (
            "turn_lon_window.fgview.json",
            "051f9afe9ecbd0e4b074d401cf11a5c066581976ae066eb642bf08e534427837",
        ),
        (
            "two_views.png",
            "c3a99dc3f1586608c0a6e7c0e4e03b83b46b97f87c991d0a9f6b865cad575ae3",
        ),
        (
            "unknown_target.fgview.json",
            "22ae8adf6b190f2f8b8827cd0ee5d8fb2df7dfda373692acb1bc6a3c329019e0",
        ),
        (
            "variable.fgview.json",
            "8f403e56f36f462ef56a73c3704d823c81f622907683b3395e5461ff923543ce",
        ),
        (
            "view_bad_crc.png",
            "5eb56ef9be4fad116e9655245fe60007c9f6afb83609fdcbeecfaf506d7a2ae5",
        ),
        (
            "view_not_utf8.png",
            "d580405d8ebd92c136078866c4cff797283bd9e290b5f40d9d27f22d6282509e",
        ),
        (
            "with_view.png",
            "9da55ebfa22edfa5c86a89263c5dee64948ec9658824b0927f1ecfdd1bdac93a",
        ),
    ];
    for (name, pinned) in PINNED {
        let hash: String = Sha256::digest(fixture(name))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            &hash, pinned,
            "{name} changed; the views collection is append-only, so add a new file instead"
        );
    }
    let mut on_disk: Vec<String> = std::fs::read_dir("tests/fixtures/views")
        .expect("the views folder")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let listed: Vec<&str> = PINNED.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        on_disk, listed,
        "list every committed view here with its SHA-256"
    );
}
