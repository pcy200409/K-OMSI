//! What the shaders take for the outer skin of the player's vehicle (`weather_outside_n`).

/// The front and back test of `weather_outside_n`, as it stands in 01_camera.wgsl.
const SKIN_Y: &str = "let skin_y = h.y - abs(y) < 0.35 + 0.4 * max(z, 0.0) && ny * sign(y) > 0.5;";

/// `weather_outside_n` for a part of the vehicle, in its own frame: `p` a point of the model,
/// `n` its normal, `bb` the box as `Lighting::inside` has it.
fn outside(p: [f32; 3], n: [f32; 3], bb: [f32; 6]) -> bool {
    let [x, y, z] = [p[0] - bb[3], p[1] - bb[4], p[2] - bb[5]];
    let h = [bb[0] * 0.5, bb[1] * 0.5, bb[2] * 0.5];
    // `inside_vehicle`
    if x.abs() >= h[0] - 0.03 || y.abs() >= h[1] - 0.03 || z <= -h[2] - 0.6 || z >= h[2] - 0.03 {
        return true;
    }
    let skin_x = h[0] - x.abs() < 0.35 && n[0] * x.signum() > 0.5;
    let skin_y = h[1] - y.abs() < 0.35 + 0.4 * z.max(0.0) && n[1] * y.signum() > 0.5;
    let skin_z = h[2] - z < 0.35 && n[2] > 0.5;
    skin_x || skin_y || skin_z
}

/// The Hyundai Aero Space (12 m coach): its box as `dress_lighting` gives it, the front at the
/// bumper (y 5.847), the top at the roof (z 3.138).
const COACH: [f32; 6] = [2.49, 11.664, 2.778, 0.0, 0.015, 1.749];

#[test]
fn the_skin_over_a_leaning_windscreen_is_outside_and_the_dashboard_is_cab() {
    let shader = crate::shaders::SCENE;
    assert!(shader.contains(SKIN_Y), "the copy here is not the shader's");
    // the paint over the windscreen up to the roof's front edge, 0.55 to 0.65 m behind the
    // bumper, and the bumper itself
    for (p, n) in [
        ([0.477, 5.292, 2.861], [0.028, 0.946, 0.322]),
        ([-0.069, 5.256, 2.989], [0.0, 0.872, 0.49]),
        ([-0.084, 5.214, 3.038], [0.0, 0.622, 0.783]),
        ([-0.082, 5.194, 3.052], [0.0, 0.521, 0.853]),
        ([0.3, 5.8, 0.7], [0.0, 1.0, 0.0]),
    ] {
        assert!(outside(p, n, COACH), "the skin at {p:?} is cab");
    }
    for (what, p, n) in [
        ("dashboard's top", [-0.237, 5.417, 1.41], [0.0, 0.0, 1.0]),
        ("dashboard's face", [-0.983, 5.3, 1.385], [0.0, -1.0, 0.0]),
        ("dashboard's front", [-0.427, 5.45, 1.378], [0.0, 1.0, 0.0]),
        ("gauges", [-0.377, 5.267, 1.453], [0.0, -0.854, 0.52]),
        (
            "lining over the glass",
            [0.112, 4.849, 2.739],
            [0.0, -0.978, -0.208],
        ),
        ("floor", [0.0, 4.5, 0.9], [0.0, 0.0, 1.0]),
    ] {
        assert!(!outside(p, n, COACH), "the {what} at {p:?} is not cab");
    }
}

#[test]
fn below_the_boxs_middle_the_front_reaches_no_deeper_than_before() {
    let front = COACH[4] + COACH[1] * 0.5;
    for z in [0.6, 1.0, 1.4, 1.7] {
        assert!(outside([0.0, front - 0.34, z], [0.0, 1.0, 0.0], COACH));
        assert!(!outside([0.0, front - 0.36, z], [0.0, 1.0, 0.0], COACH));
    }
}
