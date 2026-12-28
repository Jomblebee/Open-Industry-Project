//! The pose a machine holds while the line is stopped, and a stopped machine that a
//! person operates. Each machine is built and stepped alone, by the code a run uses.
use crate::{World, contact_scene::transfer_layout, project};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const HZ: u32 = 60;
const MAX_STEPS: usize = 300;
/// A joint may dwell this long and move again.
const STILL_STEPS: usize = 30;
/// Below this a joint, in rad or m, counts as still.
const STILL: f64 = 1e-4;

#[derive(Clone, Default, PartialEq)]
struct Pose {
    joints: Map<String, Value>,
    sub_poses: Map<String, Value>,
    lamps: Map<String, Value>,
}

fn moved(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => fields_moved(a, b),
        (Value::Array(a), Value::Array(b)) => {
            a.len() != b.len() || a.iter().zip(b).any(|(a, b)| moved(a, b))
        }
        _ => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() >= STILL,
            _ => a != b,
        },
    }
}

fn fields_moved(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    a.len() != b.len() || a.iter().any(|(k, v)| b.get(k).is_none_or(|w| moved(v, w)))
}

impl Pose {
    fn of(world: &World) -> Self {
        let Some(frame) = world.parts.first().map(|part| &part.frame) else {
            return Self::default();
        };
        let copy = |fields: &crate::frame::Fields| {
            let rows = fields.iter().map(|(k, v)| (k.clone(), v.clone()));
            rows.collect()
        };
        Self {
            joints: copy(&frame.joints),
            sub_poses: copy(&frame.sub_poses),
            lamps: copy(&frame.lamps),
        }
    }

    fn differs(&self, other: &Self) -> bool {
        fields_moved(&self.joints, &other.joints)
            || fields_moved(&self.sub_poses, &other.sub_poses)
            || self.lamps != other.lamps
    }

    fn into_value(self) -> Value {
        if self == Self::default() {
            return Value::Null;
        }
        json!({"joints":self.joints,"subPoses":self.sub_poses,"lamps":self.lamps})
    }
}

/// Step until nothing moves. A joint that turns forever has no resting pose and is left out.
fn settle(world: &mut World) -> Result<Pose, String> {
    let mut last = Pose::default();
    let mut before = Pose::default();
    let mut still = 0;
    for _ in 0..MAX_STEPS {
        world.step()?;
        before = std::mem::replace(&mut last, Pose::of(world));
        still = if last.differs(&before) { 0 } else { still + 1 };
        if still >= STILL_STEPS {
            return Ok(last);
        }
    }
    last.joints
        .retain(|name, at| before.joints.get(name).is_some_and(|v| !moved(v, at)));
    last.sub_poses
        .retain(|_, pose| pose["instances"].is_array());
    last.lamps.clear();
    Ok(last)
}

struct Used {
    world: World,
    rest: Pose,
    at: Pose,
}

#[derive(Default)]
pub struct Rest {
    templates: Vec<Value>,
    signatures: HashMap<String, Value>,
    used: HashMap<String, Used>,
}

impl Rest {
    /// `rest` gives a pose for each asked machine, or null where the engine cannot build it.
    /// `use` presses and steps one machine, and `end` forgets it.
    pub fn command(&mut self, msg: &Value, catalog: &[u8]) -> Result<Value, String> {
        self.define(msg, catalog)?;
        let mut poses = Vec::new();
        for ask in msg["ask"].as_array().into_iter().flatten() {
            let pose = self.open(ask).and_then(|mut world| settle(&mut world));
            poses.push(match pose {
                Ok(pose) => json!({"pose":pose.into_value()}),
                Err(reason) => json!({"reason":reason}),
            });
        }
        let mut reply = json!({"type":"rest","seq":msg["seq"],"poses":poses});
        for id in msg["end"].as_array().into_iter().flatten() {
            self.used.remove(id.as_str().unwrap_or_default());
        }
        let mut used = Vec::new();
        for ask in msg["use"].as_array().into_iter().flatten() {
            used.push(self.operate(ask)?);
        }
        reply["used"] = used.into();
        Ok(reply)
    }

    fn define(&mut self, msg: &Value, catalog: &[u8]) -> Result<(), String> {
        if self.templates.is_empty() {
            let mut plan: Value = serde_json::from_slice(catalog).map_err(|e| e.to_string())?;
            let rows = plan["binding"]["catalog"]["contact"].take();
            let Value::Array(rows) = rows else {
                return Err("Missing contact catalog".into());
            };
            self.templates = rows;
        }
        for pkg in msg["packages"].as_array().into_iter().flatten() {
            let id = pkg["id"].as_str().ok_or("Missing package id")?;
            self.signatures
                .insert(id.to_owned(), pkg["signature"].clone());
        }
        for pkg in msg["sources"].as_array().into_iter().flatten() {
            let id = pkg["id"].as_str().ok_or("Missing package id")?;
            // A part the engine cannot build has no pose. The others still do.
            let signature = self.signatures.get(id);
            let row = project::bind_package(&self.templates, pkg, signature);
            if let Ok(Some(row)) = row {
                project::install_packages(&mut self.templates, vec![row]);
            }
        }
        Ok(())
    }

    fn open(&self, ask: &Value) -> Result<World, String> {
        let mut parts = vec![ask["part"].clone()];
        // Nothing the machine is filed under is here.
        parts.extend(ask["near"].as_array().into_iter().flatten().cloned());
        for part in &mut parts {
            part.as_object_mut().ok_or("Invalid part")?.remove("parent");
        }
        let mut seen = HashSet::new();
        let packages: Vec<_> = parts
            .iter()
            .filter_map(|part| part["packageId"].as_str())
            .filter(|id| seen.insert(*id))
            .map(|id| json!({"id":id,"signature":self.signatures.get(id)}))
            .collect();
        let scene = json!({"packages":packages,"parts":parts});
        let (plan, _) = transfer_layout(&self.templates, &scene, HZ, &HashSet::new())
            .ok_or("The engine cannot build this machine alone")?;
        World::from_plan(plan)
    }

    fn operate(&mut self, ask: &Value) -> Result<Value, String> {
        let id = ask["part"]["id"].as_str().ok_or("Missing part id")?;
        if !self.used.contains_key(id) {
            let Ok(mut world) = self.open(ask) else {
                return Ok(Value::Null);
            };
            let rest = settle(&mut world)?;
            let at = rest.clone();
            self.used.insert(id.to_owned(), Used { world, rest, at });
        }
        let Used { world, rest, at } = self.used.get_mut(id).ok_or("Missing part")?;
        for _ in 0..ask["presses"].as_u64().unwrap_or(0) {
            world.control(&json!({"type":"usePart","partId":id}))?;
            world.step()?;
        }
        let before = at.clone();
        for _ in 0..ask["steps"].as_u64().unwrap_or(0).min(60) {
            world.step()?;
        }
        *at = Pose::of(world);
        Ok(
            json!({"id":id,"moving":at.differs(&before),"atRest":!at.differs(rest),
            "pose":at.clone().into_value()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CATALOG: &[u8] = include_bytes!("../web/catalog.json");

    fn ask(rest: &mut Rest, id: &str, params: Value) -> Value {
        let catalog: Value = serde_json::from_slice(CATALOG).unwrap();
        let rows = catalog["binding"]["catalog"]["contact"].as_array().unwrap();
        let signature = rows.iter().find(|r| r["id"] == id).unwrap()["signature"].clone();
        let part = json!({"id":"m","type":"part","packageId":id,"position":[3,1,0],"rotationY":0,"params":params});
        let packages = json!([{"id":id,"signature":signature}]);
        let msg = json!({"type":"rest","seq":7,"packages":packages,"ask":[{"part":part}],
            "use":[{"part":part,"presses":1,"steps":60}]});
        rest.command(&msg, CATALOG).unwrap()
    }

    #[test]
    fn a_blade_stands_where_its_setting_puts_it_and_a_press_drives_it_to_the_other_end() {
        for (active, at, pressed) in [(true, 0.09, 0.), (false, 0., 0.09)] {
            let reply = ask(
                &mut Rest::default(),
                "oip.blade-stop",
                json!({"active":active}),
            );
            assert_eq!(reply["seq"], 7);
            let rest = reply["poses"][0]["pose"]["joints"]["raise"]
                .as_f64()
                .unwrap();
            assert!((rest - at).abs() < 1e-3, "{rest}");
            let used = &reply["used"][0];
            let raise = used["pose"]["joints"]["raise"].as_f64().unwrap();
            assert!((raise - pressed).abs() < 1e-3, "{raise}");
            assert_eq!(used["atRest"], false);
        }
    }

    #[test]
    fn a_machine_that_cannot_be_built_has_a_reason_and_no_pose() {
        let part =
            json!({"id":"x","packageId":"none","position":[0,0,0],"rotationY":0,"params":{}});
        let reply = Rest::default()
            .command(&json!({"type":"rest","ask":[{"part":part}]}), CATALOG)
            .unwrap();
        assert!(reply["poses"][0]["reason"].is_string());
    }
}
