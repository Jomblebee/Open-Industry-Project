//! Turntables, flex conveyors and pallet dispensers command their decks or stock by
//! body. Build every body from the part's own links, then bind the controller to them.
use super::super::drop_empty;
use crate::contact_scene::{color, magazine_shape, turntable_radius};
use oip_part_geometry::flex_path::flex_stations;
use serde_json::{Value, json};

/// The hinges and zones of the flex controller.
const ZONES: usize = 16;
/// The default mass of `oip.pallet`, in kg.
const PALLET_MASS: f64 = 20.;

/// `row` can hold an earlier build of the same part. Only the floor stays.
pub(crate) fn build(
    row: &mut Value,
    kind: &str,
    geometry: &Value,
    params: &Value,
    part: &Value,
) -> Result<(), String> {
    clear(row)?;
    crate::project::rig::assemble(geometry, params, part, row)?;
    let device = row["parts"][0].as_object_mut().ok_or("Missing device")?;
    drop_empty(device);
    device["rig"]["kind"] = kind.into();
    if kind == "dispenser" {
        return dispenser(row, params);
    }
    device.insert("ops".into(), json!([]));
    // The controller moves these decks, so their speed is in the frame of the body.
    device.remove("movingDeck");
    device.remove("movingDecks");
    let decks = device["slots"].as_array().map_or(0, Vec::len);
    let plan = json!([1, null, null, null, null, null, null]);
    device.insert("deckPlan".into(), vec![plan; decks].into());
    if kind == "flex" {
        return flex(row, params, decks);
    }
    let mut motor = json!({"kind":kind});
    speed(&mut motor, params, "lane");
    for (field, key) in [
        ("command", "angleTag"),
        ("initial", "deckAngleDeg"),
        ("top", "rotationSpeedDeg"),
        ("enable", "enableTag"),
        ("done", "doneTag"),
    ] {
        motor[field] = params[key].clone();
    }
    row["parts"][0]["motor"] = motor;
    let radius = params["width"]
        .as_f64()
        .and_then(turntable_radius)
        .ok_or("Invalid turntable width")?;
    row["ends"] = json!([[radius, 0, 0, 1, 0], [-radius, 0, 0, -1, 0]]);
    Ok(())
}

fn clear(row: &mut Value) -> Result<(), String> {
    for list in ["poses", "layout"] {
        let list = &mut row[list];
        let list = if list.is_object() {
            &mut list["bodies"]
        } else {
            list
        };
        list.as_array_mut()
            .ok_or("Expected contact layout")?
            .truncate(1);
    }
    for key in ["decks", "facets"] {
        row["layout"][key] = json!([]);
    }
    row["cargo"]["solids"] = json!([[1, "floor"]]);
    row["cargo"]["grips"] = json!([]);
    row["ends"] = json!([]);
    let device = row["parts"][0].as_object_mut().ok_or("Missing device")?;
    for key in ["kind", "motor", "deckPlan", "rig"] {
        device.remove(key);
    }
    for key in ["bodies", "slots", "beams", "zones"] {
        device.insert(key.into(), json!([]));
    }
    Ok(())
}

fn speed(motor: &mut Value, params: &Value, tag: &str) {
    let fpm = params["fpmUnits"] == true;
    motor["fpm"] = fpm.into();
    motor["speed"] = params[if fpm { "speedFpm" } else { "speed" }].clone();
    motor[tag] = params[if fpm { "speedFpmTag" } else { "speedTag" }].clone();
}

fn flex(row: &mut Value, params: &Value, decks: usize) -> Result<(), String> {
    let device = &mut row["parts"][0];
    let points: Vec<[f64; 2]> = serde_json::from_value(params["points"].clone())
        .map_err(|_| "Invalid flex conveyor points")?;
    let mut motor = json!({"kind":"flex","speeds":vec![0; decks],"joints":{}});
    speed(&mut motor, params, "command");
    for (i, angle) in flex_stations(&points, ZONES).turns.into_iter().enumerate() {
        if !angle.is_finite() {
            return Err("Invalid flex conveyor path".into());
        }
        motor["joints"][format!("h{i}")] = angle.into();
    }
    for (field, key) in [
        ("run", "runTag"),
        ("release", "releaseTag"),
        ("full", "fullTag"),
        ("gap", "meterGap"),
        ("accumulate", "accumulate"),
    ] {
        motor[field] = params[key].clone();
    }
    device["motor"] = motor;
    Ok(())
}

fn dispenser(row: &mut Value, params: &Value) -> Result<(), String> {
    let device = &mut row["parts"][0];
    device["kind"] = "dispenser".into();
    // The controller places the pallets of this row. Any other row stays with the rig.
    let rows = device["rig"]["rows"].as_array_mut();
    let stock = rows.and_then(|rows| {
        let at = rows.iter().position(|r| r["name"] == "pos")?;
        Some(rows.remove(at))
    });
    let stock = stock.ok_or("Controller dispenser requires the pallet row pos")?;
    if device["rig"]["rows"].as_array().is_some_and(Vec::is_empty) {
        device["rig"]
            .as_object_mut()
            .ok_or("Missing rig")?
            .remove("rows");
    }
    let mut rest = stock["rest"]
        .as_array()
        .ok_or("Missing pallet position")?
        .clone();
    rest.extend(stock["quat"].as_array().into_iter().flatten().cloned());
    let count = stock["places"].as_array().map_or(0, Vec::len);
    device["rig"]["magazine"] = json!({"rest":rest,"count":count});
    let mut spec = json!({"product":"oip.pallet","kind":1,"caps":7,"friction":0.5});
    let mut refs = json!({});
    magazine_shape(&mut spec, &json!({"size":params["palletSize"]}), &mut refs)
        .ok_or("Invalid pallet size")?;
    spec["color"] = color(&params["palletColor"]).ok_or("Invalid pallet color")?;
    // Without a mass above zero a pallet has its usual one.
    let mass = params["mass"]
        .as_f64()
        .filter(|m| *m > 0.)
        .unwrap_or(PALLET_MASS);
    if !(mass as f32).is_finite() {
        return Err("Invalid pallet mass".into());
    }
    spec["mass"] = mass.into();
    row["cargo"]["dispensers"] = json!([{"id":"unit","pos":[0,0,0],"fwd":[1,0,0],"spec":spec}]);
    row["cargo"]["shapeRefs"] = refs;
    Ok(())
}
