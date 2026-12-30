//! A tool can cross a carton before either body appears in the active list.
//! Collect only the rows its swept geometry can reach, including on the first
//! commanded step. A fast move in one cell does not widen every other query.
use super::*;

/// A load faster than this, in m/s, has its own path swept.
const FAST: f32 = 2.;

/// The space a ride keeps free of the other loads. It allows for the fastest load that is not swept,
/// not for the fastest one in the scene, so a load on one line cannot change a ride on another.
pub(super) fn clearance(dt: f32) -> f32 {
    FAST * dt + 0.002
}

impl Factory {
    fn mark_sweep(&self, h: BodyKey, margin: f32, dt: f32, blocked: &mut Vec<Option<SurfaceKey>>) {
        let Some(body) = self.world.bodies.get(h) else {
            return;
        };
        if !body.enabled || body.is_fixed() {
            return;
        }
        let mut to = *body.next_position();
        let mut angle = 0.;
        if body.is_dynamic() {
            to = *body.position();
            to.translation += body.linear * dt;
            angle = (body.angular.length() * dt).min(2.);
        }
        if body.is_dynamic() && angle == 0. && to.translation == body.pose.translation {
            return;
        }

        for &key in body.colliders() {
            let tool = &self.world.colliders[key];
            let local = tool.local;
            let mut span = tool
                .shape()
                .compute_swept_aabb(tool.position(), &(to * local));
            // Add the sagitta of the largest arc between endpoint bounds.
            let rotation = 1. - body.rotation().dot(to.rotation).abs().min(1.);
            let radius = local.translation.length()
                + tool.shape().compute_local_aabb().half_extents().length();
            span.loosen(margin + radius * (rotation + angle));
            for (_, c) in self.surfaces_in(Some(h), &span) {
                let other = c.parent;
                if !c.interacts(tool) {
                    continue;
                }
                let b = &self.world.bodies[other];
                let id = b.key.0;
                if (!b.is_dynamic() && self.transport.get(id).is_none())
                    || !c.compute_aabb().intersects(&span)
                {
                    continue;
                }
                let i = registry::slot(id);
                if blocked.len() <= i {
                    blocked.resize(i + 1, None)
                }
                // A single moving obstacle may be a vertical stop. Multiple
                // simultaneous sweeps always need spatial contact.
                blocked[i] = Some(match blocked[i] {
                    Some(other) if other != key => SurfaceKey::invalid(),
                    _ => key,
                });
            }
        }
    }

    pub(super) fn ride_clearance(&mut self, dt: f32) -> (f32, bool) {
        let mut riders_only = true;
        let mut moves = std::mem::take(&mut self.transport.commanded);
        // The original entries also need their CCD margins cleared
        // after solving. Only the fast bodies appended here are scratch.
        let commanded = moves.len();
        let mut blocked = std::mem::take(&mut self.transport.blocked);
        blocked.clear();
        for (h, b) in self.active_bodies() {
            let riding = self.transport.get(b.key.0).is_some();
            riders_only &= riding;
            if b.is_dynamic() && (b.linear.length_squared() > FAST * FAST || b.angular.length_squared() > 0.04) {
                moves.push(h);
            }
        }
        let clearance = clearance(dt);
        for &h in &moves {
            self.mark_sweep(h, clearance + 9.81 * dt * dt, dt, &mut blocked);
        }
        moves.truncate(commanded);
        self.transport.commanded = moves;
        self.transport.blocked = blocked;
        (clearance, riders_only)
    }
}
