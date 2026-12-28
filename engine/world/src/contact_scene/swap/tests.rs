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
