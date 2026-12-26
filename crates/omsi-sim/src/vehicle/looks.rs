//! A vehicle shown as its variables have it at once, without a tick: the replay (#902) lends
//! the bus the variables it recorded, and its doors, wheels, needles and lamps go with them.

use super::*;

/// What one body shows: its meshes' places and materials, its lamps.
struct BodyLooks {
    transforms: Vec<Mat4>,
    props: Vec<MeshProps>,
    lamps: Vec<f32>,
}

/// A vehicle's looks before [`VehicleInstance::look_of_vars`], one for each of its bodies.
pub struct Looks(Vec<BodyLooks>);

/// One body's things as its variables have them.
fn body_of_vars(
    ty: &VehicleType,
    animators: &[MeshAnimator],
    plan: &PropsPlan,
    vars: &[f32],
    now: (&mut Vec<Mat4>, &mut Vec<MeshProps>, &mut Vec<f32>),
) -> BodyLooks {
    let (transforms, props, lamps) = now;
    let mut meshes: Vec<Mat4> = animators.iter().map(|a| a.settled(vars)).collect();
    crate::anim::apply_parents(animators, &mut meshes);
    let mut shown = Vec::new();
    plan.apply(vars, &mut shown);
    // (the dirt is the bus's of now: it is no variable of the scripts')
    for &(i, slot, _) in &plan.dirt {
        let was = props.get(i).and_then(|p| p.slot_alpha.get(slot)).copied();
        let is = shown.get_mut(i).and_then(|p| p.slot_alpha.get_mut(slot));
        if let (Some(was), Some(is)) = (was, is) {
            *is = was;
        }
    }
    let lights = ty.model.meshes.iter().flat_map(|m| &m.light_enh_2);
    let lit = lights
        .zip(&plan.lights)
        .map(|(l, src)| {
            let factor = if l.factor > 0.0 { l.factor } else { 1.0 };
            let v = (src.value(vars, 0.0) * factor).clamp(0.0, 2.0);
            if v.is_finite() { v } else { 0.0 }
        })
        .collect();
    BodyLooks {
        transforms: std::mem::replace(transforms, meshes),
        props: std::mem::replace(props, shown),
        lamps: std::mem::replace(lamps, lit),
    }
}

impl VehicleInstance {
    /// Puts the doors, wheels, needles, materials and lamps where the variables have them now;
    /// [`VehicleInstance::looks_back`] undoes it. A train's car that runs its own scripts
    /// stays as it is.
    pub fn look_of_vars(&mut self) -> Looks {
        let mut kept = vec![body_of_vars(
            &self.ty,
            &self.animators,
            &self.props_plan,
            &self.state.vars,
            (
                &mut self.mesh_transforms,
                &mut self.mesh_props,
                &mut self.light_fade,
            ),
        )];
        self.seat_wheels();
        for t in self.trailers.iter_mut().filter(|t| t.run.is_none()) {
            kept.push(body_of_vars(
                &t.ty,
                &t.animators,
                &t.props_plan,
                &self.state.vars,
                (&mut t.mesh_transforms, &mut t.mesh_props, &mut t.light_fade),
            ));
        }
        Looks(kept)
    }

    pub fn looks_back(&mut self, looks: Looks) {
        let mut kept = looks.0.into_iter();
        if let Some(b) = kept.next() {
            self.mesh_transforms = b.transforms;
            self.mesh_props = b.props;
            self.light_fade = b.lamps;
        }
        let trailers = self.trailers.iter_mut().filter(|t| t.run.is_none());
        for (t, b) in trailers.zip(kept) {
            t.mesh_transforms = b.transforms;
            t.mesh_props = b.props;
            t.light_fade = b.lamps;
        }
    }
}
