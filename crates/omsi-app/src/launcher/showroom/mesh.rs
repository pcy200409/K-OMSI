//! (K-OMSI) The bus's meshes moved in the launcher's preview, as the developer tools' Meshes
//! page moves them in the game: a click on the picture picks the part of the bus under it,
//! the page's sliders move and turn it, and Save keeps the moves beside the model's cfg
//! (`omsi_sim::vehicle::mesh_moves`). The preview's three views - outside, a passenger's
//! seat, the driver's - are where the parts are seen from.

use super::*;
use omsi_sim::vehicle::mesh_moves::{self, MeshMove};
use serde_json::{Value, json};

/// The page's mesh editing: the camera of the last picture (a click is a ray through it),
/// the mesh chosen and what was done last.
#[derive(Default)]
pub(super) struct Edit {
    pub cam: Option<(Camera, u32, u32)>,
    mesh: Option<usize>,
    /// What the last Save did, for the page to say in its own language.
    msg: Option<Value>,
}

/// The ray through the point (`u`, `v`: 0..1 across and down) of a picture `w` x `h` drawn
/// from `cam`: where it starts and its direction.
fn ray(cam: &Camera, w: u32, h: u32, u: f32, v: f32) -> (DVec3, glam::Vec3) {
    let vp = cam.view_proj(w as f32 / h.max(1) as f32, cam.position);
    let p = vp.inverse() * glam::Vec4::new(u * 2.0 - 1.0, 1.0 - v * 2.0, 0.5, 1.0);
    (cam.position, (p.truncate() / p.w).normalize_or_zero())
}

/// Where a point is in the picture (0..1 across and down), None behind the camera.
fn on_picture(cam: &Camera, w: u32, h: u32, p: DVec3) -> Option<[f32; 2]> {
    let vp = cam.view_proj(w as f32 / h.max(1) as f32, cam.position);
    let c = vp * (p - cam.position).as_vec3().extend(1.0);
    (c.w > 0.05).then(|| [(c.x / c.w + 1.0) * 0.5, (1.0 - c.y / c.w) * 0.5])
}

impl Showroom {
    /// A request of the page's mesh controls: `pick` [u, v] (a click on the picture, 0..1
    /// across and down), `select` (a mesh by its place, from the list of the moved ones),
    /// `set` [across, along, up, turn, tilt, roll] for the chosen mesh, `reset` (as the model
    /// has it), `save`, `drop` (none chosen).
    pub fn mesh_request(&mut self, req: &Value) {
        if !mesh_moves::allowed() {
            return;
        }
        let outside = self.view == PreviewView::Outside;
        let Some(v) = self.shown.as_mut().and_then(|s| s.vehicle.as_mut()) else {
            return;
        };
        let num = |x: &Value| x.as_f64().map(|f| f as f32);
        if let (Some([u, w]), Some((cam, cw, ch))) = (
            req.get("pick")
                .and_then(Value::as_array)
                .and_then(|a| Some([num(a.first()?)?, num(a.get(1)?)?])),
            self.edit.cam,
        ) {
            let (origin, dir) = ray(&cam, cw, ch, u, w);
            self.edit.mesh = crate::player::part_under(v, origin, dir, outside);
        }
        if let Some(i) = req.get("select").and_then(Value::as_u64) {
            self.edit.mesh = Some(i as usize);
        }
        if req.get("drop").and_then(Value::as_bool) == Some(true) {
            self.edit.mesh = None;
        }
        let Some(i) = self.edit.mesh.filter(|i| *i < v.ty.meshes.len()) else {
            return;
        };
        let mut changed = false;
        if let Some(a) = req
            .get("set")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 6)
        {
            let n: Vec<f32> = a.iter().map(|x| num(x).unwrap_or(0.0)).collect();
            let m = MeshMove {
                shift: [n[0], n[1], n[2]],
                turn: [n[3], n[4], n[5]],
            };
            crate::devtools::set_move(v, i, m);
            changed = true;
        }
        if req.get("reset").and_then(Value::as_bool) == Some(true) {
            crate::devtools::set_move(v, i, MeshMove::default());
            changed = true;
        }
        if changed {
            v.refresh_visuals();
            self.dirty = true;
            self.idle = 0.0;
        }
        if req.get("save").and_then(Value::as_bool) == Some(true) {
            let n = v.mesh_moves.iter().filter(|m| !m.is_none()).count();
            self.edit.msg = Some(match mesh_moves::save(&v.ty, &v.mesh_moves) {
                Ok(path) => json!({ "saved": n, "path": path.display().to_string() }),
                Err(e) => json!({ "error": e.to_string() }),
            });
        }
    }

    /// What the page shows of the mesh editing: whether it may be used, the chosen mesh (its
    /// place, its file, its move, its box's corners on the picture), the moved ones (place
    /// and file) and what the last Save did.
    pub fn mesh_state(&self) -> Value {
        let Some(v) = self.shown.as_ref().and_then(|s| s.vehicle.as_ref()) else {
            return json!({ "allowed": mesh_moves::allowed() });
        };
        let moved: Vec<Value> = v
            .mesh_moves
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.is_none())
            .map(|(i, _)| json!([i, crate::devtools::mesh_name(&v.ty, i)]))
            .collect();
        let chosen = self.edit.mesh.filter(|i| *i < v.ty.meshes.len()).map(|i| {
            let m = v.mesh_moves.get(i).copied().unwrap_or_default();
            let corners: Vec<Option<[f32; 2]>> = match (self.edit.cam, v.ty.mesh_boxes.get(i)) {
                (Some((cam, w, h)), Some(&(lo, hi))) => {
                    let xf = v.mesh_local_transform(i);
                    (0..8)
                        .map(|k| {
                            let p = glam::Vec3::new(
                                if k & 1 == 0 { lo.x } else { hi.x },
                                if k & 2 == 0 { lo.y } else { hi.y },
                                if k & 4 == 0 { lo.z } else { hi.z },
                            );
                            on_picture(&cam, w, h, v.position + xf.transform_point3(p).as_dvec3())
                        })
                        .collect()
                }
                _ => Vec::new(),
            };
            json!({
                "index": i,
                "name": crate::devtools::mesh_name(&v.ty, i),
                "move": [m.shift[0], m.shift[1], m.shift[2], m.turn[0], m.turn[1], m.turn[2]],
                "box": corners,
            })
        });
        json!({ "allowed": mesh_moves::allowed(), "mesh": chosen, "moved": moved, "msg": self.edit.msg })
    }
}
