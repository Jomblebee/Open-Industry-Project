//! The contact rows of the built-in parts, compiled from their sources. Every other
//! part starts from these rows, so nothing here may read the catalog.
use super::*;
use crate::contact_scene::{conveyor, magazine_shape};

const MARKER: &str = "OipNativePort";
/// The machines whose lanes run without general contact.
const LANES: [&str; 4] = [
    "oip.belt-conveyor",
    "oip.roller-conveyor",
    "oip.box-spawner",
    "oip.box",
];
const GROUND_FRICTION: f64 = 0.6;
const GROUND_HALF: f64 = 30.;
const FIELDS: [&str; 4] = ["parts", "cargo", "poses", "layout"];
const FLAT: [Option<f64>; 7] = [Some(0.), None, None, None, None, None, None];
/// The pose of the deck comes from its body.
const HINGED: [Option<f64>; 7] = [Some(1.), None, None, None, None, None, None];

fn words(values: &[f32]) -> Value {
    values.iter().map(|v| v.to_bits()).collect()
}

/// A fixed box collider at the origin. The conveyors write its size and pose.
fn solid(y: f32, friction: f32, half: [f32; 3]) -> Value {
    let mut data = [0.; 25];
    (data[1], data[6], data[9], data[18]) = (y, 1., friction, 1.);
    data[21..24].copy_from_slice(&half);
    json!({"pieces":1,"words":words(&data)})
}

/// The floor, which is the first body of every row.
fn ground(load_types: Map<String, Value>) -> Value {
    json!({"id":"","poses":[[0,-0.5,0,0,0,0,1]],"layout":{"bodies":[solid(-0.5, GROUND_FRICTION as f32, [GROUND_HALF as f32, 0.5, GROUND_HALF as f32])]},
        "cargo":{"restitution":0,"loadTypes":load_types}})
}

fn origin(id: &Value, params: Value) -> Value {
    json!({"id":"unit","type":"part","packageId":id,"position":[0,0,0],"rotationY":0,"params":params})
}

pub(crate) struct Catalog<'a> {
    packages: &'a [Value],
    first: [Value; 1],
}

impl<'a> Catalog<'a> {
    pub(crate) fn new(packages: &'a [Value]) -> Result<Self, String> {
        let mut loads: Map<String, Value> = Map::new();
        for pkg in packages {
            let (script, _) = script(pkg)?;
            let (Some(pallet), Some(id)) = (
                script["unit"]["pieces"]["pallet"].as_str(),
                pkg["id"].as_str(),
            ) else {
                continue;
            };
            if loads
                .get(pallet)
                .and_then(Value::as_str)
                .is_none_or(|old| id < old)
            {
                loads.insert(pallet.into(), id.into());
            }
        }
        Ok(Self {
            packages,
            first: [ground(loads)],
        })
    }

    /// Every contact row, and the recipes a guided lane starts from.
    pub(crate) fn binding(&self) -> Result<Value, String> {
        let mut contact = Vec::new();
        let mut recipes = Vec::new();
        for pkg in self.packages {
            let named = |e| format!("{}: {e}", pkg["id"]);
            let row = self.compile(pkg, json!({})).map_err(named)?;
            contact.push(self.row(pkg, &row).map_err(named)?);
            if LANES.iter().any(|id| pkg["id"] == *id) {
                recipes.push(lane(&row, pkg).ok_or_else(|| named("Invalid lane recipe".into()))?);
            }
        }
        Ok(
            json!({"recipes":recipes,"groundFriction":GROUND_FRICTION,"groundHalf":GROUND_HALF,"contact":contact}),
        )
    }

    fn row(&self, pkg: &Value, row: &Value) -> Result<Value, String> {
        let mut out = json!({"id":pkg["id"],"ends":row["ends"],"ports":{}});
        for key in FIELDS {
            out[key] = row[key].clone();
        }
        for field in row["tagFields"].as_array().into_iter().flatten() {
            let name = field["param"].as_str().ok_or("Missing tag parameter")?;
            // A tag that adds a component has no place of its own in the row.
            let Ok(mut marked) = self.compile(pkg, json!({name:MARKER})) else {
                continue;
            };
            let mut paths = Vec::new();
            for key in FIELDS {
                unmark(
                    &mut marked[key],
                    &row["defaults"][name],
                    &format!("/{key}"),
                    &mut paths,
                );
            }
            if !paths.is_empty() && FIELDS.iter().all(|key| marked[*key] == row[*key]) {
                out["ports"][name] = json!(paths);
            }
        }
        Ok(out)
    }

    fn compile(&self, pkg: &Value, params: Value) -> Result<Value, String> {
        let part = origin(&pkg["id"], params);
        let (mut script, interface) = script(pkg)?;
        let own_binding = script["controller"]["kind"]
            .as_str()
            .is_some_and(|kind| !matches!(kind, "button" | "camera" | "scanner" | "agv"));
        let fields = script.as_object_mut().ok_or("Missing declaration")?;
        let controller = if own_binding {
            fields.remove("controller")
        } else {
            None
        };
        let unit = fields.remove("unit").is_some_and(|unit| unit.is_object());
        let bed = script["drawing"].as_str().is_some_and(conveyor::draws);
        let mut own = pkg.clone();
        if controller.is_some() {
            // The dispenser's station places the pallets it holds.
            own.as_object_mut()
                .ok_or("Missing package")?
                .remove("holds");
        }
        if bed {
            // A stock deck takes its shape from its settings.
            own["geometry"]["conveys"] = false.into();
        }
        let mut row = compiled(&own, script, interface, "", &self.first)?;
        if row["productGeometry"].is_object() {
            configure(&mut row, &part)?;
            row["cargo"]["stock"][0]["local"] = Value::Null;
            return Ok(row);
        }
        if bed {
            return stock_bed(row, &part);
        }
        if unit {
            return self.unit(row, &part);
        }
        if let Some(controller) = controller {
            row["declaration"]["controller"] = controller;
            row["machine"] = true.into();
            row = machine_row(row, pkg, &part)?;
        } else {
            assemble(&mut row, &part)?;
        }
        settle(&mut row)?;
        Ok(row)
    }

    /// A load starts from one pallet and one case. Its settings place the rest.
    fn unit(&self, mut row: Value, part: &Value) -> Result<Value, String> {
        let geometry = row["geometry"].take();
        let declaration = row["declaration"].take();
        let params = resolve(&row, &declaration["params"], part)?;
        super::super::rig::assemble(&geometry, &params, part, &mut row)?;
        let device = row["parts"][0].as_object_mut().ok_or("Missing device")?;
        device.insert("kind".into(), "passive".into());
        device["rig"]["kind"] = "passive".into();
        drop_empty(device);
        let mut stock = Vec::new();
        for id in ["oip.pallet", "oip.box"] {
            let pkg = self.packages.iter().find(|p| p["id"] == id);
            let made = self.compile(pkg.ok_or("Missing load product")?, json!({}))?;
            let mut item = made["cargo"]["stock"][0].clone();
            item["spec"]["owned"] = true.into();
            stock.push(item);
            let list = row["layout"]["bodies"]
                .as_array_mut()
                .ok_or("Missing bodies")?;
            list.push(made["layout"]["bodies"][1].clone());
        }
        row["cargo"]["stock"] = stock.into();
        row["cargo"]["units"] = json!([{"id":"unit","filed":[],"product":row["id"]}]);
        configure(&mut row, part)?;
        // The products stand where the load places them.
        let poses = row["poses"].clone();
        let bodies = row["layout"]["bodies"]
            .as_array_mut()
            .ok_or("Missing bodies")?;
        for (body, pose) in bodies
            .iter_mut()
            .zip(poses.as_array().into_iter().flatten())
            .skip(1)
        {
            for i in 0..7 {
                let v = pose[i].as_f64().ok_or("Invalid product pose")? as f32;
                body["words"][i] = v.to_bits().into();
            }
        }
        Ok(row)
    }
}

/// One origin-relative lane row. The scene supplies the placement and the settings.
fn lane(row: &Value, pkg: &Value) -> Option<Value> {
    let mut spec = json!({"belts":[],"solids":[],"eyes":[],"spawners":[],"sinks":[]});
    let mut out = json!({"id":pkg["id"],"keys":[],"shapeRefs":{},"rotations":[]});
    let product = |spec: &Value| {
        json!({"id":"origin","x":0,"y":0,"z":0,"hx":spec["half"][0],"hy":spec["half"][1],
            "hz":spec["half"][2],"yaw":0,"product":spec["product"],"mass":spec["mass"],
            "friction":spec["friction"],"color":spec["color"]})
    };
    if let Some(feed) = row["cargo"]["feeds"].get(0) {
        let mut spawner = product(&feed["spec"]);
        spawner["runTag"] = feed["run"].clone();
        spawner["countTag"] = feed["count"].clone();
        for key in ["conveyor", "disabled", "periodSec", "keepSpacing", "rearm"] {
            spawner[key] = feed[key].clone();
        }
        let base = feed["offset"][1].as_f64()?;
        spawner["y"] = (base + spawner["hy"].as_f64()?).into();
        out["baseOffset"] = base.into();
        out["keys"] = json!([feed["spec"]["shape"]]);
        out["rotations"] = json!([[0, 0, 0, 1]]);
        spec["spawners"] = json!([spawner]);
    } else if let Some(stock) = row["cargo"]["stock"].get(0) {
        let mut case = product(&stock["spec"]);
        case["params"] = json!({});
        out["keys"] = json!([stock["spec"]["shape"]]);
        spec["authored"] = json!([case]);
    } else {
        let part = origin(&pkg["id"], json!({}));
        let beds = conveyor::resolve([(&part, row)])?;
        let mut belt = json!({"id":"origin","x":0,"y":-0.02,"z":0,"hy":0.02,"yaw":0,
            "drive":row["parts"][0]["drive"]});
        crate::guided_scene::deck(&mut belt, beds.get("unit")?, 0.)?;
        spec["belts"] = json!([belt]);
    }
    for key in out["keys"].as_array()?.clone() {
        let key = key.as_str()?;
        out["shapeRefs"][key] = row["cargo"]["shapeRefs"].get(key)?.clone();
    }
    out["spec"] = spec;
    Some(out)
}

fn script(pkg: &Value) -> Result<(Value, Option<String>), String> {
    crate::reload::compile(pkg["behavior"].as_str().ok_or("Missing OIP source")?)
}

fn configure(row: &mut Value, part: &Value) -> Result<(), String> {
    crate::contact_scene::configure(row, part, false).ok_or_else(|| "Unsupported settings".into())
}

/// Put the default back where the marker went, and list those places.
fn unmark(value: &mut Value, default: &Value, path: &str, paths: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, v) in map {
                let key = key.replace('~', "~0").replace('/', "~1");
                unmark(v, default, &format!("{path}/{key}"), paths);
            }
        }
        Value::Array(list) => {
            for (i, v) in list.iter_mut().enumerate() {
                unmark(v, default, &format!("{path}/{i}"), paths);
            }
        }
        Value::String(s) if s == MARKER => {
            *value = default.clone();
            paths.push(path.into());
        }
        _ => (),
    }
}

fn drop_empty(device: &mut Map<String, Value>) {
    for key in ["beams", "zones"] {
        if device[key].as_array().is_some_and(Vec::is_empty) {
            device.remove(key);
        }
    }
}

fn stock_bed(mut row: Value, part: &Value) -> Result<Value, String> {
    let declaration = row["declaration"].take();
    let params = resolve(&row, &declaration["params"], part)?;
    let ops = bind_ops(&row, &declaration, &params)?;
    install_device(&mut row, ops)?;
    for key in ["draw", "declaration", "conveyor"] {
        row.as_object_mut().ok_or("Missing row")?.remove(key);
    }
    let device = row["parts"][0].as_object_mut().ok_or("Missing device")?;
    drop_empty(device);
    device.insert("bodies".into(), json!([2]));
    device.insert("slots".into(), json!([[0]]));
    let mut deck = [0.; 49];
    // One prism of eight points. A path or a curve replaces it with its own pieces.
    (deck[6], deck[18], deck[20], deck[24]) = (1., 1., 3., 8.);
    let bodies = row["layout"]["bodies"]
        .as_array_mut()
        .ok_or("Missing bodies")?;
    bodies.push(json!({"pieces":1,"words":words(&deck)}));
    bodies.push(solid(0., 0., [0.; 3]));
    row["layout"]["decks"] = json!([[2, 0, 1]]);
    row["layout"]["facets"] = json!([[1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0]]);
    let poses = row["poses"].as_array_mut().ok_or("Missing poses")?;
    poses.push(json!([0, 0, 0, 0, 0, 0, 1]));
    let mut row = stock_conveyor(&row, part).ok_or("Invalid conveyor settings")?;
    let device = &mut row["parts"][0];
    if device.get("deckPlan").is_none() {
        let count = device["slots"].as_array().map_or(0, Vec::len);
        device["deckPlan"] = json!(vec![FLAT; count]);
    }
    Ok(row)
}

/// A stock conveyor on its own, with the settings of its part.
fn stock_conveyor(row: &Value, part: &Value) -> Option<Value> {
    let beds = conveyor::resolve([(part, row)])?;
    let mut made = conveyor::recipe(row, part, &beds)?;
    let bed = beds.get(part["id"].as_str()?)?;
    let poses = made["poses"].as_array_mut()?;
    for wall in &bed.placed {
        let ([x, y, z], [a, b, c, d]) = (wall.pos, wall.quat);
        poses.push(json!([x, y, z, a, b, c, d]));
    }
    (poses.len() == made["layout"]["bodies"].as_array()?.len()).then_some(made)
}

fn machine_row(mut row: Value, pkg: &Value, part: &Value) -> Result<Value, String> {
    let controller = &row["declaration"]["controller"]["kind"];
    let kind = controller
        .as_str()
        .ok_or("Missing controller kind")?
        .to_owned();
    let mut params = resolve(&row, &row["declaration"]["params"], part)?;
    match kind.as_str() {
        "boxFeed" | "palletFeed" => {
            row["parts"][0]["ops"] = json!([]);
            let (feed, refs) = feed(&params, kind == "palletFeed")?;
            row["cargo"]["feeds"] = json!([feed]);
            row["cargo"]["shapeRefs"] = refs;
            row["feedDefaults"] = params;
            assemble(&mut row, part)?;
        }
        "wrapper" => {
            let film = pkg["materials"].as_array().into_iter().flatten();
            let film = film
                .clone()
                .find(|m| m["id"] == "film")
                .ok_or("Missing film")?;
            row["cargo"]["wrappers"] = json!([{"id":"unit","color":film["color"],"height":0}]);
            assemble(&mut row, part)?;
        }
        "gantry" => assemble(&mut row, part)?,
        "robot" => {
            assemble(&mut row, part)?;
            let robot = row["parts"][0]["rig"]["robot"].as_object_mut();
            robot.ok_or("Missing robot")?.retain(|_, v| !v.is_null());
        }
        "turntable" | "flex" | "dispenser" => {
            let declaration = row["declaration"].take();
            controls::install(&mut row, &declaration, &mut params)?;
            station(&mut row, &kind, &params, part)?;
        }
        _ => return Err(format!("Unknown controller {kind}")),
    }
    Ok(row)
}

fn feed(params: &Value, pallet: bool) -> Result<(Value, Value), String> {
    let (mut spec, shape, rate, color, drop) = if pallet {
        (
            json!({"product":"oip.pallet","kind":1,"caps":7,"friction":0.5}),
            json!({"size":params["palletSize"]}),
            "palletsPerMinute",
            "palletColor",
            -0.2,
        )
    } else {
        (
            json!({"product":"oip.box","kind":0,"caps":0,"friction":0.5}),
            json!({"length":params["length"],"height":params["height"],"width":params["width"]}),
            "boxesPerMinute",
            "boxColor",
            -0.4,
        )
    };
    let mut refs = json!({});
    magazine_shape(&mut spec, &shape, &mut refs).ok_or("Invalid feed product")?;
    spec["mass"] = params["mass"].clone();
    spec["color"] = crate::contact_scene::color(&params[color]).ok_or("Invalid feed color")?;
    let floor = if pallet {
        0.
    } else {
        -spec["half"][1].as_f64().ok_or("Missing product height")?
    };
    let feed = json!({"id":"unit","pos":[0,0,0],"fwd":[1,0,0],"spec":spec,
        "run":params["runTag"],"count":params["countTag"],"conveyor":params["conveyorId"],
        "periodSec":60. / params[rate].as_f64().ok_or("Missing feed rate")?,
        "keepSpacing":params["keepSpacing"] == true,"rearm":pallet || params["release"] == "enable",
        "disabled":params["disable"],"offset":[0,drop,0],"yaw":0,"floor":floor});
    Ok((feed, refs))
}

/// These machines command their decks or stock by body, so they bind them here and
/// let the station fill in what its settings decide.
fn station(row: &mut Value, kind: &str, params: &Value, part: &Value) -> Result<(), String> {
    let geometry = row["geometry"].take();
    super::super::rig::assemble(&geometry, params, part, row)?;
    let device = row["parts"][0].as_object_mut().ok_or("Missing device")?;
    drop_empty(device);
    device["rig"]["kind"] = kind.into();
    if kind == "dispenser" {
        device.insert("kind".into(), kind.into());
        let rig = device["rig"].as_object_mut().ok_or("Missing rig")?;
        let rows = rig.remove("rows").ok_or("Missing pallet positions")?;
        let mut rest = rows[0]["rest"]
            .as_array()
            .ok_or("Missing pallet position")?
            .clone();
        rest.extend(rows[0]["quat"].as_array().into_iter().flatten().cloned());
        rig.insert("magazine".into(), json!({"rest":rest}));
        row["cargo"]["dispensers"] = json!([{"id":"unit","pos":[0,0,0],"fwd":[1,0,0],
            "spec":{"product":"oip.pallet","kind":1,"caps":7,"friction":0.5}}]);
    } else {
        device.insert("ops".into(), json!([]));
        device.remove("movingDecks");
        let count = device["slots"].as_array().map_or(0, Vec::len);
        device["deckPlan"] = json!(vec![HINGED; count]);
        let mut motor = json!({"kind":kind});
        if kind == "flex" {
            let joints = device["rig"]["joints"].as_array().ok_or("Missing joints")?;
            motor["speeds"] = json!(vec![0; count]);
            for name in joints.iter().filter_map(Value::as_str) {
                motor["joints"][name] = 0.into();
            }
        }
        device.insert("motor".into(), motor);
    }
    row["motionRig"] = geometry;
    configure(row, part)
}

/// Write the poses the way a placed part needs them, without the parts of a sum.
fn settle(row: &mut Value) -> Result<(), String> {
    let vector = |v: &Value| -> Result<[f64; 3], String> {
        serde_json::from_value(v.clone()).map_err(|_| "Invalid pose".into())
    };
    for pose in row["poses"].as_array_mut().into_iter().flatten() {
        if pose.is_object() {
            let q: [f64; 4] =
                serde_json::from_value(pose["rotation"].clone()).map_err(|_| "Invalid pose")?;
            let p = vector(&pose["origin"])?;
            let d = conveyor::rotate(q, vector(&pose["delta"])?);
            *pose = json!([
                p[0] + d[0],
                p[1] + d[1],
                p[2] + d[2],
                q[0],
                q[1],
                q[2],
                q[3]
            ]);
        }
    }
    let Some(device) = row["parts"][0].as_object_mut() else {
        return Ok(());
    };
    for beam in device
        .get_mut("beams")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(delta) = beam.as_object_mut().and_then(|b| b.remove("copyDelta")) {
            let (p, d) = (vector(&beam["origin"])?, vector(&delta)?);
            beam["origin"] = json!([p[0] + d[0], p[1] + d[1], p[2] + d[2]]);
        }
    }
    // A chain transfer commands its deck in world space.
    if device
        .get("ops")
        .is_some_and(|ops| ops[0]["kind"] == "transfer")
    {
        device.remove("movingDeck");
        device["deckPlan"] = json!([HINGED]);
    }
    Ok(())
}
