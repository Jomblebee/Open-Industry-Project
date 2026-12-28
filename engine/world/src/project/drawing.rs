//! Bind a compiled OIP drawing to its placement and give both physics
//! solvers the same collision meshes. Decorative drawings require no VM.
use serde_json::{Value, json};
use oip_part_geometry::flex_path::flex_stations;
use oip_part_geometry::guard_walls::GUARD_COLLISION_THICKNESS;
use std::collections::HashSet;

type Vec3 = [f64; 3];

#[derive(Clone)]
pub(crate) struct Solid {
    pub center: Vec3,
    pub half: Vec3,
    pub points: Vec<Vec3>,
    pub friction: f64,
    /// The side of the bed a drawn guard stands on.
    pub side: Option<i32>,
}

fn opacity(value: &Value) -> f64 {
    let s = value.as_str().unwrap_or_default().trim_start_matches('#');
    if s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        f64::from(u8::from_str_radix(&s[6..], 16).unwrap()) / 255.
    } else {
        1.
    }
}

fn points(draw: &Value, meshes: &[Value], params: &Value) -> Result<Vec<Vec<f64>>, String> {
    let mut state = vec![0.; 3];
    let registers: Vec<f64> = serde_json::from_value(draw["registers"].clone())
        .map_err(|_| "Missing drawing registers")?;
    state.extend(registers);
    for binding in draw["bindings"]
        .as_array()
        .ok_or("Missing drawing bindings")?
    {
        let name = binding["key"].as_str().ok_or("Missing drawing key")?;
        let Some(value) = params.get(name) else {
            continue;
        };
        let at = binding["slot"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| n.checked_add(3))
            .ok_or("Invalid drawing slot")?;
        if let Some(sections) = binding["turns"].as_u64() {
            let sections = sections as usize;
            let slots = at.checked_add(sections).and_then(|end| state.get_mut(at..end));
            let slots = slots.ok_or("Invalid drawing slot")?;
            let path = value.as_array().ok_or("Invalid drawing path")?;
            // A row without two numbers is not a point of the path.
            let path: Vec<[f64; 2]> =
                path.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?])).collect();
            slots.copy_from_slice(&flex_stations(&path, sections).turns);
            continue;
        }
        let slot = state.get_mut(at).ok_or("Invalid drawing slot")?;
        *slot = if let Some(options) = binding["options"].as_array() {
            options
                .iter()
                .position(|v| v == value)
                .map_or(-1., |i| i as f64)
        } else if binding["opacity"] == true {
            opacity(value)
        } else if let Some(flag) = value.as_bool() {
            f64::from(flag)
        } else {
            value
                .as_f64()
                .ok_or_else(|| format!("Invalid drawing parameter {name}"))?
        };
    }
    let words = |name: &str| {
        serde_json::from_value::<Vec<u32>>(draw[name].clone())
            .map_err(|_| format!("Invalid drawing {name}"))
    };
    let flags: Vec<_> = meshes
        .iter()
        .map(|mesh| {
            u32::from(mesh["instanced"] == true) | u32::from(mesh["omitEmpty"] == true) << 1
        })
        .collect();
    oip_drawing::positions(&mut state, &words("code")?, &words("commands")?, &flags)
}

pub(crate) fn solids(draw: &Value, params: &Value) -> Result<Vec<Solid>, String> {
    if draw == false {
        return Ok(Vec::new());
    }
    let meshes = draw["meshes"].as_array().ok_or("Expected drawing meshes")?;
    if !meshes.iter().any(|m| m["collision"].is_string()) {
        return Ok(Vec::new());
    }
    let mut hulls = Vec::new();
    let mut boxes = Vec::new();
    let positions = points(draw, meshes, params)?;
    for (mesh, vertices) in meshes.iter().zip(positions) {
        if vertices.is_empty() {
            continue;
        }
        let hull = match mesh["collision"].as_str() {
            Some("box") => false,
            Some("hull") => true,
            _ => continue,
        };
        let side = match mesh["sideGuard"].as_str() {
            Some("left") => Some(-1),
            Some("right") => Some(1),
            _ => None,
        };
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut seen = HashSet::new();
        let mut points = Vec::new();
        for p in vertices.as_chunks::<3>().0 {
            let point = [p[0], p[1], p[2]];
            for j in 0..3 {
                lo[j] = lo[j].min(p[j]);
                hi[j] = hi[j].max(p[j]);
            }
            if hull && points.len() <= 256 {
                let key = point.map(|x| {
                    let v = (x * 1e6 + 0.5).floor();
                    if v == 0. { 0 } else { v.to_bits() }
                });
                if seen.insert(key) {
                    points.push(point);
                }
            }
        }
        let friction = mesh["friction"]
            .as_f64()
            .unwrap_or(if hull { 0.5 } else { 0. });
        if hull {
            if points.len() < 4 {
                continue;
            }
            // The SDK bounds large hulls by the eight corners of their box.
            if points.len() > 256 {
                points.clear();
                for x in [lo[0], hi[0]] {
                    for y in [lo[1], hi[1]] {
                        for z in [lo[2], hi[2]] {
                            points.push([x, y, z]);
                        }
                    }
                }
            }
            hulls.push(Solid {
                center: [0.; 3],
                half: [0.; 3],
                points,
                friction,
                side: None,
            });
        } else {
            let mut center: Vec3 = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.);
            let mut half: Vec3 = std::array::from_fn(|i| (hi[i] - lo[i]) / 2.);
            // A guard is drawn as a thin sheet. Its collider grows outwards.
            if let Some(side) = side {
                let hz = half[2].max(GUARD_COLLISION_THICKNESS / 2.);
                center[2] += f64::from(side) * (hz - half[2]);
                half[2] = hz;
            }
            boxes.push(Solid {
                center,
                half,
                points,
                friction: if side.is_some() { 0. } else { friction },
                side,
            });
        }
    }
    hulls.extend(boxes);
    Ok(hulls)
}

pub(super) fn assemble(row: &mut Value, params: &Value) -> Result<(), String> {
    let shapes = solids(&row["draw"], params)?;
    place(row, shapes, 1)
}

/// Add the drawn solids after the first `kept` bodies of the row.
pub(crate) fn place(row: &mut Value, shapes: Vec<Solid>, kept: usize) -> Result<(), String> {
    let Value::Array(mut poses) = row["poses"].take() else {
        return Err("Missing placements".into());
    };
    poses.truncate(kept);
    let bodies = row["layout"]["bodies"]
        .as_array_mut()
        .ok_or("Missing layout bodies")?;
    bodies.truncate(kept);
    let mut labels: Vec<_> = (2..=kept).map(|id| json!([id, "unit"])).collect();
    for s in shapes {
        let [x, y, z] = s.center;
        let [hx, hy, hz] = s.half;
        let kind = if s.points.is_empty() { 0. } else { 3. };
        let body = [
            x,
            y,
            z,
            0.,
            0.,
            0.,
            1.,
            0.,
            0.,
            s.friction,
            0.,
            0.,
            0.,
            0.,
            0.,
            0.,
            0.,
            0.,
            1.,
            0.,
            kind,
            hx,
            hy,
            hz,
            s.points.len() as f64,
        ];
        let mut words = Vec::with_capacity(25 + 3 * s.points.len());
        for v in body.into_iter().chain(s.points.into_iter().flatten()) {
            let word = v as f32;
            if !word.is_finite() {
                return Err("Invalid drawing collider".into());
            }
            words.push(word.to_bits());
        }
        bodies.push(json!({"pieces":1,"words":words}));
        poses.push(json!([x, y, z, 0, 0, 0, 1]));
        labels.push(json!([bodies.len(), "unit"]));
    }
    labels.push(json!([1, "floor"]));
    row["poses"] = Value::Array(poses);
    row["cargo"]["solids"] = Value::Array(labels);
    Ok(())
}

pub(crate) fn obstacles(row: &Value, part: &Value, out: &mut Vec<Value>) -> Option<()> {
    let params = super::oip::resolve(row, &row["device"]["params"], part).ok()?;
    let yaw = part["rotationY"].as_f64()?;
    let place = crate::contact_scene::Placement::new(part)?;
    for shape in solids(&row["draw"], &params).ok()? {
        let mut p = place.point(shape.center);
        let mut half = shape.half;
        if !shape.points.is_empty() {
            let hull =
                oip_guided_layout::host::hull(shape.points.as_flattened(), p[0], p[1], p[2], yaw);
            half.copy_from_slice(hull.get(..3)?);
            p.copy_from_slice(hull.get(3..6)?);
        }
        out.push(json!({"id":part["id"],"x":p[0],"y":p[1],"z":p[2],
            "hx":half[0],"hy":half[1],"hz":half[2],"yaw":yaw,"friction":shape.friction}));
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_solid_follows_the_bends_of_a_flexible_path() {
        let source = r#"oip Bend {
            param length: number = 8;
            param points: numberList = [[8, 0]] { arity: 2, handle: { kind: "flexPath", lengthParam: "length", sections: 8 } };
            passive;
            draw {
                let t = hingeTurns(points);
                let turned = t[0] + t[1] + t[2] + t[3] + t[4] + t[5] + t[6] + t[7];
                mesh m { collision: "box" };
                box m(vec3(0.2, 0.2, 0.2), vec3(turned, 0.5, 0));
            }
        }"#;
        let draw = crate::reload::compile(source).unwrap().0["draw"].take();
        let at = |points: Value| {
            let solids = solids(&draw, &json!({"length":8,"points":points})).unwrap();
            assert_eq!(solids.len(), 1);
            solids[0].center[0]
        };
        assert!(at(json!([[8, 0]])).abs() < 1e-9);
        // The chord of the last of eight sections of a quarter circle points
        // 90 - 90/16 degrees off the start.
        let arc = |side: f64| -> Value {
            let turn = |i: i32| (f64::from(i) * 5.625).to_radians();
            (1..=16).map(|i| json!([4. * turn(i).sin(), side * 4. * (1. - turn(i).cos())])).collect()
        };
        for side in [1., -1.] {
            let turned = at(arc(side));
            assert!((turned + side * 84.375_f64.to_radians()).abs() < 0.03, "{turned}");
        }
    }
}
