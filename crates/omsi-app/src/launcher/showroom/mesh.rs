//! (K-OMSI) The bus's meshes moved on the launcher's Meshes page: a click on the picture picks
//! the part of the bus under it, the page's sliders move and turn it, and Save keeps the moves
//! beside the model's cfg (`omsi_sim::vehicle::mesh_moves`, which does the picking too).

use super::*;
use omsi_sim::vehicle::mesh_moves::{self, MeshMove};
use serde_json::{Value, json};

/// The page's mesh editing: the camera of the last picture (a click is a ray through it),
/// the mesh chosen and what the last Save did (for the page to say in its own language).
#[derive(Default)]
pub(super) struct Edit {
    pub cam: Option<(Camera, u32, u32)>,
    mesh: Option<usize>,
    msg: Option<Value>,
}

/// The view-projection of the last picture, relative to its camera.
fn view_proj((cam, w, h): &(Camera, u32, u32)) -> glam::Mat4 {
    cam.view_proj(*w as f32 / (*h).max(1) as f32, cam.position)
}

impl Showroom {
    /// A request of the page: `pick` [u, v] (a click on the picture, 0..1 across and down),
    /// `select` (a mesh by its place), `set` [across, along, up, turn, tilt, roll] for the
    /// chosen mesh, `reset` (as the model has it), `save`, `drop` (none chosen).
    pub fn mesh_request(&mut self, req: &Value) {
        if !mesh_moves::allowed() {
            return;
        }
        let outside = self.view == PreviewView::Outside;
        let Some(v) = self.shown.as_mut().and_then(|s| s.vehicle.as_mut()) else {
            return;
        };
        let num = |x: &Value| x.as_f64().map(|f| f as f32);
        let pick = req.get("pick").and_then(Value::as_array);
        if let (Some(p), Some(c)) = (pick, self.edit.cam.as_ref()) {
            if let (Some(u), Some(w)) = (p.first().and_then(num), p.get(1).and_then(num)) {
                let (origin, dir) = mesh_moves::ray_through(view_proj(c), c.0.position, u, w);
                self.edit.mesh = mesh_moves::part_under(v, origin, dir, outside);
            }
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
        let set = req
            .get("set")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 6);
        let reset = req.get("reset").and_then(Value::as_bool) == Some(true);
        if set.is_some() || reset {
            let n: Vec<f32> = set.map_or(vec![0.0; 6], |a| {
                a.iter().map(|x| num(x).unwrap_or(0.0)).collect()
            });
            let m = MeshMove {
                shift: [n[0], n[1], n[2]],
                turn: [n[3], n[4], n[5]],
            };
            mesh_moves::set_move(v, i, m);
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

    /// What the page shows: whether meshes may be moved, the chosen mesh (its place, file,
    /// move and its box's corners on the picture), the moved ones and what Save did.
    pub fn mesh_state(&self) -> Value {
        let allowed = mesh_moves::allowed();
        let Some(v) = self.shown.as_ref().and_then(|s| s.vehicle.as_ref()) else {
            return json!({ "allowed": allowed });
        };
        let name = |i: usize| mesh_moves::mesh_name(&v.ty, i);
        let moved: Vec<Value> = (v.mesh_moves.iter().enumerate())
            .filter(|(_, m)| !m.is_none())
            .map(|(i, _)| json!([i, name(i)]))
            .collect();
        let chosen = self.edit.mesh.filter(|i| *i < v.ty.meshes.len()).map(|i| {
            let m = v.mesh_moves.get(i).copied().unwrap_or_default();
            let corners = match self.edit.cam.as_ref() {
                Some(c) => mesh_moves::box_on_picture(v, i, view_proj(c), c.0.position),
                None => Vec::new(),
            };
            let ([a, b, c], [d, e, f]) = (m.shift, m.turn);
            json!({ "index": i, "name": name(i), "move": [a, b, c, d, e, f], "box": corners })
        });
        json!({ "allowed": allowed, "mesh": chosen, "moved": moved, "msg": self.edit.msg })
    }
}
