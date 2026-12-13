//! Independent vectors copied from SGLP Phase 2 conformance/vectors/v1.json.

use screenglow_core::game::{ListenerBasis, field_taps};
use serde::Deserialize;
use sglp_core::Dimensions;

#[derive(Deserialize)]
struct Vector {
    name: String,
    direction: [f64; 3],
    uv: [f64; 2],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rotation {
    yaw_right_degrees: f64,
    before: [f64; 3],
    after: [f64; 3],
    uv16x8: [f64; 2],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cases {
    coordinates16x8: Vec<Vector>,
    camera_rotations: Vec<Rotation>,
}

fn check_taps(dimensions: Dimensions, direction: [f64; 3], uv: [f64; 2], name: &str) {
    let taps = field_taps(dimensions, Some(direction));
    assert!((taps.iter().map(|tap| tap.weight).sum::<f64>() - 1.0).abs() < 1e-12);
    let [u, v] = uv;
    for tap in taps.iter().filter(|tap| tap.weight > 1e-12) {
        let row = tap.index / dimensions.width();
        let column = tap.index % dimensions.width();
        let expected_column = if row == 0 || row == dimensions.height() - 1 {
            0.0
        } else {
            u
        };
        let row = u32::try_from(row).expect("fixture row fits");
        let column = u32::try_from(column).expect("fixture column fits");
        assert!((f64::from(row) - v).abs() <= 0.5 + 1e-12, "{name}");
        assert!((f64::from(column) - expected_column).abs() < 1e-12, "{name}");
        let expected_weight = if v.fract() == 0.0 { 1.0 } else { 0.5 };
        assert!((tap.weight - expected_weight).abs() < 1e-12, "{name}");
    }
}

#[test]
fn room_basis_and_baked_samples_follow_independent_sglp_vectors() {
    let source = include_str!("fixtures/sglp-v1-directions.json");
    let cases: Cases = serde_json::from_str(source).expect("valid SGLP fixture");
    let dimensions = Dimensions::new(16, 8).expect("supported topology");
    let listener = ListenerBasis::new([2.0, 3.0, 1.3], 90.0);
    for Vector {
        name,
        direction: [x, y, z],
        uv,
    } in cases.coordinates16x8
    {
        // At a 90° plan heading, room +Y is right and room +X is forward.
        let position = [2.0 + y, 3.0 + x, 1.3 + z];
        let room_direction = listener.canonical(position).expect("point is off the anchor");
        for (actual, expected) in room_direction.into_iter().zip([x, y, z]) {
            assert!((actual - expected).abs() < 1e-12, "{name}");
        }
        check_taps(dimensions, room_direction, uv, &name);
    }
    for case in cases.camera_rotations {
        let (sin, cos) = case.yaw_right_degrees.to_radians().sin_cos();
        let [x, y, z] = case.before;
        let rotated = [x * cos - y * sin, x * sin + y * cos, z];
        for (actual, expected) in rotated.into_iter().zip(case.after) {
            assert!((actual - expected).abs() < 1e-12);
        }
        check_taps(dimensions, rotated, case.uv16x8, "rightward camera rotation");
    }
}
