use super::*;
use crate::contact_scene::edit::tests::{CATALOG, authored};

const HZ: usize = 60;
/// A box settles this close to the height that geometry gives.
const REST: f64 = 0.005;

fn part(name: &str, id: &str, position: [f64; 3], params: Value) -> Value {
    json!({"type":"part","id":id,"packageId":format!("oip.{name}"),"position":position,
        "rotationY":0,"params":params})
}

fn belt(id: &str, position: [f64; 3], run: f64) -> Value {
    part(
        "belt-conveyor",
        id,
        position,
        json!({"segments":[[run,0]],"speed":1}),
    )
}

/// A pusher away from the line, so that the general solver runs it from the start.
fn pusher() -> Value {
    part("diverter", "push", [0., 0.6, 20.], json!({}))
}

struct Run {
    world: World,
    edits: Option<SceneEdits>,
    authored: Value,
    scene: Value,
}

impl Run {
    fn new(parts: Value) -> Self {
        let (scene, plan) = authored(parts);
        Self::compiled(scene, plan)
    }

    fn compiled(scene: Value, mut plan: Value) -> Self {
        let edits = SceneEdits::new(&mut plan, &scene);
        let world = World::from_plan(plan).unwrap();
        Self {
            world,
            edits,
            authored: scene.clone(),
            scene,
        }
    }

    fn seconds(&mut self, seconds: f64) {
        for _ in 0..(seconds * HZ as f64).round() as usize {
            self.world.step().unwrap();
        }
    }

    fn update(&mut self, parts: Value) {
        self.scene["parts"] = parts;
        self.apply(json!({"type":"update","scene":self.scene}));
    }

    fn set(&mut self, row: usize, part: &Value) {
        self.scene["parts"][row] = part.clone();
        self.apply(json!({"type":"updatePatch","changes":[[row, part]]}));
    }

    fn apply(&mut self, edit: Value) {
        let Self {
            world,
            edits,
            authored,
            ..
        } = self;
        assert!(crate::review::apply_input(world, edits, &edit, authored, CATALOG).unwrap());
    }

    fn at(&self, id: &str) -> [f64; 3] {
        let boxes = &self.world.cargo.boxes;
        let item = boxes.iter().find(|b| b.spec.part_id.as_deref() == Some(id));
        let pose = item.unwrap().pose;
        [0, 1, 2].map(|i| f64::from(pose[i]))
    }
}

#[test]
fn a_moved_belt_carries_at_its_new_height_and_leaves_its_neighbour_alone() {
    let mut low = belt("low", [0., 0.8, 3.], 8.);
    let parts = json!([
        belt("high", [0., 0.8, 0.], 8.),
        low,
        part("box", "a", [1., 1.1, 0.], json!({})),
        part("box", "b", [1., 1.1, 3.], json!({})),
        pusher()
    ]);
    let mut control = Run::new(parts.clone());
    let mut run = Run::new(parts);
    control.seconds(1.5);
    run.seconds(1.5);
    let before = run.at("b");
    low["position"] = json!([0, 0.5, 3]);
    run.set(1, &low);
    // The motor does not start again from rest.
    assert_eq!(run.world.parts[1].frame.values["speed"], 1.);
    for _ in 0..2 * HZ {
        run.seconds(1. / HZ as f64);
        control.seconds(1. / HZ as f64);
        assert_eq!(run.at("a"), control.at("a"));
    }
    let lowered = run.at("b");
    assert!(
        (lowered[1] - (before[1] - 0.3)).abs() < REST,
        "{before:?} {lowered:?}"
    );
    run.seconds(1.);
    assert!((run.at("b")[0] - lowered[0] - 1.).abs() < 0.01);
}

#[test]
fn a_deleted_belt_drops_its_product_and_an_added_one_joins_the_line() {
    let line = |middle: bool| {
        let mut rows = vec![belt("in", [0., 0.8, 0.], 3.)];
        if middle {
            rows.push(belt("mid", [3.17, 0.8, 0.], 3.));
        }
        rows.extend([
            belt("out", [6.34, 0.8, 0.], 3.),
            part("box", "a", [0.5, 1.1, 0.], json!({})),
            pusher(),
        ]);
        Value::from(rows)
    };
    let mut run = Run::new(line(false));
    run.seconds(0.5);
    run.update(line(true));
    // A whole line from the start gives the independent expectation.
    let mut whole = Run::new(line(true));
    whole.seconds(0.5);
    run.seconds(6.);
    whole.seconds(6.);
    let [carried, expected] = [run.at("a"), whole.at("a")];
    assert!(
        carried[0] > 6.4 && (carried[0] - expected[0]).abs() < 0.02,
        "{carried:?} {expected:?}"
    );
    assert!((carried[1] - expected[1]).abs() < REST);
    let half = carried[1] - 0.8;
    let mut rows = line(true);
    rows.as_array_mut().unwrap().remove(2);
    run.update(rows);
    assert!(!run.world.parts.iter().any(|p| p.id == "out"));
    run.seconds(2.);
    assert!((run.at("a")[1] - half).abs() < 0.02, "{:?}", run.at("a"));
}

#[test]
fn repeated_moves_reuse_belt_slots_and_keep_the_run_reproducible() {
    let rows = |z: f64| {
        json!([
            belt("fixed", [0., 0.8, 0.], 4.),
            belt("moved", [0., 0.8, z], 4.),
            pusher()
        ])
    };
    let mut run = Run::new(rows(3.));
    let mut again = Run::new(rows(3.));
    let slots = run.world.facets.len();
    for i in 0..20 {
        for run in [&mut run, &mut again] {
            run.set(1, &rows(3. + f64::from(i % 5))[1]);
            run.seconds(0.1);
        }
    }
    assert_eq!(run.world.facets.len(), slots);
    assert_eq!(
        run.world.checkpoint().unwrap(),
        again.world.checkpoint().unwrap()
    );
}

#[test]
fn a_moved_feed_keeps_its_rhythm() {
    let mut feed = part(
        "box-spawner",
        "feed",
        [0., 2., 0.],
        json!({"boxesPerMinute":30}),
    );
    let other = belt("belt", [0., 0.8, 5.], 3.);
    let mut control = Run::new(json!([feed, other, pusher()]));
    let mut run = Run::new(json!([feed, other, pusher()]));
    run.seconds(1.);
    control.seconds(1.);
    feed["position"][0] = 4.into();
    run.set(0, &feed);
    for _ in 0..4 * HZ {
        run.seconds(1. / HZ as f64);
        control.seconds(1. / HZ as f64);
        assert_eq!(run.world.products(), control.world.products());
    }
    assert!(run.world.products() > 1);
}

#[test]
fn moving_a_belt_on_the_fast_lane_solver_keeps_the_products_moving() {
    let line = belt("line", [0., 0.8, 0.], 14.);
    let mut spare = belt("spare", [0., 0.8, 5.], 4.);
    let feed = part(
        "box-spawner",
        "feed",
        [0.5, 1.5, 0.],
        json!({"boxesPerMinute":30}),
    );
    // The feed makes boxes, so the scene carries their package.
    let sample = part("box", "sample", [0., 0., 0.], json!({}));
    let (mut scene, _) = authored(json!([line, spare, sample]));
    let (with_feed, _) = authored(json!([feed, sample]));
    let packages = scene["packages"].as_array_mut().unwrap();
    packages.push(with_feed["packages"][1].clone());
    scene["parts"] = json!([line, spare, feed]);
    let project =
        json!({"scene":{"version":scene["version"],"parts":scene["parts"]},"packages":[]});
    let plan = crate::compile_project(CATALOG, &project, HZ as u32).unwrap();
    let mut run = Run::compiled(scene, plan);
    assert!(run.world.is_guided());
    run.seconds(5.);
    assert!(run.world.is_guided());
    let x = |run: &Run| -> Vec<f64> {
        run.world
            .cargo
            .boxes
            .iter()
            .map(|b| f64::from(b.pose[0]))
            .collect()
    };
    let count = run.world.products();
    assert!(count > 1);
    spare["position"][2] = 6.into();
    run.set(1, &spare);
    assert!(!run.world.is_guided());
    let before = x(&run);
    assert_eq!(before.len(), count as usize);
    run.seconds(1.);
    for (from, to) in before.iter().zip(x(&run)) {
        assert!((to - from - 1.).abs() < 0.02, "{from} {to}");
    }
}

#[test]
fn deleting_a_machine_lets_go_of_what_it_holds() {
    let crane = part(
        "gantry",
        "crane",
        [0., 1., 0.],
        json!({"commandTag":"Row","executeTag":"Go","gripperTag":"Vacuum"}),
    );
    let bag = part(
        "polybag",
        "bag",
        [0., 1.75, 0.],
        json!({"length":0.6,"height":0.02,"width":0.4,"mass":1}),
    );
    let mut run = Run::new(json!([bag, crane, pusher()]));
    let tags = json!({"type":"setTags","tags":{"Row":1,"Go":true,"Vacuum":true}});
    assert!(run.world.control(&tags).unwrap());
    run.seconds(3.);
    let held = run.at("bag");
    assert!((held[0] + 1.4).abs() < 0.05 && held[1] > 0.9, "{held:?}");
    run.update(json!([bag, pusher()]));
    run.seconds(2.);
    let dropped = run.at("bag");
    assert!(
        (dropped[0] - held[0]).abs() < 0.05 && dropped[1] < 0.1,
        "{dropped:?}"
    );
}

/// Heights of the products placed under this id, from the bottom up.
fn heights(run: &Run, id: &str) -> Vec<f64> {
    let boxes = run.world.cargo.boxes.iter();
    let mut heights: Vec<_> = boxes
        .filter(|b| b.spec.part_id.as_deref() == Some(id))
        .map(|b| f64::from(b.pose[1]))
        .collect();
    heights.sort_by(f64::total_cmp);
    heights
}

fn load(id: &str, courses: u32, wrapped: bool) -> Value {
    part(
        "unit-load",
        id,
        [0., 0., 0.],
        json!({"courses":courses,"caseHeight":0.3,"palletHeight":0.14,"wrapped":wrapped}),
    )
}

#[test]
fn a_load_can_be_added_restacked_and_deleted_during_a_run() {
    let sample = part("box", "sample", [0., 0., 0.], json!({}));
    let mut run = Run::new(json!([pusher(), load("load", 1, false), sample]));
    run.update(json!([pusher()]));
    assert_eq!(run.world.products(), 0);
    run.seconds(0.5);
    for (courses, wrapped) in [(2, false), (3, true)] {
        run.update(json!([pusher(), load("load", courses, wrapped)]));
        run.seconds(2.);
        let at = heights(&run, "load");
        let layer = (at.len() - 1) / courses as usize;
        assert_eq!(at.len(), 1 + layer * courses as usize);
        assert!((at[0] - 0.07).abs() < REST, "{at:?}");
        let top = 0.14 + 0.3 * (f64::from(courses) - 0.5);
        assert!((at[at.len() - 1] - top).abs() < 2. * REST, "{at:?}");
        let joined = run.world.cargo.boxes.iter().filter(|b| b.anchor != 0);
        assert_eq!(joined.count() > 0, wrapped);
    }
    run.update(json!([pusher()]));
    assert_eq!(run.world.products(), 0);
    run.seconds(0.5);
}

#[test]
fn an_added_load_joins_the_products_filed_under_it() {
    let mut pallet = part("pallet", "base", [0., 0.075, 0.], json!({}));
    let mut carton = part("box", "case", [0., 0.4, 0.], json!({"height":0.5}));
    let parts = json!([pusher(), pallet, carton]);
    let (mut scene, _) = authored(json!([pusher(), pallet, carton, load("load", 1, true)]));
    let (_, plan) = authored(parts.clone());
    scene["parts"] = parts;
    let mut run = Run::compiled(scene, plan);
    run.seconds(1.);
    pallet["parent"] = "load".into();
    carton["parent"] = "load".into();
    run.update(json!([pusher(), pallet, carton, load("load", 1, true)]));
    run.world.step().unwrap();
    run.seconds(0.1);
    // The products under the load stand in for its own courses.
    assert_eq!(run.world.products(), 2);
    let anchor = run.world.cargo.boxes[0].anchor;
    assert!(anchor != 0 && run.world.cargo.boxes[1].anchor == anchor);
}

fn project(parts: Value, packages: Value) -> Run {
    let (mut scene, _) = authored(json!([
        pusher(),
        part("box", "sample", [0., 0., 0.], json!({}))
    ]));
    for pkg in packages.as_array().unwrap() {
        let signature = crate::project::signature(pkg, false).unwrap();
        let row = json!({"id":pkg["id"],"signature":signature});
        scene["packages"].as_array_mut().unwrap().push(row);
    }
    scene["sources"] = packages;
    scene["parts"] = parts;
    let catalog = serde_json::from_slice(CATALOG).unwrap();
    let request = json!({"scene":scene,"hz":HZ,"commands":[]});
    let plan = crate::scene::compile_scene(catalog, &request).unwrap();
    Run::compiled(scene, plan)
}

const SHELF: &str = "oip Shelf {
    output ticks: dint = \"Ticks\";
    state count: number = 0;
    next count = count + 1;
    write ticks = count;
}";

fn shelf(behavior: &str, height: f64) -> Value {
    json!({"id":"test.shelf","name":"Shelf","format":1,"behavior":behavior,
        "geometry":{"kind":"rig","links":[{"name":"base","offset":[0,height / 2.,0],
            "shape":{"kind":"box","size":[1,height,1]}}],"joints":[]}})
}

fn ticks(run: &Run, row: usize) -> f64 {
    run.world.parts[row].frame.tags["Ticks"].as_f64().unwrap()
}

#[test]
fn a_saved_definition_replaces_its_machines_and_no_others() {
    let at = |id: &str, kind: &str, x: f64| {
        json!({"type":"part","id":id,"packageId":kind,
        "position":[x,0,0],"rotationY":0,"params":{}})
    };
    let mut other = shelf(&SHELF.replace("\"Ticks\"", "\"Other\""), 0.5);
    other["id"] = "test.other".into();
    let mut parts = json!([
        at("shelf", "test.shelf", 0.),
        at("other", "test.other", 3.),
        pusher(),
        part("box", "a", [0., 0.76, 0.], json!({"height":0.4}))
    ]);
    let mut run = project(parts.clone(), json!([shelf(SHELF, 0.5), other]));
    run.seconds(1.);
    assert!((run.at("a")[1] - 0.7).abs() < REST);
    let rest = |run: &Run| run.world.parts[1].frame.tags["Other"].as_f64().unwrap();
    let before = rest(&run);

    // A script alone that adds a setting. The rest of the definition comes from the scene.
    let faster = SHELF
        .replace("oip Shelf {", "oip Shelf {\n param step: number = 5;")
        .replace("count + 1", "count + step");
    run.apply(json!({"type":"reloadPackage","pkg":{"id":"test.shelf","behavior":faster}}));
    run.seconds(1.);
    assert_eq!(rest(&run), before + HZ as f64);
    assert_eq!(ticks(&run, 0) % 5., 0.);
    assert!((run.at("a")[1] - 0.7).abs() < REST);

    // The new setting can be changed.
    parts[0]["params"]["step"] = 7.into();
    let row = parts[0].clone();
    run.set(0, &row);
    run.world.step().unwrap();
    let count = ticks(&run, 0);
    run.seconds(1.);
    assert_eq!(ticks(&run, 0) - count, 7. * HZ as f64);

    // A save that runs in place, then an edit that rebuilds the machine.
    let quick = faster.replace("count + step", "count + 2 * step");
    run.apply(json!({"type":"reloadPackage","pkg":{"id":"test.shelf","behavior":quick}}));
    parts[0]["params"]["step"] = 3.into();
    let row = parts[0].clone();
    run.set(0, &row);
    run.world.step().unwrap();
    let count = ticks(&run, 0);
    run.seconds(1.);
    assert_eq!(ticks(&run, 0) - count, 6. * HZ as f64);

    // A whole definition with a lower solid. The box follows it down.
    run.apply(json!({"type":"reloadPackage","pkg":shelf(&quick, 0.3)}));
    run.seconds(1.);
    assert!((run.at("a")[1] - 0.5).abs() < REST, "{:?}", run.at("a"));
    assert_eq!(rest(&run), before + 4. * HZ as f64 + 2.);

    // A placement added later uses the saved definition.
    let mut next = parts.as_array().unwrap().clone();
    next.push(at("late", "test.shelf", 6.));
    next.push(part("box", "b", [6., 0.6, 0.], json!({"height":0.4})));
    run.update(next.into());
    run.seconds(1.);
    assert!((run.at("b")[1] - 0.5).abs() < REST, "{:?}", run.at("b"));
}

#[test]
fn a_changed_magazine_keeps_its_stock_and_a_moved_one_lets_it_go() {
    let step = 0.42;
    let pkg = json!({"id":"test.magazine","name":"Magazine","format":1,
        "behavior":"oip Magazine { param foot: number = 0.1; passive; }",
        "geometry":{"kind":"rig","joints":[],"links":[
            {"name":"foot","shape":{"kind":"box","size":[0.1,0.1,0.1],
                "sizeParams":[{"axis":1,"param":"foot"}]},"offset":[3,0.5,0]},
            {"name":"mag","shape":{"kind":"frame"},"offset":[0,1,0],
                "grip":{"zone":{"size":[0.18,0.09,0.12]}},
                "array":{"copies":3,"step":[0,step,0],"posable":true},
                "magazine":{"part":"oip.box","out":"down","travel":0.44,"startsFull":true}}]}});
    let mut machine = json!({"type":"part","id":"mag","packageId":"test.magazine",
        "position":[0,0,0],"rotationY":0,"params":{}});
    let mut run = project(json!([machine, pusher()]), json!([pkg]));
    run.seconds(1.);
    let stock = |run: &Run| -> Vec<[f64; 2]> {
        let boxes = run.world.cargo.boxes.iter();
        boxes
            .map(|b| [f64::from(b.pose[0]), f64::from(b.pose[1])])
            .collect()
    };
    assert_eq!(stock(&run).len(), 3);
    machine["params"]["foot"] = 0.3.into();
    run.set(0, &machine);
    run.seconds(2.);
    let kept = stock(&run);
    assert_eq!(kept.len(), 3, "{kept:?}");
    for (i, at) in kept.iter().enumerate() {
        let height = 1. + step * i as f64;
        assert!(
            at[0].abs() < 0.001 && (at[1] - height).abs() < 0.001,
            "{kept:?}"
        );
    }
    machine["position"][0] = 5.into();
    run.set(0, &machine);
    run.seconds(3.);
    // Nothing is made again, and the lowest item lies on the floor.
    let left = stock(&run);
    assert_eq!(left.len(), 3, "{left:?}");
    let low = left.iter().map(|at| at[1]).fold(f64::MAX, f64::min);
    assert!(
        low < 0.35 && left.iter().all(|at| at[0].abs() < 1.5),
        "{left:?}"
    );
}

#[test]
fn a_scaled_magazine_holds_and_drops_its_stock_at_the_scaled_places() {
    let pkg = json!({"id":"test.magazine","name":"Magazine","format":1,
        "behavior":"oip Magazine { param scale: number = 2; passive; }",
        "geometry":{"kind":"rig","joints":[],"links":[
            {"name":"mag","shape":{"kind":"frame"},"offset":[0.25,1,0],
                "grip":{"zone":{"size":[0.18,0.09,0.12]}},
                "array":{"copies":3,"step":[0,0.42,0],"posable":true},
                "magazine":{"part":"oip.box","out":"down","travel":0.44,"startsFull":true}}]}});
    let machine = json!({"type":"part","id":"mag","packageId":"test.magazine",
        "position":[0,0,0],"rotationY":0,"params":{}});
    let mut run = project(json!([machine]), json!([pkg]));
    run.seconds(1.);
    let stock = |run: &Run| -> Vec<[f64; 2]> {
        let boxes = run.world.cargo.boxes.iter();
        boxes.map(|b| [f64::from(b.pose[0]), f64::from(b.pose[1])]).collect()
    };
    let held = stock(&run);
    assert_eq!(held.len(), 3, "{held:?}");
    for (i, at) in held.iter().enumerate() {
        // Twice the authored offset and step, held against gravity.
        let height = 2. * (1. + 0.42 * i as f64);
        assert!((at[0] - 0.5).abs() < 0.001 && (at[1] - height).abs() < 0.001, "{held:?}");
    }
}

#[test]
fn replacing_a_belt_while_others_sleep_gives_the_same_run_as_keeping_them_awake() {
    let counted = |id: &str, z: f64| {
        let mut row = belt(id, [0., 0.8, z], 4.);
        row["params"]["encoderTag"] = format!("{id}_count").into();
        row
    };
    let rows = |first: bool, z: f64| {
        let mut rows = vec![];
        if first {
            rows.push(belt("first", [0., 0.8, -4.], 4.));
        }
        rows.extend([
            counted("moved", z),
            counted("still", 8.),
            part("box", "a", [1., 1.1, z], json!({})),
            pusher(),
        ]);
        Value::from(rows)
    };
    let mut run = Run::new(rows(true, 3.));
    let mut awake = Run::new(rows(true, 3.));
    awake.world.keep_awake();
    // Deleting the first row moves every sleeping part to another place in the list.
    for edit in [None, Some(rows(false, 3.)), Some(rows(false, 4.)), Some(rows(true, 4.))] {
        if let Some(edit) = edit {
            assert!(run.world.sleeping_parts() > 0);
            run.update(edit.clone());
            awake.update(edit);
        }
        for _ in 0..90 {
            run.seconds(1. / HZ as f64);
            awake.seconds(1. / HZ as f64);
            assert_eq!(run.world.hashes().unwrap(), awake.world.hashes().unwrap());
            for (a, b) in run.world.parts.iter().zip(&awake.world.parts) {
                assert_eq!(a.id, b.id);
                assert_eq!(a.frame.tags, b.frame.tags, "{}", a.id);
            }
        }
        assert_eq!(awake.world.sleeping_parts(), 0);
    }
    let still = run.world.parts.iter().find(|p| p.id == "still").unwrap();
    let count = still.frame.tags["still_count"].as_f64().unwrap();
    // Six seconds at 1 m/s, less the start-up ramp.
    assert!(count > 0., "{count}");
}
