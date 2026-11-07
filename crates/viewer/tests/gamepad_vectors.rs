//! The one controller mapping, pinned by vectors every platform runs
//! (Phase 3 plan 05 M1).
//!
//! `gamepad_vectors.json` is the contract: Swift, Kotlin and C# unit tests read
//! the same file, so a platform adapter that maps its own API differently fails
//! here rather than in a game. Sticks are compared with the file's tolerance
//! because a one-unit difference is float rounding; buttons and triggers are
//! exact.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use oyna_viewer::{PadKind, PadMapper, RawPad};

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vectors {
    version: u32,
    stick_tolerance: i32,
    trigger_tolerance: i32,
    cases: Vec<Case>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    kind: String,
    raw: Raw,
    expected: Expected,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    pad: u8,
    buttons: u32,
    left_trigger: f32,
    right_trigger: f32,
    left_stick: (f32, f32),
    right_stick: (f32, f32),
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Expected {
    buttons: u32,
    left_trigger: u16,
    right_trigger: u16,
    left_stick_x: i16,
    left_stick_y: i16,
    right_stick_x: i16,
    right_stick_y: i16,
}

fn kind(name: &str) -> PadKind {
    match name {
        "xbox" => PadKind::Xbox,
        "playstation" => PadKind::PlayStation,
        "switch" => PadKind::Switch,
        "generic" => PadKind::Generic,
        "touch" => PadKind::Touch,
        other => panic!("unknown pad kind {other}"),
    }
}

#[test]
fn every_vector_maps_as_the_contract_says() {
    let text = include_str!("gamepad_vectors.json");
    let vectors: Vectors = serde_json::from_str(text).expect("vectors parse");
    assert_eq!(vectors.version, 1, "the vector file's version");
    assert!(!vectors.cases.is_empty(), "the vector file has cases");

    for case in &vectors.cases {
        let mapper = PadMapper::new(kind(&case.kind));
        let raw = RawPad {
            pad: case.raw.pad,
            kind: kind(&case.kind),
            buttons: case.raw.buttons,
            left_trigger: case.raw.left_trigger,
            right_trigger: case.raw.right_trigger,
            left_stick: case.raw.left_stick,
            right_stick: case.raw.right_stick,
        };
        let state = mapper.map(&raw);
        let tolerance = vectors.stick_tolerance;
        assert_eq!(state.pad, case.raw.pad, "{}: pad index", case.name);
        assert_eq!(
            state.buttons, case.expected.buttons,
            "{}: buttons",
            case.name
        );
        for (axis, actual, expected) in [
            (
                "left trigger",
                state.left_trigger,
                case.expected.left_trigger,
            ),
            (
                "right trigger",
                state.right_trigger,
                case.expected.right_trigger,
            ),
        ] {
            assert!(
                (i32::from(actual) - i32::from(expected)).abs() <= vectors.trigger_tolerance,
                "{}: {axis} is {actual}, expected {expected} ±{}",
                case.name,
                vectors.trigger_tolerance
            );
        }
        for (axis, actual, expected) in [
            ("left x", state.left_stick_x, case.expected.left_stick_x),
            ("left y", state.left_stick_y, case.expected.left_stick_y),
            ("right x", state.right_stick_x, case.expected.right_stick_x),
            ("right y", state.right_stick_y, case.expected.right_stick_y),
        ] {
            assert!(
                (i32::from(actual) - i32::from(expected)).abs() <= tolerance,
                "{}: {axis} is {actual}, expected {expected} ±{tolerance}",
                case.name
            );
        }
    }
}
