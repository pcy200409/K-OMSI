//! (K-OMSI) How long the body is, for `VehicleType::own_box`, and how high its roof, for
//! `VehicleType::roof_height`.

use super::*;

/// Half the width of the strip down the vehicle's middle that `body_ends` looks at, m.
const BODY_MIDDLE: f32 = 0.6;

/// The rearmost and the foremost y of the body, None when no triangle comes near the middle.
///
/// The ends of the whole model are not the body's: mirrors on arms hang up to half a metre
/// ahead of the windscreen. They cannot be told by their meshes - both are often one mesh
/// from side to side, or part of a mesh with half the body in it - but they hang at the
/// corners, and a body reaches farthest in its middle. So only the triangles within
/// `BODY_MIDDLE` of the centreline count, cut at the strip's edges: a plain front of two
/// triangles has no corner of its own in there.
pub(super) fn body_ends(
    model: &Model,
    meshes: &[VehicleMesh],
    boxes: &[(Vec3, Vec3)],
) -> Option<(f32, f32)> {
    let (mut rear, mut front) = (f32::MAX, f32::MIN);
    for (m, (lo, hi)) in meshes.iter().zip(boxes) {
        let shadow = model.meshes.get(m.def_index).is_some_and(|d| d.is_shadow);
        // (a mesh within the ends found so far moves neither)
        if shadow || (lo.y >= rear && hi.y <= front) {
            continue;
        }
        let at = |i: u32| m.data.positions.get(i as usize).copied();
        let mut reach = |y: f32| (rear, front) = (rear.min(y), front.max(y));
        for t in m.data.indices.chunks_exact(3) {
            for (i, j) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let (Some(a), Some(b)) = (at(i), at(j)) else {
                    continue;
                };
                if a.x.abs() <= BODY_MIDDLE {
                    reach(a.y);
                }
                for edge in [-BODY_MIDDLE, BODY_MIDDLE] {
                    let (da, db) = (a.x - edge, b.x - edge);
                    if da * db < 0.0 {
                        reach(a.y + (b.y - a.y) * da / (da - db));
                    }
                }
            }
        }
    }
    (front > rear).then_some((rear, front))
}

/// What makes a roof, m² seen from above: an aerial, a hatch's handle have less.
const ROOF_AREA: f32 = 1.0;

/// How far under the body's highest point its roof is looked for, m.
const ROOF_REACH: f32 = 1.0;

/// The height of the body's roof, None when no mesh is as large as a body.
///
/// The body is the meshes that span most of the vehicle's width and a third of its length. Its
/// highest point is not the roof: an aerial in the body's mesh stood 0.4 m above it, and the
/// shaders, which keep the weather off what faces up more than 0.3 m under the roof, took the
/// whole roof for a floor - lit as cab, no rain nor snow on it. So the roof is as high as the
/// first `ROOF_AREA` from the top down. (The vehicle's size is taken without the shadow blob:
/// one wider than the vehicle left no mesh large enough to be its body.)
pub(super) fn body_roof(
    model: &Model,
    meshes: &[VehicleMesh],
    boxes: &[(Vec3, Vec3)],
) -> Option<f32> {
    let parts = || {
        meshes.iter().zip(boxes).filter(|(m, (lo, hi))| {
            let shadow = model.meshes.get(m.def_index).is_some_and(|d| d.is_shadow);
            !shadow && (hi.x > lo.x || hi.y > lo.y)
        })
    };
    let none = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    let (lo, hi) = parts().fold(none, |(a, b), (_, (lo, hi))| (a.min(*lo), b.max(*hi)));
    let size = hi - lo;
    let body = || {
        parts().filter(|(_, (lo, hi))| hi.x - lo.x >= size.x * 0.6 && hi.y - lo.y >= size.y * 0.33)
    };
    let top = body().map(|(_, (_, hi))| hi.z).reduce(f32::max)?;
    // the triangles near the top: how high each reaches, its area seen from above
    let mut tops: Vec<(f32, f32)> = Vec::new();
    for (m, _) in body().filter(|(_, (_, hi))| hi.z > top - ROOF_REACH) {
        let at = |i: u32| m.data.positions.get(i as usize).copied();
        for t in m.data.indices.chunks_exact(3) {
            let (Some(a), Some(b), Some(c)) = (at(t[0]), at(t[1]), at(t[2])) else {
                continue;
            };
            let z = a.z.max(b.z).max(c.z);
            if z > top - ROOF_REACH {
                tops.push((z, (b - a).cross(c - a).z.abs() * 0.5));
            }
        }
    }
    tops.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut area = 0.0;
    for (z, a) in tops {
        area += a;
        if area >= ROOF_AREA {
            return Some(z);
        }
    }
    Some(top)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box of a mesh: its eight corners and the triangles of its six sides, as plain as a
    /// low-poly body has them (no vertex but at the corners).
    fn block(def_index: usize, lo: [f32; 3], hi: [f32; 3]) -> VehicleMesh {
        let mut data = MeshData::default();
        for k in 0..8usize {
            let pick = |axis: usize| {
                if (k >> axis) & 1 == 0 {
                    lo[axis]
                } else {
                    hi[axis]
                }
            };
            data.positions.push(Vec3::new(pick(0), pick(1), pick(2)));
        }
        for q in [
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ] {
            data.indices.extend([q[0], q[1], q[2], q[0], q[2], q[3]]);
        }
        VehicleMesh {
            def_index,
            data,
            file: PathBuf::new(),
            stamp: 0,
            materials: Vec::new(),
            overrides: Vec::new(),
            pivot: Mat4::IDENTITY,
            viewpoint: 0,
            skin: Vec::new(),
            keep_winding: false,
        }
    }

    /// Two meshes as one, as packs export both mirrors.
    fn joined(mut a: VehicleMesh, b: VehicleMesh) -> VehicleMesh {
        let n = a.data.positions.len() as u32;
        a.data.positions.extend(b.data.positions);
        a.data.indices.extend(b.data.indices.iter().map(|i| i + n));
        a
    }

    fn mirrors(def_index: usize, y: [f32; 2]) -> VehicleMesh {
        joined(
            block(def_index, [-1.5, y[0], 1.8], [-1.0, y[1], 2.6]),
            block(def_index, [0.9, y[0], 1.8], [1.45, y[1], 2.6]),
        )
    }

    fn vehicle(bounding_box: [f32; 6], meshes: Vec<VehicleMesh>, shadow: &[usize]) -> VehicleType {
        let mut model = Model::default();
        model.meshes = (0..meshes.len())
            .map(|i| omsi_model::MeshDef {
                is_shadow: shadow.contains(&i),
                ..Default::default()
            })
            .collect();
        let mesh_boxes: Vec<(Vec3, Vec3)> = meshes
            .iter()
            .map(|m| {
                let p = &m.data.positions;
                (
                    p.iter().fold(Vec3::splat(f32::MAX), |a, p| a.min(*p)),
                    p.iter().fold(Vec3::splat(f32::MIN), |a, p| a.max(*p)),
                )
            })
            .collect();
        VehicleType {
            def: Vehicle {
                bounding_box: Some(bounding_box),
                body_ends: body_ends(&model, &meshes, &mesh_boxes),
                body_roof: body_roof(&model, &meshes, &mesh_boxes),
                ..Default::default()
            },
            model,
            model_dir: PathBuf::new(),
            program: Arc::new(Program::default()),
            meshes,
            lod_meshes: Vec::new(),
            paint_schemes: Vec::new(),
            texchanges: Vec::new(),
            wheel_meshes: Vec::new(),
            suspension_axles: Vec::new(),
            missing_packs: Vec::new(),
            mesh_bounds: Vec::new(),
            mesh_boxes,
        }
    }

    /// The rear and the front end of the box, and its bottom.
    fn ends(ty: &VehicleType) -> (f32, f32, f32) {
        let bb = ty.own_box().unwrap();
        (
            bb[4] - bb[1] * 0.5,
            bb[4] + bb[1] * 0.5,
            bb[5] - bb[2] * 0.5,
        )
    }

    fn assert_ends(ty: &VehicleType, want: (f32, f32, f32)) {
        let got = ends(ty);
        assert!(
            (got.0 - want.0).abs() < 1e-3
                && (got.1 - want.1).abs() < 1e-3
                && (got.2 - want.2).abs() < 1e-3,
            "{got:?}, not {want:?}"
        );
    }

    /// The 9.77 m box many packs copy: it ends at y -4.895 and 4.875.
    const COPIED: [f32; 6] = [2.425, 9.77, 2.85, 0.0, -0.01, 2.5];

    #[test]
    fn the_box_reaches_the_ends_of_a_longer_body() {
        let body = block(0, [-1.25, -6.3, 0.3], [1.25, 5.9, 3.3]);
        let ty = vehicle(COPIED, vec![body], &[]);
        assert_ends(&ty, (-6.3, 5.9, 0.5));
        assert_eq!(ty.own_box().unwrap()[0], 2.425, "the width stays");
    }

    #[test]
    fn mirrors_ahead_of_the_windscreen_do_not_stretch_the_box() {
        let body = || block(0, [-1.25, -6.3, 0.3], [1.25, 5.6, 3.3]);
        // both mirrors in one mesh, before and after the body in the model's order
        let apart = vehicle(COPIED, vec![mirrors(0, [5.3, 6.06]), body()], &[]);
        assert_ends(&apart, (-6.3, 5.6, 0.5));
        // the mirrors in the body's own mesh
        let one = vehicle(COPIED, vec![joined(body(), mirrors(0, [5.3, 6.06]))], &[]);
        assert_ends(&one, (-6.3, 5.6, 0.5));
        assert_eq!(one.model_box().unwrap().1.y, 6.06);
    }

    #[test]
    fn a_box_longer_than_the_body_comes_back_to_it() {
        // a 9 m bus with the copied box, its mirrors still within the box
        let body = block(0, [-1.2, -4.47, 0.3], [1.2, 4.51, 3.0]);
        let ty = vehicle(COPIED, vec![body, mirrors(1, [4.3, 4.69])], &[]);
        assert_ends(&ty, (-4.47, 4.51, 0.5));
    }

    #[test]
    fn an_aerial_does_not_raise_the_roof() {
        let body = || block(0, [-1.25, -5.8, 0.3], [1.25, 5.8, 3.1]);
        let aerial = || block(0, [-0.02, 5.0, 3.0], [0.02, 5.04, 3.53]);
        let roof = |meshes, shadow: &[usize]| vehicle(COPIED, meshes, shadow).roof_height();
        assert_eq!(roof(vec![joined(body(), aerial())], &[]), Some(3.1));
        // nor with a shadow blob wider than the vehicle, which has no part in its size
        let blob = block(1, [-2.8, -6.9, 0.0], [2.8, 6.9, 0.0]);
        let both = vec![joined(body(), aerial()), blob];
        assert_eq!(roof(both, &[1]), Some(3.1));
        // the fans on the roof are no body
        let fans = block(1, [-0.6, -4.0, 3.1], [0.6, 0.0, 3.4]);
        assert_eq!(roof(vec![body(), fans], &[]), Some(3.1));
        // no part as large as a body: the highest there is, and none at all: the box's top
        let plate = block(1, [-0.3, -5.8, 0.6], [0.3, -5.78, 0.7]);
        assert_eq!(roof(vec![mirrors(0, [5.3, 6.06]), plate], &[]), Some(2.6));
        assert_eq!(roof(Vec::new(), &[]), Some(2.5 + 2.85 * 0.5));
    }

    #[test]
    fn a_box_without_its_body_is_kept_and_none_runs_away() {
        // the body's pack is missing: a number plate is all there is in the middle
        let plate = block(0, [-0.3, 2.62, 0.6], [0.3, 2.64, 0.7]);
        assert_ends(&vehicle(COPIED, vec![plate], &[]), (-4.895, 4.875, 0.6));
        // nothing in the middle at all
        let wheels = vehicle(COPIED, vec![mirrors(0, [5.3, 6.06])], &[]);
        assert_ends(&wheels, (-4.895, 4.875, 1.075));
        // something far ahead (a beam of light): `OWN_BOX_REACH`; a shadow does not count
        let far = || block(0, [-0.5, 4.0, 0.6], [0.5, 30.0, 1.0]);
        assert_ends(&vehicle(COPIED, vec![far()], &[]), (-4.895, 7.875, 0.6));
        let body = block(1, [-1.2, -4.6, 0.3], [1.2, 5.5, 3.0]);
        let ty = vehicle(COPIED, vec![far(), body], &[0]);
        assert_ends(&ty, (-4.6, 5.5, 0.5));
    }
}
