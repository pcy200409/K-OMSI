//! (K-OMSI) A vehicle's meshes moved and turned without a 3D program: the developer tools'
//! Meshes page moves a mesh of the player's bus while it drives and keeps what was done in a
//! file beside the model's cfg (`<model>.cfg.moves`), which every bus of that model reads
//! when it is placed. The `.o3d` files and the cfg stay as they are: taking the file away
//! puts the meshes back.
//!
//! The file is the cfg's kind of text, a block a mesh:
//!
//! ```text
//! [mesh_move]
//! 123                    the mesh's place among the cfg's [mesh] blocks, from 0
//! cockpit\ibis.o3d       its file, as the cfg names it
//! 0.05                   across (m, the bus's right)
//! -0.1                   along (m, forward)
//! 0                      up (m)
//! 15                     turn about the up axis (degrees, to the left)
//! 0                      tilt about the across axis (degrees, the front up)
//! 0                      roll about the along axis (degrees, the right side down)
//! ```
//!
//! A mesh turns about the middle of its own box, and a mesh animated from it (`[newanim]`
//! with `anim_parent`) goes along.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use glam::{DVec3, Mat4, Vec3, Vec4};

use super::{VehicleInstance, VehicleType};

static ALLOWED: AtomicBool = AtomicBool::new(true);

/// Whether moved meshes are shown and may be moved: not in a multiplayer session, where every
/// player is to see the buses as their models have them (the game sets it every frame).
pub fn set_allowed(on: bool) {
    ALLOWED.store(on, Ordering::Relaxed);
}

pub fn allowed() -> bool {
    ALLOWED.load(Ordering::Relaxed)
}

/// How one mesh is moved: `shift` across, along and up (m), `turn` about the up, across and
/// along axes (degrees).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeshMove {
    pub shift: [f32; 3],
    pub turn: [f32; 3],
}

impl MeshMove {
    /// Whether it leaves the mesh where the model has it.
    pub fn is_none(&self) -> bool {
        self.shift.iter().chain(&self.turn).all(|v| v.abs() < 1e-6)
    }

    /// The move as a transform of the vehicle's frame, turning about `centre`.
    pub fn matrix(&self, centre: Vec3) -> Mat4 {
        let [yaw, tilt, roll] = self.turn.map(f32::to_radians);
        let rot =
            Mat4::from_rotation_z(yaw) * Mat4::from_rotation_x(tilt) * Mat4::from_rotation_y(roll);
        Mat4::from_translation(centre + Vec3::from(self.shift))
            * rot
            * Mat4::from_translation(-centre)
    }
}

/// One block of the file: the mesh's place in the cfg, its file and the move.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveEntry {
    pub def_index: usize,
    pub file: String,
    pub moved: MeshMove,
}

/// The file the moves of the model `model` (its cfg) are kept in.
pub fn moves_path(model: &Path) -> PathBuf {
    let mut s = model.as_os_str().to_os_string();
    s.push(".moves");
    PathBuf::from(s)
}

/// The model cfg a vehicle type was read from (None without a `[model]`).
pub fn model_path(ty: &VehicleType) -> Option<PathBuf> {
    let rel = ty.def.model.as_ref()?;
    Some(omsi_cfg::resolve_path(ty.def.dir(), rel))
}

/// The blocks of a moves file; what is not a whole block is passed over.
pub fn parse(text: &str) -> Vec<MoveEntry> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut out = Vec::new();
    let mut k = 0;
    while k < lines.len() {
        if !lines[k].eq_ignore_ascii_case("[mesh_move]") {
            k += 1;
            continue;
        }
        let field = |j: usize| lines.get(k + j).copied().unwrap_or("");
        let num = |j: usize| field(j).replace(',', ".").parse::<f32>().ok();
        let values: Vec<f32> = (3..9).filter_map(num).collect();
        if let (Ok(def_index), false, 6) =
            (field(1).parse::<usize>(), field(2).is_empty(), values.len())
        {
            out.push(MoveEntry {
                def_index,
                file: field(2).to_string(),
                moved: MeshMove {
                    shift: [values[0], values[1], values[2]],
                    turn: [values[3], values[4], values[5]],
                },
            });
            k += 9;
        } else {
            k += 1;
        }
    }
    out
}

/// A number as the file writes it: to the millimetre and the hundredth of a degree, no
/// trailing zeros.
fn number(v: f32) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// The text of a moves file for `entries` (the model's cfg named `model_name`).
pub fn text(model_name: &str, entries: &[MoveEntry]) -> String {
    let mut out = format!(
        "K-OMSI: the meshes of {model_name} moved in the developer tools (Ctrl+Shift+D, Meshes).\r\n\
         Each block: the mesh's place among the cfg's [mesh] blocks (from 0), its file, across, along, up (m),\r\n\
         turn, tilt, roll (degrees). Delete this file to put the meshes back where the model has them.\r\n"
    );
    for e in entries.iter().filter(|e| !e.moved.is_none()) {
        out.push_str("\r\n[mesh_move]\r\n");
        out.push_str(&format!("{}\r\n{}\r\n", e.def_index, e.file));
        for v in e.moved.shift.iter().chain(&e.moved.turn) {
            out.push_str(&number(*v));
            out.push_str("\r\n");
        }
    }
    out
}

/// The moves of a type's meshes, parallel to `ty.meshes` (empty when none is moved). A block
/// names its mesh by its place in the cfg and its file: when the cfg has changed since and
/// another file stands there, the first mesh of that file is taken.
pub fn for_type(ty: &VehicleType) -> Vec<MeshMove> {
    let Some(path) = model_path(ty).map(|m| moves_path(&m)) else {
        return Vec::new();
    };
    let Ok(text) = omsi_cfg::vfs::read_text(&path) else {
        return Vec::new();
    };
    let entries = parse(&text);
    let mut out = vec![MeshMove::default(); ty.meshes.len()];
    for e in &entries {
        match mesh_of(ty, e) {
            Some(i) => out[i] = e.moved,
            None => log::warn!(
                "{}: no mesh {} ({}) in the model",
                path.display(),
                e.def_index,
                e.file
            ),
        }
    }
    if out.iter().all(MeshMove::is_none) {
        return Vec::new();
    }
    log::info!(
        "{}: {} meshes moved",
        path.display(),
        out.iter().filter(|m| !m.is_none()).count()
    );
    out
}

/// The mesh (its place in `ty.meshes`) a block names.
fn mesh_of(ty: &VehicleType, e: &MoveEntry) -> Option<usize> {
    let same = |d: usize| {
        ty.model
            .meshes
            .get(d)
            .is_some_and(|m| m.file.trim().eq_ignore_ascii_case(e.file.trim()))
    };
    let at = |d: usize| ty.meshes.iter().position(|m| m.def_index == d);
    if same(e.def_index) {
        if let Some(i) = at(e.def_index) {
            return Some(i);
        }
    }
    ty.meshes.iter().position(|m| same(m.def_index))
}

/// The blocks for the moves of `moves` (parallel to `ty.meshes`).
pub fn entries(ty: &VehicleType, moves: &[MeshMove]) -> Vec<MoveEntry> {
    moves
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.is_none())
        .filter_map(|(i, m)| {
            let vm = ty.meshes.get(i)?;
            let file = ty.model.meshes.get(vm.def_index)?.file.clone();
            Some(MoveEntry {
                def_index: vm.def_index,
                file,
                moved: *m,
            })
        })
        .collect()
}

/// Write the moves of `moves` beside the type's model cfg (the file taken away when nothing
/// is moved). Returns the file.
pub fn save(ty: &VehicleType, moves: &[MeshMove]) -> std::io::Result<PathBuf> {
    let model = model_path(ty).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "the vehicle has no [model]")
    })?;
    let path = moves_path(&model);
    let entries = entries(ty, moves);
    if entries.is_empty() {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        return Ok(path);
    }
    let name = model
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::fs::write(&path, text(&name, &entries))?;
    Ok(path)
}

/// The moves put onto the meshes' transforms (before the parents are applied: what is
/// animated from a moved mesh goes along). `boxes`: the meshes' own boxes, whose middle a
/// mesh turns about.
pub fn apply(moves: &[MeshMove], boxes: &[(Vec3, Vec3)], transforms: &mut [Mat4]) {
    if moves.is_empty() || !allowed() {
        return;
    }
    for (i, m) in moves.iter().enumerate() {
        if m.is_none() {
            continue;
        }
        let Some(t) = transforms.get_mut(i) else {
            break;
        };
        let centre = boxes
            .get(i)
            .map_or(Vec3::ZERO, |(lo, hi)| (*lo + *hi) * 0.5);
        *t = m.matrix(t.transform_point3(centre)) * *t;
    }
}

/// A mesh as a list names it: its file as the model's cfg has it.
pub fn mesh_name(ty: &VehicleType, i: usize) -> &str {
    ty.meshes
        .get(i)
        .and_then(|m| ty.model.meshes.get(m.def_index))
        .map_or("", |m| m.file.as_str())
}

/// Mesh `i` of the vehicle moved by `m`.
pub fn set_move(v: &mut VehicleInstance, i: usize, m: MeshMove) {
    let n = v.ty.meshes.len();
    if i >= n {
        return;
    }
    if v.mesh_moves.len() < n {
        v.mesh_moves.resize(n, MeshMove::default());
    }
    v.mesh_moves[i] = m;
}

/// Whether a mesh of `viewpoint` is drawn from outside (`outside`) or from the cab.
fn drawn_in_view(viewpoint: i32, outside: bool) -> bool {
    viewpoint == 0 || viewpoint & if outside { 1 } else { 2 } != 0
}

/// The mesh of the vehicle a ray (`origin`, world; `dir`) meets first, whatever it is - a
/// switch, a panel, a wall, a window: its place in `ty.meshes`. Shadow meshes, meshes the
/// view does not draw (`outside`: seen from outside) and slots a script has faded out are
/// passed by.
pub fn part_under(v: &VehicleInstance, origin: DVec3, dir: Vec3, outside: bool) -> Option<usize> {
    let o = (origin - v.position).as_vec3();
    let dir = dir.normalize_or_zero();
    let ty = &v.ty;
    let mut nearest: Option<(usize, f32)> = None;
    for (i, vm) in ty.meshes.iter().enumerate() {
        let def = &ty.model.meshes[vm.def_index];
        let Some(p) = v.mesh_props.get(i).filter(|p| p.visible) else {
            continue;
        };
        if def.is_shadow || !drawn_in_view(def.viewpoint, outside) {
            continue;
        }
        let xf = v.mesh_local_transform(i);
        // (a sphere round the mesh passes most of them by)
        if let Some(&(c, r)) = ty.mesh_bounds.get(i).filter(|b| b.1 > 0.0) {
            let scale = xf
                .x_axis
                .truncate()
                .length()
                .max(xf.y_axis.truncate().length())
                .max(xf.z_axis.truncate().length());
            if !omsi_geometry::ray_near_sphere(o, dir, xf.transform_point3(c), r * scale + 0.01) {
                continue;
            }
        }
        let shown = |slot: usize| p.slot_alpha.get(slot).is_none_or(|&a| a > 0.01);
        let tris: Vec<u32> = vm
            .data
            .ranges
            .iter()
            .filter(|r| shown(r.2 as usize))
            .flat_map(|r| (r.0..r.0 + r.1).step_by(3))
            .collect();
        if let Some(t) =
            omsi_geometry::ray_triangles(o, dir, &vm.data, &xf, &tris).filter(|&t| t > 0.0)
        {
            if nearest.is_none_or(|(_, n)| t < n) {
                nearest = Some((i, t));
            }
        }
    }
    nearest.map(|(i, _)| i)
}

/// The ray through the point (`u`, `v`: 0..1 across and down) of a picture drawn with the
/// view-projection `vp` from `eye` (`vp` relative to it): where it starts and its direction.
pub fn ray_through(vp: Mat4, eye: DVec3, u: f32, v: f32) -> (DVec3, Vec3) {
    let p = vp.inverse() * Vec4::new(u * 2.0 - 1.0, 1.0 - v * 2.0, 0.5, 1.0);
    (eye, (p.truncate() / p.w).normalize_or_zero())
}

/// The corners of mesh `i`'s own box where its transform puts it, on a picture drawn with
/// `vp` from `eye` (0..1 across and down; None behind the camera).
pub fn box_on_picture(
    v: &VehicleInstance,
    i: usize,
    vp: Mat4,
    eye: DVec3,
) -> Vec<Option<[f32; 2]>> {
    let Some(&(lo, hi)) = v.ty.mesh_boxes.get(i) else {
        return Vec::new();
    };
    let xf = v.mesh_local_transform(i);
    (0..8)
        .map(|k| {
            let p = Vec3::new(
                if k & 1 == 0 { lo.x } else { hi.x },
                if k & 2 == 0 { lo.y } else { hi.y },
                if k & 4 == 0 { lo.z } else { hi.z },
            );
            let world = v.position + xf.transform_point3(p).as_dvec3();
            let c = vp * (world - eye).as_vec3().extend(1.0);
            (c.w > 0.05).then(|| [(c.x / c.w + 1.0) * 0.5, (1.0 - c.y / c.w) * 0.5])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moves_file_reads_back_what_was_written() {
        let entries = vec![
            MoveEntry {
                def_index: 12,
                file: "cockpit\\ibis.o3d".into(),
                moved: MeshMove {
                    shift: [0.05, -0.1, 0.0],
                    turn: [15.0, 0.0, -2.5],
                },
            },
            MoveEntry {
                def_index: 40,
                file: "glass.o3d".into(),
                moved: MeshMove::default(),
            },
        ];
        let back = parse(&text("model.cfg", &entries));
        assert_eq!(
            back,
            vec![entries[0].clone()],
            "an unmoved mesh is not written"
        );
    }

    #[test]
    fn half_a_block_and_other_lines_are_passed_over() {
        let t = "note\n[mesh_move]\n3\na.o3d\n1\n2\n\n[mesh_move]\n4\nb.o3d\n0,5\n0\n0\n90\n0\n0\n";
        let e = parse(t);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].def_index, 4);
        assert_eq!(e[0].moved.shift, [0.5, 0.0, 0.0]);
    }

    #[test]
    fn a_mesh_turns_about_its_middle_and_moves_by_the_shift() {
        let m = MeshMove {
            shift: [0.0, 1.0, 0.0],
            turn: [90.0, 0.0, 0.0],
        };
        let centre = Vec3::new(1.0, 0.0, 0.0);
        let x = m.matrix(centre);
        assert!(
            x.transform_point3(centre)
                .abs_diff_eq(Vec3::new(1.0, 1.0, 0.0), 1e-5)
        );
        // a point ahead of the middle turns to its left (+x is the right, +y forward)
        assert!(
            x.transform_point3(centre + Vec3::Y)
                .abs_diff_eq(Vec3::new(0.0, 1.0, 0.0), 1e-5)
        );
    }

    #[test]
    fn apply_leaves_the_unmoved_meshes() {
        let moves = vec![
            MeshMove::default(),
            MeshMove {
                shift: [0.0, 0.0, 2.0],
                turn: [0.0; 3],
            },
        ];
        let boxes = vec![(Vec3::ZERO, Vec3::ONE); 2];
        let mut t = vec![Mat4::IDENTITY; 2];
        apply(&moves, &boxes, &mut t);
        assert_eq!(t[0], Mat4::IDENTITY);
        assert!(
            t[1].transform_point3(Vec3::ZERO)
                .abs_diff_eq(Vec3::new(0.0, 0.0, 2.0), 1e-5)
        );
    }
}
