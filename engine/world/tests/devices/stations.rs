//! Turntables, flex conveyors and pallet dispensers with edited links.
//! Expected positions are in metres, from the part's own dimensions.
use crate::CATALOG;
use oip_world::{World, compile_project};
use serde_json::{Value, json};

const STATIONS: [&str; 3] = ["flex-conveyor", "turntable-conveyor", "pallet-dispenser"];

fn project(folder: &str) -> Value {
    let catalog = serde_json::from_slice::<Value>(CATALOG).unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/parts")
        .join(folder);
    let mut pkg: Value =
        serde_json::from_slice(&std::fs::read(path.join("rig.json")).unwrap()).unwrap();
    pkg["id"] = "acme.station".into();
    pkg["behavior"] = std::fs::read_to_string(path.join("behavior.oips"))
        .unwrap()
        .into();
    json!({"packages":[pkg],"scene":{"version":catalog["binding"]["scene"]["version"],"parts":[
        {"type":"part","id":"m","position":[0,1,0],"packageId":"acme.station","rotationY":0,"params":{}}]}})
}

fn links(p: &mut Value) -> &mut Vec<Value> {
    p["packages"][0]["geometry"]["links"]
        .as_array_mut()
        .unwrap()
}

fn carton(p: &mut Value, position: [f64; 3]) {
    p["scene"]["parts"].as_array_mut().unwrap().push(
        json!({"type":"part","id":"carton","position":position,"rotationY":0,"packageId":"oip.box","params":{}}),
    );
}

fn run(p: &Value, steps: usize) -> World {
    let plan = compile_project(CATALOG, p, 60).unwrap();
    let mut world = World::from_plan(plan).unwrap();
    for _ in 0..steps {
        world.step().unwrap();
    }
    world
}

fn positions(world: &World) -> Vec<[f64; 3]> {
    let at = |pose: &[f32]| std::array::from_fn(|i| f64::from(pose[i]));
    world.motion().map(|(_, pose)| at(&pose[..])).collect()
}

fn near(actual: [f64; 3], expected: [f64; 3], tolerance: f64) {
    for (a, e) in actual.iter().zip(expected) {
        assert!(
            (a - e).abs() < tolerance,
            "{actual:?}, expected {expected:?}"
        );
    }
}

#[test]
fn a_shelf_added_to_a_station_carries_a_carton() {
    for folder in STATIONS {
        let mut p = project(folder);
        links(&mut p).insert(
            0,
            json!({"name":"shelf","shape":{"kind":"box","size":[1,0.1,1]},"offset":[0,0.5,3]}),
        );
        // The shelf top is 1.55 m up. A 0.4 m carton rests with its center 0.2 m above it.
        carton(&mut p, [0., 1.8, 3.]);
        let world = run(&p, 120);
        near(positions(&world)[0], [0., 1.75, 3.], 0.002);
    }
}

#[test]
fn a_flex_conveyor_without_its_entry_sensor_still_conveys() {
    let mut p = project("flex-conveyor");
    links(&mut p).retain(|l| l["name"] != "e0");
    p["scene"]["parts"][0]["params"] = json!({"points":[[3,0],[6,0]],"fpmUnits":false,"speed":0.5});
    carton(&mut p, [0.5, 1.2, 0.]);
    let mut world = run(&p, 120);
    let start = positions(&world)[0];
    for _ in 0..240 {
        world.step().unwrap();
    }
    // 4 s at 0.5 m/s.
    near(positions(&world)[0], [start[0] + 2., 1.2, 0.], 0.01);
}

#[test]
fn a_magazine_on_a_station_holds_its_stock() {
    for folder in STATIONS {
        let mut p = project(folder);
        links(&mut p).push(
            json!({"name":"mag","shape":{"kind":"frame"},"offset":[1,3,0],
            "grip":{"zone":{"size":[0.18,0.09,0.12]}},
            "array":{"copies":2,"step":[0,0.42,0],"posable":true},
            "magazine":{"part":"oip.box","out":"down","travel":0.44,"startsFull":true}}),
        );
        let found = positions(&run(&p, 90));
        for height in [4., 4.42] {
            assert!(
                found.iter().any(|at| (at[0] - 1.).abs() < 1e-5
                    && (at[1] - height).abs() < 1e-5
                    && at[2].abs() < 1e-5),
                "{folder}: {found:?}"
            );
        }
    }
}

#[test]
fn a_dispenser_stacks_its_pallets_on_a_turned_or_longer_row() {
    for edit in [
        json!({}),
        json!({"rotation":[0,std::f64::consts::FRAC_PI_2,0]}),
        json!({"array":{"copies":12,"step":[0,0.135,0],"posable":true}}),
    ] {
        let mut p = project("pallet-dispenser");
        p["scene"]["parts"][0]["params"] = json!({"autoFeed":true,"stock":6});
        let row = links(&mut p)
            .iter_mut()
            .find(|l| l["name"] == "pos")
            .unwrap();
        for (key, value) in edit.as_object().unwrap() {
            row[key] = value.clone();
        }
        // The forks hold the lowest pallet 0.25 m above the part. A pallet is 0.135 m tall.
        let found = positions(&run(&p, 3));
        assert_eq!(found.len(), 6, "{edit}");
        for (i, at) in found.into_iter().enumerate() {
            near(at, [0., 1.25 + 0.0675 + 0.135 * i as f64, 0.], 0.002);
        }
    }
}

#[test]
fn a_hidden_magazine_is_empty_and_a_turned_one_turns_its_stock() {
    let magazine = |extra: Value, params: Value| {
        let mut p = project("flex-conveyor");
        p["packages"][0]["geometry"]["joints"] = json!([]);
        let mut link = json!({"name":"mag","shape":{"kind":"frame"},"offset":[0,0.22,0],
            "grip":{"zone":{"size":[0.18,0.09,0.12]}},"array":{"copies":2,"step":[0,0.42,0],"posable":true},
            "magazine":{"part":"oip.box","travel":0.44,"startsFull":true}});
        for (key, value) in extra.as_object().unwrap() {
            link[key] = value.clone();
        }
        let geo = json!({"kind":"rig","joints":[],"links":[link]});
        p["packages"][0] = json!({"id":"acme.station","name":"Shaft","geometry":geo,"behavior":
            "oip Shaft { param on: bool = true; param turn: number = 1.5707963267948966; passive; }"});
        p["scene"]["parts"][0]["params"] = params;
        run(&p, 90)
    };
    assert_eq!(
        magazine(json!({"showParam":"on"}), json!({"on":true})).products(),
        2
    );
    assert_eq!(
        magazine(json!({"showParam":"on"}), json!({"on":false})).products(),
        0
    );
    let world = magazine(
        json!({"rotationParams":[{"axis":1,"param":"turn"}]}),
        json!({}),
    );
    let half = std::f64::consts::FRAC_1_SQRT_2;
    for (_, pose) in world.motion() {
        assert!((f64::from(pose[4]).abs() - half).abs() < 1e-5, "{pose:?}");
        assert!((f64::from(pose[6]).abs() - half).abs() < 1e-5, "{pose:?}");
    }
}

#[test]
fn a_spawner_with_unusable_product_values_makes_its_usual_product() {
    let mut p = project("box-spawner");
    p["scene"]["parts"][0]["params"] =
        json!({"boxColor":"red","mass":0,"length":0,"boxesPerMinute":60});
    let world = run(&p, 240);
    // The usual carton is 0.6 x 0.4 x 0.4 m, so it rests 0.2 m up.
    assert!(
        positions(&world)
            .iter()
            .any(|at| (at[1] - 0.2).abs() < 0.01)
    );
}

#[test]
fn a_layout_that_never_worked_names_what_to_change() {
    let magazine = json!({"name":"mag","shape":{"kind":"frame"},"offset":[0,1,0],
        "grip":{"zone":{"size":[0.18,0.09,0.12]}},"array":{"copies":2,"step":[0,0.42,0],"posable":true},
        "magazine":{"part":"oip.box","travel":0.44,"startsFull":true}});
    let refused = |p: &Value, expected: &str| {
        let error = compile_project(CATALOG, p, 60).unwrap_err();
        assert!(error.contains(expected), "{error}");
    };
    let mut p = project("gantry");
    links(&mut p).push(
        json!({"name":"bed","shape":{"kind":"box","size":[2,0.05,0.6]},"offset":[0,0.2,0],"conveys":true}),
    );
    p["packages"][0]["conveyor"] = json!({"surface":"belt","speedParam":"speed"});
    refused(&p, "Use a separate part for the conveyor");
    let mut p = project("turntable-conveyor");
    links(&mut p).push(magazine.clone());
    p["packages"][0]["geometry"]["joints"].as_array_mut().unwrap().push(
        json!({"name":"up","type":"prismatic","parent":"leg0","link":"mag","axis":[0,1,0],"min":0,"max":1}),
    );
    links(&mut p).last_mut().unwrap()["parent"] = "leg0".into();
    refused(&p, "Make the magazine a child of the moving link");
    let mut p = project("turntable-conveyor");
    links(&mut p).push(magazine);
    links(&mut p).last_mut().unwrap()["aim"] = json!({"target":"deck"});
    refused(&p, "cannot aim");
}
