//! The wiper blades of a bus whose meshes are named in another language (openOMSI #4924,
//! #5066): `wycieraczkaL.o3d`, `Dvorn_schet_R.o3d`. Told by what moves them.

use super::{blade_ends, combined_blade_ends};
use glam::Vec3;
use omsi_sim::VehicleType;

/// Meshes of one wiper lie at most this far apart (m).
const TOUCHING: f32 = 0.15;
/// Of two meshes of one wiper that turn alike, one under this share of the other's length is
/// its arm.
const CLEARLY_SHORTER: f32 = 0.8;

/// A mesh the wiper variables turn: how often, and its ends in the mesh's and the bus's frame.
struct Turned {
    mesh: usize,
    turns: usize,
    ends: [Vec3; 2],
    placed: [Vec3; 2],
}

impl Turned {
    fn length(&self) -> f32 {
        self.ends[0].distance(self.ends[1])
    }
}

/// OMSI's `wiperpos…` variables turn the blades, their arms and the washer's water. The water
/// shows only while washing, and a blade carried by arms turns with them and against them, so
/// it has more turns than they, or is the longer where they turn alike.
pub(super) fn moved_blades(ty: &VehicleType) -> Vec<(usize, [Vec3; 2])> {
    let mut found = Vec::new();
    for (mesh, vm) in ty.meshes.iter().enumerate() {
        let Some(def) = ty.model.meshes.get(vm.def_index) else {
            continue;
        };
        let turns = def
            .animations
            .iter()
            .filter(|a| {
                a.variable
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("wiperpos")
            })
            .count();
        let water = def
            .visible_any
            .iter()
            .flatten()
            .any(|c| c.variable.to_ascii_lowercase().contains("wash"));
        if turns == 0 || water {
            continue;
        }
        let Some(data) = ty.mesh_data(mesh) else {
            continue;
        };
        // (the rubber's own line: a plain principal axis tilts towards a combined mesh's arm)
        let Some(ends) =
            combined_blade_ends(&data.positions).or_else(|| blade_ends(&data.positions))
        else {
            continue;
        };
        found.push(Turned {
            mesh,
            turns,
            ends,
            placed: ends.map(|e| vm.pivot.transform_point3(e)),
        });
    }
    without_arms(found)
        .into_iter()
        .map(|t| (t.mesh, t.ends))
        .collect()
}

/// Only what lies on each other is compared: the two wipers of a bus may be built each their
/// own way (the Citelis).
fn without_arms(mut found: Vec<Turned>) -> Vec<Turned> {
    // (a spoiler or a joint that moves with the blade is far shorter)
    let longest = found.iter().map(Turned::length).fold(0.0, f32::max);
    found.retain(|f| f.length() > longest * 0.5);
    let arms: Vec<bool> = found
        .iter()
        .map(|arm| {
            found.iter().any(|blade| {
                (blade.turns > arm.turns
                    || (blade.turns == arm.turns
                        && arm.length() < blade.length() * CLEARLY_SHORTER))
                    && segment_distance(arm.placed, blade.placed) < TOUCHING
            })
        })
        .collect();
    let mut arm = arms.into_iter();
    found.retain(|_| !arm.next().unwrap_or(false));
    found
}

/// The shortest distance between two segments.
fn segment_distance([a, b]: [Vec3; 2], [c, d]: [Vec3; 2]) -> f32 {
    let to = |p: Vec3, [a, b]: [Vec3; 2]| {
        let t = (p - a).dot(b - a) / a.distance_squared(b).max(1e-12);
        p.distance(a.lerp(b, t.clamp(0.0, 1.0)))
    };
    let ends = to(a, [c, d])
        .min(to(b, [c, d]))
        .min(to(c, [a, b]))
        .min(to(d, [a, b]));
    // (nearest away from all four ends: where their lines pass each other)
    let (u, v, w) = (b - a, d - c, c - a);
    let n = u.cross(v);
    let n2 = n.length_squared();
    let (s, t) = (w.cross(v).dot(n) / n2, w.cross(u).dot(n) / n2);
    if n2 > 1e-12 && (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
        return ends.min(w.dot(n).abs() / n2.sqrt());
    }
    ends
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (turns, length, where) of each mesh, lying across the bus -> the meshes kept.
    fn kept(meshes: &[(usize, f32, Vec3)]) -> Vec<usize> {
        let found = meshes
            .iter()
            .enumerate()
            .map(|(mesh, &(turns, length, at))| {
                let ends = [Vec3::X * (length * -0.5), Vec3::X * (length * 0.5)];
                Turned {
                    mesh,
                    turns,
                    ends,
                    placed: ends.map(|e| e + at),
                }
            })
            .collect();
        without_arms(found).iter().map(|t| t.mesh).collect()
    }

    #[test]
    fn the_shortest_distance_of_two_segments() {
        let x = [Vec3::ZERO, Vec3::X];
        let cases = [
            // crossing over the middle, beside an end, parallel, in one line
            ([Vec3::new(0.5, -1.0, 0.1), Vec3::new(0.5, 1.0, 0.1)], 0.1),
            ([Vec3::new(1.3, -1.0, 0.0), Vec3::new(1.3, 1.0, 0.0)], 0.3),
            ([Vec3::new(0.2, 0.2, 0.0), Vec3::new(3.0, 0.2, 0.0)], 0.2),
            ([Vec3::new(1.5, 0.0, 0.0), Vec3::new(3.0, 0.0, 0.0)], 0.5),
        ];
        for (other, want) in cases {
            assert!(
                (segment_distance(x, other) - want).abs() < 1e-5,
                "{other:?}"
            );
            assert!(
                (segment_distance(other, x) - want).abs() < 1e-5,
                "{other:?}"
            );
        }
    }

    #[test]
    fn a_wipers_arms_and_small_parts_are_not_its_blade() {
        let (left, right) = (Vec3::new(-0.6, 5.0, 1.0), Vec3::new(0.6, 5.0, 1.0));
        let near = Vec3::Y * 0.05;
        // one mesh a side
        assert_eq!(kept(&[(1, 0.8, left), (1, 0.87, right)]), [0, 1]);
        // two arms carry the blade, which turns against them too
        assert_eq!(
            kept(&[(1, 0.74, left), (1, 0.74, left), (2, 0.76, left + near)]),
            [2]
        );
        // a spoiler on the blade
        assert_eq!(kept(&[(1, 0.62, left), (1, 0.17, left + near)]), [0]);
        // each side built its own way: the Citelis
        let citelis = [
            (1, 0.78, left),
            (2, 1.01, left + near),
            (1, 0.63, right),
            (1, 1.07, right + near),
        ];
        assert_eq!(kept(&citelis), [1, 3]);
        assert!(kept(&[]).is_empty());
    }
}
