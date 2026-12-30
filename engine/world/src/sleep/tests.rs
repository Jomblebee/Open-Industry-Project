use crate::{Behavior, World};
use serde_json::{Value, json};

const CATALOG: &[u8] = include_bytes!("../../web/catalog.json");

/// Two runs of one plan. The second visits every part on every step.
struct Pair {
    resting: World,
    awake: World,
}

impl Pair {
    fn new(document: &Value, hz: u32) -> Self {
        Self::of(&crate::compile_project(CATALOG, document, hz).unwrap())
    }

    fn of(plan: &Value) -> Self {
        let resting = World::from_plan(plan.clone()).unwrap();
        let mut awake = World::from_plan(plan.clone()).unwrap();
        awake.keep_awake();
        Self { resting, awake }
    }

    /// Move a line of catalog parts to general contact, since only that loop
    /// has sleepers.
    fn general(document: &Value, hz: u32) -> Self {
        let mut pair = Self::new(document, hz);
        pair.each(|w| {
            w.transfer_guided_to_contact(&Value::Null, &[])
                .unwrap()
                .unwrap();
        });
        pair
    }

    fn each(&mut self, mut act: impl FnMut(&mut World)) {
        act(&mut self.resting);
        act(&mut self.awake);
    }

    fn set(&mut self, tags: Value) {
        self.each(|w| {
            assert!(
                w.control(&json!({"type":"setTags","tags":tags.clone()}))
                    .unwrap()
            )
        });
    }

    fn step(&mut self) {
        self.each(|w| w.step().unwrap());
        assert_eq!(self.awake.sleeping_parts(), 0);
        let step = self.resting.steps();
        if self.resting.hashes().unwrap() != self.awake.hashes().unwrap() {
            for ((id, a), (_, b)) in self.resting.frames().zip(self.awake.frames()) {
                assert_eq!(format!("{a:?}"), format!("{b:?}"), "{id} at step {step}");
            }
            panic!("step {step} differs outside the part frames");
        }
    }

    /// Script state is not part of a recording, so compare it on its own.
    fn same_state(&mut self) {
        self.each(World::rouse);
        for (a, b) in self.resting.parts.iter().zip(&self.awake.parts) {
            if let (Behavior::Device(a), Behavior::Device(b)) = (&a.behavior, &b.behavior) {
                assert_eq!(a.script_state(), b.script_state());
            }
        }
    }

    fn tag(&self, part: &str, tag: &str) -> Value {
        let (_, frame) = self.resting.frames().find(|(id, _)| *id == part).unwrap();
        frame.tags[tag].clone()
    }

    fn position(&self, part: &str, tag: &str) -> f64 {
        let (_, frame) = self.resting.frames().find(|(id, _)| *id == part).unwrap();
        frame.tags.get(tag).and_then(Value::as_f64).unwrap_or(0.)
    }
}

fn box_package(id: &str, behavior: &str) -> Value {
    json!({"id":id,"name":id,"geometry":{"kind":"rig","joints":[],"links":[
        {"name":"housing","shape":{"kind":"box","size":[0.1,0.1,0.1]}}]},"behavior":behavior})
}

fn with_ram(mut package: Value) -> Value {
    package["geometry"] = json!({"kind":"rig","links":[
        {"name":"ram","shape":{"kind":"box","size":[0.1,0.1,0.1]}}],
        "joints":[{"name":"push","link":"ram","type":"prismatic","axis":[1,0,0],"min":0,"max":0.8}]});
    package
}

fn part(id: &str, package: &str, x: f64, params: Value) -> Value {
    json!({"id":id,"type":"part","packageId":package,"position":[x,1,0],"rotationY":0,"params":params})
}

fn document(packages: Value, parts: Value) -> Value {
    let mut doc: Value = serde_json::from_slice(CATALOG).unwrap();
    let version = doc["binding"]["scene"]["version"].take();
    json!({"name":"Sleep","version":9,"packages":packages,
        "scene":{"version":version,"parts":parts}})
}

const COUNTER: &str = include_str!("../../../../examples/oip-script/cycle-counter/behavior.oips");

fn counters(duration: f64) -> Value {
    let params = |n: u32, seconds: f64| {
        json!({"request":format!("Request{n}"),"reset":format!("Reset{n}"),
            "busy":format!("Busy{n}"),"count":format!("Count{n}"),"duration":seconds})
    };
    document(
        json!([box_package("counter", COUNTER)]),
        json!([
            part("a", "counter", 0., params(1, duration)),
            part("b", "counter", 1., params(2, duration * 1.7)),
        ]),
    )
}

fn drive(pair: &mut Pair, tags: &[&str]) {
    pair.each(|w| {
        assert!(
            w.control(&json!({"type":"setDrivenTags","tags":tags}))
                .unwrap()
        )
    });
}

const COUNTER_TAGS: [&str; 4] = ["Request1", "Reset1", "Request2", "Reset2"];

#[test]
fn a_timer_ends_its_cycle_on_the_same_step_as_an_awake_part() {
    for hz in [60, 120, 1000] {
        let mut pair = Pair::new(&counters(1.3), hz);
        drive(&mut pair, &COUNTER_TAGS);
        pair.set(json!({"Request1":true,"Request2":true}));
        let mut busy = 0;
        let mut slept = 0;
        for _ in 0..3 * hz {
            pair.step();
            busy += u32::from(pair.tag("a", "Busy1") == true);
            slept += u32::from(pair.resting.sleeping_parts() == 2);
        }
        // The timer counts the steps in the working mode, and the mode changes
        // on the step after the one that reports it done.
        let cycle = (1.3 * f64::from(hz)).round() as u32;
        assert!(busy.abs_diff(cycle) <= 1, "{busy} steps at {hz} Hz");
        assert!(slept > 3 * hz * 8 / 10, "slept {slept} of {}", 3 * hz);
        assert_eq!(pair.tag("a", "Count1").as_f64(), Some(1.));
        pair.same_state();
    }
}

#[test]
fn a_signal_wakes_a_part_before_its_timer_and_leaves_the_others_asleep() {
    let mut pair = Pair::new(&counters(4.), 60);
    drive(&mut pair, &COUNTER_TAGS);
    pair.set(json!({"Request1":true,"Request2":true}));
    for _ in 0..90 {
        pair.step();
    }
    assert_eq!(pair.resting.sleeping_parts(), 2);
    pair.set(json!({"Request1":true,"Request2":true,"Reset1":true}));
    pair.step();
    assert_eq!(pair.resting.sleeping_parts(), 1);
    assert_eq!(pair.tag("a", "Busy1"), false);
    assert_eq!(pair.tag("b", "Busy2"), true);
    // A second cycle starts from zero rather than from the cancelled time.
    pair.set(json!({"Request1":false,"Request2":true}));
    pair.step();
    pair.set(json!({"Request1":true,"Request2":true}));
    let mut busy = 0;
    for _ in 0..300 {
        pair.step();
        busy += u32::from(pair.tag("a", "Busy1") == true);
    }
    assert!(busy.abs_diff(240) <= 1, "{busy}");
}

#[test]
fn an_edit_during_a_long_timer_keeps_the_elapsed_time() {
    let doc = counters(30.);
    let mut pair = Pair::new(&doc, 60);
    drive(&mut pair, &COUNTER_TAGS);
    pair.set(json!({"Request1":true,"Request2":true}));
    for _ in 0..700 {
        pair.step();
    }
    assert_eq!(pair.resting.sleeping_parts(), 2);
    // The same script under a new text, as a hot reload sends it.
    let package = json!({"id":"counter","behavior":format!("{COUNTER}\n")});
    pair.each(|w| assert!(w.reload_package(&package).unwrap()));
    pair.same_state();
    // Rewiring binds every signal again.
    for _ in 0..300 {
        pair.step();
    }
    drive(&mut pair, &["Request1", "Request2", "Reset1"]);
    pair.set(json!({"Request1":true,"Request2":true}));
    let mut busy = 1000;
    while pair.tag("a", "Busy1") == true {
        pair.step();
        busy += 1;
    }
    assert!(1800_i32.abs_diff(busy) <= 2, "{busy}");
    pair.same_state();
}

/// The edit reads the script's state before it is applied, so the part has to
/// be brought up to date by then.
#[test]
fn a_signal_renamed_during_a_timer_keeps_the_elapsed_time() {
    let doc = counters(10.);
    let mut package = doc["packages"][0].clone();
    package["format"] = 1.into();
    let signature = crate::project::signature(&package, false).unwrap();
    let scene = json!({"version":doc["scene"]["version"],"parts":doc["scene"]["parts"],
        "packages":[{"id":"counter","signature":signature}],"sources":[package]});
    let mut catalog: Value = serde_json::from_slice(CATALOG).unwrap();
    crate::project::bind_sources(&mut catalog, &scene).unwrap();
    let mut plan = crate::scene::compile_scene(
        catalog,
        &json!({"scene":scene.clone(),"hz":60,"commands":[]}),
    )
    .unwrap();
    let mut edits = crate::SceneEdits::new(&mut plan, &scene).unwrap();
    let mut pair = Pair::of(&plan);
    let mut others = edits.clone();
    drive(&mut pair, &COUNTER_TAGS);
    pair.set(json!({"Request1":true,"Request2":true}));
    let mut busy = 0;
    for _ in 0..300 {
        pair.step();
        busy += i32::from(pair.tag("a", "Busy1") == true);
    }
    assert_eq!(pair.resting.sleeping_parts(), 2);
    let mut renamed = doc["scene"]["parts"][0].clone();
    renamed["params"]["count"] = "Total".into();
    let change = json!({"changes":[[0,renamed]]});
    assert!(edits.apply(&mut pair.resting, &change, CATALOG).unwrap());
    assert!(others.apply(&mut pair.awake, &change, CATALOG).unwrap());
    pair.same_state();
    loop {
        pair.step();
        if pair.tag("a", "Busy1") == false {
            break;
        }
        busy += 1;
        assert!(busy < 1000, "{busy}");
    }
    assert_eq!(pair.tag("a", "Total").as_f64(), Some(1.));
    assert!(600_i32.abs_diff(busy) <= 2, "{busy}");
}

#[test]
fn a_part_that_shows_its_elapsed_time_stays_awake() {
    let script = r#"oip Clock {
        input run: bool = "Run";
        output elapsed: real = "Elapsed";
        state t: number = 0;
        next t = run ? t + dt() : 0;
        write elapsed = t;
    }"#;
    let doc = document(
        json!([box_package("clock", script)]),
        json!([part("clock", "clock", 0., json!({}))]),
    );
    let mut pair = Pair::new(&doc, 60);
    drive(&mut pair, &["Run"]);
    pair.set(json!({"Run":true}));
    for _ in 0..30 {
        pair.step();
    }
    assert_eq!(pair.resting.sleeping_parts(), 0);
    pair.set(json!({"Run":false}));
    for _ in 0..5 {
        pair.step();
    }
    assert_eq!(pair.resting.sleeping_parts(), 1);
}

/// The drive reads the script's output on the step after it was written. The
/// part must not sleep between the two.
#[test]
fn a_drive_finishes_a_move_its_script_commands_after_a_delay() {
    let script = r#"oip Pusher {
        input go: bool = "Go";
        output demand: real = "";
        output at: real = "At";
        param speed: number = 0.5;
        timer held = after(1.5, go);
        component positionDrive { joint: "push", targetFrom: "demand", speedParam: "speed",
            positionTagParam: "at", min: 0, max: 0.8 };
        write demand = held ? 0.6 : 0;
    }"#;
    let doc = document(
        json!([with_ram(box_package("pusher", script))]),
        json!([part("pusher", "pusher", 0., json!({}))]),
    );
    let mut pair = Pair::new(&doc, 100);
    drive(&mut pair, &["Go"]);
    let mut arrived = Vec::new();
    for (go, target) in [(true, 0.6), (false, 0.), (true, 0.6)] {
        pair.set(json!({"Go":go}));
        let mut steps = 0;
        while (pair.position("pusher", "At") - target).abs() > 1e-9 {
            pair.step();
            steps += 1;
            assert!(steps < 1000);
        }
        arrived.push(steps);
        for _ in 0..200 {
            pair.step();
        }
        assert_eq!(pair.resting.sleeping_parts(), 1);
        let ram = pair.resting.parts.iter().find(|p| p.id == "pusher");
        let x = ram.unwrap().rig.as_ref().unwrap().pose("ram").unwrap().p[0];
        assert!((x - target).abs() < 1e-9, "the ram stands at {x}");
    }
    // 1.5 s of delay, then 0.6 m at 0.5 m/s.
    assert!(270_i32.abs_diff(arrived[0]) <= 3, "{arrived:?}");
    assert!(120_i32.abs_diff(arrived[1]) <= 3, "{arrived:?}");
}

/// Two parts write one signal. The later one decides what the PLC reads on
/// every step, so neither may stop writing.
#[test]
fn parts_that_share_a_signal_keep_their_order() {
    let script = r#"oip Slide {
        input go: bool = "Go";
        output at: real = "Shared";
        param speed: number = 0.5;
        component positionDrive { joint: "push", commandTagParam: "go", speedParam: "speed",
            positionTagParam: "at", min: 0, max: 0.8 };
    }"#;
    let slide = |id: &str, x, tag: &str| part(id, "slide", x, json!({"go":tag}));
    let mut doc = document(
        json!([with_ram(box_package("slide", script))]),
        json!([slide("first", 0., "Go1"), slide("last", 3., "Go2")]),
    );
    doc["stProgram"] = "VAR_INPUT Shared : REAL; END_VAR
        VAR_OUTPUT Go1 : BOOL; Go2 : BOOL; Seen : REAL; END_VAR VAR n : INT; END_VAR
        n := n + 1; Go1 := n > 20; Go2 := n > 200 AND n < 400; Seen := Shared;"
        .into();
    let mut pair = Pair::new(&doc, 100);
    for step in 1..=900 {
        pair.step();
        assert_eq!(pair.resting.outputs(), pair.awake.outputs());
        // The first shared write shows that both have to stay.
        assert!(step < 3 || pair.resting.sleeping_parts() == 0, "{step}");
    }
    assert_eq!(pair.resting.outputs()["Seen"].as_f64(), Some(0.));
    assert!((pair.position("first", "Shared") - 0.8).abs() < 1e-9);
}

/// A lamp has no rig, so waking it must not add it to the rigs.
#[test]
fn a_lamp_without_a_rig_sleeps_and_wakes() {
    let mut plan = crate::tests::factory();
    plan["parts"] = json!([{"id":"light","ops":[
        {"kind":"indicator","requires":-1,"tag":"A","lamp":"lit"}]}]);
    let mut world = World::from_plan(plan).unwrap();
    for lit in [true, false, true] {
        assert!(
            world
                .control(&json!({"type":"setDrivenTags","tags":["A"]}))
                .unwrap()
        );
        for on in [lit, !lit] {
            assert!(
                world
                    .control(&json!({"type":"setTags","tags":{"A":on}}))
                    .unwrap()
            );
            for _ in 0..4 {
                world.step().unwrap();
            }
            assert_eq!(world.sleeping_parts(), 1);
            assert_eq!(world.frames().next().unwrap().1.lamps["lit"], on);
        }
    }
}

/// Every shipped project, with its controls operated during the run. A guided
/// project is moved to general contact first, since only that loop has sleepers.
#[test]
fn shipped_projects_run_the_same_with_and_without_sleeping_parts() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let extra = std::env::var("OIP_SLEEP_PROJECTS").unwrap_or_default();
    let steps = if extra.is_empty() { 900 } else { 2400 };
    let shipped = [
        "projects/jam-detect",
        "projects/start-stop-motor",
        "projects/gantry-motion",
        "plc/Jam-FBD.oip",
        "machines/CartonTransfer.oip",
    ];
    let paths = shipped.map(|p| root.join(p)).into_iter();
    let mut slept = 0;
    for path in paths.chain(extra.split(';').filter(|p| !p.is_empty()).map(Into::into)) {
        let name = path.display().to_string();
        let plan = match crate::project::Project::open(CATALOG, &path).and_then(|p| p.bind(None)) {
            Ok(plan) => plan.into_plan(),
            Err(e) if !extra.is_empty() => {
                eprintln!("{name}: skipped, {e}");
                continue;
            }
            Err(e) => panic!("{name}: {e}"),
        };
        let load = || {
            let mut world = World::from_plan(plan.clone()).unwrap();
            if world.is_guided() {
                world
                    .transfer_guided_to_contact(&Value::Null, &[])
                    .unwrap()
                    .unwrap_or_else(|| panic!("{name} has no contact layout"));
            }
            world
        };
        let mut pair = Pair {
            resting: load(),
            awake: load(),
        };
        pair.awake.keep_awake();
        let controls: Vec<String> = pair.resting.operable().map(str::to_owned).collect();
        let mut most = 0;
        for step in 0..steps {
            if step % 97 == 31 && !controls.is_empty() {
                let id = &controls[step / 97 % controls.len()];
                pair.each(|w| w.use_part(id).unwrap());
            }
            pair.step();
            most = most.max(pair.resting.sleeping_parts());
        }
        pair.same_state();
        eprintln!(
            "{name}: up to {most} of {} parts asleep",
            pair.resting.components.machines.len()
        );
        slept += most;
    }
    assert!(slept > 0);
}

/// A bar over a belt with a beam across it and a zone around it.
fn station(id: &str, behavior: &str) -> Value {
    json!({"id":id,"name":id,"behavior":behavior,"geometry":{"kind":"rig","joints":[],"links":[
        {"name":"housing","offset":[0,0.7,0],"shape":{"kind":"box","size":[0.1,0.1,0.1]}},
        {"name":"eye","offset":[0,0.1,-0.8],"shape":{"kind":"frame"},"beam":{"range":1.6}},
        {"name":"area","offset":[0,0.2,0],"shape":{"kind":"frame"},"zone":{"size":[0.3,0.6,1.5]}}]}})
}

const MARKER: &str = r#"oip Marker {
    input on: bool = "Mark";
    param key: string = "seen";
    component zoneMark { zone: "area", markParam: "key", enableTagParam: "on" };
}"#;

const READER: &str = r#"oip Reader {
    param key: string = "seen";
    param far: number = 1.6;
    output gap: real = "Gap";
    output seen: bool = "Seen";
    output valid: bool = "Valid";
    output items: int = "Items";
    output marked: int = "Marked";
    output passed: dint = "Passed";
    component distance { beam: "eye", rangeParam: "far", tagParam: "gap" };
    component cargoMark { beam: "eye", markParam: "key", tagParam: "seen", validTagParam: "valid" };
    component zoneSensor { zone: "area", countTagParam: "items" };
    component zoneSensor { zone: "area", markParam: "key", countTagParam: "marked" };
    edge came = rising(previous(gap) < 1.5);
    state total: number = 0;
    next total = came ? total + 1 : total;
    write passed = total;
}"#;

/// Cases at 30 a minute on a 1 m/s belt, so they stand 2 m apart. `parts` go
/// over and after the belt, whose top is at 0.8 m from x = 0 to x = 4.
fn case_line(packages: Value, parts: &[Value]) -> Value {
    let mut scene = vec![
        json!({"id":"belt","type":"part","packageId":"oip.belt-conveyor","position":[0,0.8,0],
            "rotationY":0,"params":{"standHeight":0.8,"fpmUnits":false,"speed":1,"speedAt30":2}}),
        json!({"id":"infeed","type":"part","packageId":"oip.box-spawner","position":[0.4,1.3,0],
            "rotationY":0,"params":{"boxesPerMinute":30}}),
    ];
    scene.extend_from_slice(parts);
    document(packages, scene.into())
}

fn over(id: &str, package: &str, x: f64) -> Value {
    json!({"id":id,"type":"part","packageId":package,"position":[x,0.8,0],"rotationY":0,"params":{}})
}

fn asleep(world: &World, id: &str) -> bool {
    let row = world.parts.iter().position(|p| p.id == id).unwrap();
    world.bus.sleep.sleeping(row)
}

#[test]
fn a_case_wakes_the_sensors_it_reaches_and_only_those() {
    let doc = case_line(
        json!([station("marker", MARKER), station("reader", READER)]),
        &[
            over("marker", "marker", 1.5),
            over("reader", "reader", 2.6),
            json!({"id":"eye","type":"part","packageId":"oip.diffuse-sensor",
                "position":[3.4,0.78,-0.819],"rotationY":0,"params":{"maxRange":1.564,"tag":"Eye"}}),
            json!({"id":"end","type":"part","packageId":"oip.despawner","position":[5,0,0],
                "rotationY":0,"params":{"countTag":"Done"}}),
            // Out of the way of every case.
            json!({"id":"far","type":"part","packageId":"oip.laser-sensor","position":[2,0.8,6],
                "rotationY":0,"params":{"distanceTag":"Far"}}),
        ],
    );
    let mut pair = Pair::new(&doc, 100);
    assert!(!pair.resting.is_guided());
    drive(&mut pair, &["Mark"]);
    pair.set(json!({"Mark":true}));
    let mut reached = [None; 2];
    let mut slept = [0; 5];
    let mut marked = 0_f64;
    let ids = ["marker", "reader", "eye", "end", "far"];
    let steps = 2000;
    for step in 0..steps {
        // The second half of the cases pass without a mark.
        if step == 1000 {
            pair.set(json!({"Mark":false}));
        }
        pair.step();
        for (n, id) in slept.iter_mut().zip(ids) {
            *n += u32::from(asleep(&pair.resting, id));
        }
        // The front face crosses the beam when the middle is half a case short of it.
        let front = |x: f64| {
            let boxes = &pair.resting.cargo.boxes;
            boxes.iter().any(|b| f64::from(b.pose[0]) + b.half[0] >= x)
        };
        if reached[0].is_none() && front(2.6) {
            reached[0] = Some(step);
        }
        if reached[1].is_none() && pair.tag("reader", "Gap").as_f64() < Some(1.5) {
            reached[1] = Some(step);
        }
        marked = marked.max(pair.tag("reader", "Marked").as_f64().unwrap());
        let held = pair.tag("reader", "Items").as_f64().unwrap();
        if step > 1400 && held > 0. {
            assert_eq!(pair.tag("reader", "Marked").as_f64(), Some(0.));
        }
    }
    let [Some(front), Some(seen)] = reached else {
        panic!("no case reached the beam");
    };
    // The sensors read the position the step before ended with.
    assert!((0..=1).contains(&(seen - front)), "{front} {seen}");
    assert_eq!(marked, 1.);
    let passed = pair.tag("reader", "Passed").as_f64().unwrap();
    let done = pair.tag("end", "Done").as_f64().unwrap();
    // A case every 2 s, the first about 2.5 s after the start.
    assert!((8. ..=10.).contains(&passed), "{passed}");
    assert!((6. ..=passed).contains(&done), "{done}");
    // Each case is near a station for well under half of the 2 s between two,
    // and a station stays awake for a few steps after a case.
    for (n, id) in slept.into_iter().zip(ids) {
        assert!(n > steps * 2 / 5, "{id} slept {n} of {steps} steps");
    }
    assert!(slept[4] > steps - 10, "a distant sensor slept {}", slept[4]);
    pair.same_state();
}

/// The marker runs before one reader and after the other in scene order. Both
/// stand at one place, so only the first of them reads the mark a step later.
#[test]
fn a_mark_reaches_later_parts_in_the_same_step() {
    let reader = |id: &str, tag: &str| {
        let mut text = READER.replace("\"Marked\"", &format!("\"{tag}\""));
        for name in ["Gap", "Seen", "Valid", "Items", "Passed"] {
            text = text.replace(&format!("\"{name}\""), &format!("\"{name}{id}\""));
        }
        station(id, &text)
    };
    // The case stands on a stopped belt, so the readers sleep over it.
    let mut doc = case_line(
        json!([reader("before", "Before"), station("marker", MARKER), reader("after", "After")]),
        &[
            over("before", "before", 2.),
            over("marker", "marker", 2.),
            over("after", "after", 2.),
            json!({"id":"case","type":"part","packageId":"oip.box","position":[2,1.05,0],
                "rotationY":0,"params":{}}),
        ],
    );
    doc["scene"]["parts"][0]["params"]["runTag"] = "Run".into();
    doc["scene"]["parts"].as_array_mut().unwrap().remove(1);
    let mut pair = Pair::new(&doc, 100);
    drive(&mut pair, &["Mark", "Run"]);
    for _ in 0..300 {
        pair.step();
    }
    assert_eq!(pair.tag("before", "Itemsbefore").as_f64(), Some(1.));
    assert!(asleep(&pair.resting, "before") && asleep(&pair.resting, "after"));
    pair.set(json!({"Mark":true}));
    let mut seen = [0; 2];
    for step in 1..10 {
        pair.step();
        for (at, (id, tag)) in seen.iter_mut().zip([("before", "Before"), ("after", "After")]) {
            if *at == 0 && pair.tag(id, tag).as_f64() == Some(1.) {
                *at = step;
            }
        }
    }
    assert_eq!(seen[0], seen[1] + 1, "{seen:?}");
}

/// The person has no cargo row, and blocks a beam all the same.
#[test]
fn a_walking_person_wakes_a_beam() {
    let doc = document(
        json!([station("reader", READER)]),
        json!([over("reader", "reader", 0.)]),
    );
    let mut pair = Pair::new(&doc, 60);
    for _ in 0..10 {
        pair.step();
    }
    assert!(asleep(&pair.resting, "reader"));
    for (z, clear) in [(5., true), (0., false), (0., false), (5., true)] {
        pair.each(|w| {
            assert!(
                w.control(&json!({"type":"setPilotBody","position":[0,0,z]}))
                    .unwrap()
            )
        });
        for _ in 0..90 {
            pair.step();
        }
        let gap = pair.tag("reader", "Gap").as_f64().unwrap();
        // The capsule is 0.3 m in radius and stands 0.8 m from the eye.
        assert!((gap - if clear { 1.6 } else { 0.5 }).abs() < 0.02, "{gap}");
        assert!(asleep(&pair.resting, "reader"));
    }
    pair.each(|w| {
        w.control(&json!({"type":"setPilotBody","position":null}))
            .unwrap();
    });
    pair.step();
}

/// An empty scale sleeps. The first touch wakes it, and it reads the case's
/// weight once the case has settled.
#[test]
fn a_scale_sleeps_until_a_case_lands_on_it() {
    let scale = json!({"id":"scale","name":"scale","behavior":r#"oip Scale {
            output kg: real = "Kg";
            component loadCell { link: "deck", tagParam: "kg" };
        }"#,"geometry":{"kind":"rig","joints":[],"links":[
            {"name":"deck","shape":{"kind":"box","size":[2,0.1,2]},"loadCell":true}]}});
    let doc = document(
        json!([scale]),
        json!([part("scale", "scale", 0., json!({})),
            {"id":"infeed","type":"part","packageId":"oip.box-spawner","position":[0,2,0],
                "rotationY":0,"params":{"boxesPerMinute":10,"runTag":"Feed"}}]),
    );
    let mut pair = Pair::new(&doc, 120);
    drive(&mut pair, &["Feed"]);
    for _ in 0..60 {
        pair.step();
    }
    assert!(asleep(&pair.resting, "scale"));
    pair.set(json!({"Feed":true}));
    let mut touched = false;
    for _ in 0..720 {
        pair.step();
        if !pair.resting.cargo.boxes.is_empty() {
            pair.set(json!({"Feed":false}));
        }
        touched |= pair.tag("scale", "Kg").as_f64().unwrap() > 0.;
    }
    assert!(touched);
    assert_eq!(pair.resting.cargo.boxes.len(), 1);
    let kg = pair.tag("scale", "Kg").as_f64().unwrap();
    let mass = pair.resting.cargo.mass(0).unwrap();
    assert!((kg - mass).abs() < 0.01 * mass, "{kg} of {mass}");
    // Lifted by hand it weighs nothing. Set down it touches the deck again
    // without having moved.
    let id = pair.resting.cargo.boxes[0].id;
    for (command, rests) in [("grabBody", true), ("releaseBody", false)] {
        pair.each(|w| assert!(w.control(&json!({"type":command,"bodyId":id})).unwrap()));
        for _ in 0..240 {
            pair.step();
        }
        let kg = pair.tag("scale", "Kg").as_f64().unwrap();
        let expected = if rests { 0. } else { mass };
        assert!((kg - expected).abs() < 0.01 * mass, "{command}: {kg}");
        assert_eq!(asleep(&pair.resting, "scale"), rests);
    }
}

/// A belt at a steady speed only counts. The PLC still reads every count and
/// pulse, and the belt runs down on the same step when it is stopped.
#[test]
fn a_steady_belt_sleeps_while_its_encoder_counts() {
    let belt = |id: &str, z: f64, params: Value| {
        let mut all = json!({"standHeight":0.8,"fpmUnits":false,"speed":1.3,"accelTime":0.5,
            "decelTime":0.5,"inchesPerPulse":4});
        all.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
        json!({"id":id,"type":"part","packageId":"oip.belt-conveyor","position":[0,0.8,z],
            "rotationY":0,"params":all})
    };
    let mut doc = document(
        json!([]),
        json!([
            belt("a", 0., json!({"runTag":"RunA","encoderTag":"OdoA","pulseTag":"PulseA","runningTag":"OnA"})),
            belt("b", 4., json!({"speedTag":"SpeedB","encoderTag":"OdoB"})),
            belt("plain", 8., json!({})),
            {"id":"infeed","type":"part","packageId":"oip.box-spawner","position":[0.4,1.3,0],
                "rotationY":0,"params":{"boxesPerMinute":30}},
        ]),
    );
    doc["stProgram"] = "VAR_INPUT OdoA : REAL; PulseA : BOOL; OdoB : REAL; END_VAR
        VAR_OUTPUT RunA : BOOL; SpeedB : REAL; Pulses : INT; SeenA : REAL; SeenB : REAL; END_VAR
        VAR n : INT; last : BOOL; END_VAR
        n := n + 1;
        RunA := n > 10 AND n <= 1010;
        SpeedB := 0.7;
        IF n > 800 THEN SpeedB := -0.4; END_IF;
        IF PulseA THEN Pulses := Pulses + 1; END_IF;
        SeenA := OdoA; SeenB := OdoB;"
        .into();
    let mut pair = Pair::general(&doc, 100);
    let ids = ["a", "b", "plain"];
    let mut slept = [0; 3];
    for _ in 0..1400 {
        pair.step();
        assert_eq!(pair.resting.outputs(), pair.awake.outputs());
        for (n, id) in slept.iter_mut().zip(ids) {
            *n += u32::from(asleep(&pair.resting, id));
        }
    }
    for (n, id) in slept.into_iter().zip(ids) {
        assert!(n > 1150, "{id} slept {n} of 1400 steps");
    }
    // 10 s at 1.3 m/s. The ramp up and the ramp down give and take the same.
    let travel = pair.tag("a", "OdoA").as_f64().unwrap();
    assert!((travel - 13.).abs() < 0.03, "{travel}");
    let pulses = pair.resting.outputs()["Pulses"].as_f64().unwrap();
    assert!((pulses - travel / 0.1016).abs() <= 1.5, "{pulses} pulses in {travel} m");
    // 8 s at 0.7 m/s, then 6 s at 0.4 m/s the other way.
    let travel = pair.tag("b", "OdoB").as_f64().unwrap();
    assert!((travel - 3.2).abs() < 0.4, "{travel}");
    assert_eq!(pair.tag("a", "OnA"), false);
}

/// Cases stand on a stopped belt until the solver puts them to rest. A belt
/// that starts has to wake them, whether it slept or not.
#[test]
fn a_belt_that_starts_again_carries_its_waiting_cases() {
    let mut doc = case_line(json!([]), &[]);
    doc["scene"]["parts"][0]["params"]["runTag"] = "Run".into();
    doc["scene"]["parts"][1]["params"]["runTag"] = "Feed".into();
    let mut pair = Pair::general(&doc, 100);
    drive(&mut pair, &["Run", "Feed"]);
    pair.set(json!({"Run":true,"Feed":true}));
    for _ in 0..350 {
        pair.step();
    }
    pair.set(json!({"Run":false,"Feed":false}));
    for _ in 0..1500 {
        pair.step();
    }
    assert_eq!(pair.resting.active_bodies(), 0);
    assert!(asleep(&pair.resting, "belt"));
    let at = |w: &World| f64::from(w.cargo.boxes.last().unwrap().pose[0]);
    let start = at(&pair.resting);
    pair.set(json!({"Run":true}));
    for _ in 0..100 {
        pair.step();
    }
    // One second at 1 m/s, less half of the 0.25 s it takes to get there: the
    // ramp reaches the rated 2 m/s in 0.5 s.
    let moved = at(&pair.resting) - start;
    assert!((0.85..0.9).contains(&moved), "{moved}");
}

/// A script that follows its own encoder runs on every step the belt moves. The
/// pulse is false on most of them, so the script looks settled in between.
#[test]
fn a_script_that_reads_its_encoder_stays_awake_with_the_belt() {
    let script = r#"oip Metered {
        input run: bool = "Run" { onlyWhenDriven: true };
        output running: bool = "On";
        output odo: real = "Odo";
        output pulse: bool = "Pulse";
        output pulses: dint = "Pulses";
        param length: number = 2;
        param width: number = 0.8;
        param speed: number = 0.5;
        param pitch: number = 0.1;
        component surfaceDrive { speedParam: "speed", runTagParam: "run", runningTagParam: "running" };
        component encoder { distanceTagParam: "odo", pulseTagParam: "pulse", pitchParam: "pitch" };
        edge came = rising(previous(pulse));
        state total: number = 0;
        next total = came ? total + 1 : total;
        write pulses = total;
    }"#;
    let package = json!({"id":"metered","name":"metered","behavior":script,
        "conveyor":{"bed":"straight","surface":"belt","speedParam":"speed"},
        "geometry":{"kind":"rig","joints":[],"links":[{"name":"deck","offset":[0,-0.05,0],
            "shape":{"kind":"box","size":[2,0.1,0.8]},"conveys":true}]}});
    let doc = document(json!([package]), json!([over("metered", "metered", 0.)]));
    let mut pair = Pair::new(&doc, 100);
    drive(&mut pair, &["Run"]);
    for (run, sleeps) in [(true, false), (false, true), (true, false)] {
        pair.set(json!({"Run":run}));
        for _ in 0..200 {
            pair.step();
        }
        assert_eq!(asleep(&pair.resting, "metered"), sleeps);
    }
    let [odo, pulses] = ["Odo", "Pulses"].map(|t| pair.tag("metered", t).as_f64().unwrap());
    assert!((odo / 0.1 - pulses).abs() <= 1.5 && odo > 1.5, "{odo} {pulses}");
}

/// A running belt looks at a case parked beside it. A part after the belt marks
/// the case, which wakes the belt once it has had its turn. The belt still
/// counts that step.
#[test]
fn a_belt_woken_after_its_turn_still_counts_the_step() {
    let script = r#"oip Eyed {
        output odo: real = "Odo";
        output pulse: bool = "Pulse";
        output seen: bool = "Seen";
        output valid: bool = "Valid";
        param key: string = "seen";
        param length: number = 2;
        param width: number = 0.8;
        param speed: number = 1;
        param pitch: number = 0.1;
        component surfaceDrive { speedParam: "speed" };
        component encoder { distanceTagParam: "odo", pulseTagParam: "pulse", pitchParam: "pitch" };
        component cargoMark { beam: "eye", markParam: "key", tagParam: "seen", validTagParam: "valid" };
    }"#;
    let eyed = json!({"id":"eyed","name":"eyed","behavior":script,
        "geometry":{"kind":"rig","joints":[],"links":[
            {"name":"deck","offset":[0,-0.05,0],"shape":{"kind":"box","size":[2,0.1,0.8]},
                "conveys":true},
            {"name":"eye","offset":[0,0.1,2.2],"shape":{"kind":"frame"},"beam":{"range":1.6}}]}});
    let mut doc = case_line(
        json!([eyed, station("marker", MARKER)]),
        &[over("marker", "marker", 0.4)],
    );
    let parts = doc["scene"]["parts"].as_array_mut().unwrap();
    parts[0]["params"]["runTag"] = "Run".into();
    parts[1]["params"]["runTag"] = "Feed".into();
    let mut belt = over("eyed", "eyed", 0.4);
    belt["position"][2] = json!(-3.);
    parts.insert(0, belt);
    let mut pair = Pair::new(&doc, 100);
    drive(&mut pair, &["Run", "Feed", "Mark"]);
    pair.set(json!({"Run":false,"Feed":true,"Mark":false}));
    while pair.resting.cargo.boxes.is_empty() {
        pair.step();
    }
    pair.set(json!({"Run":false,"Feed":false,"Mark":false}));
    for _ in 0..800 {
        pair.step();
    }
    assert!(asleep(&pair.resting, "eyed"));
    assert_eq!(pair.tag("eyed", "Seen"), false);
    pair.set(json!({"Run":false,"Feed":false,"Mark":true}));
    let mut woken = 0;
    for _ in 0..50 {
        pair.step();
        woken += u32::from(!asleep(&pair.resting, "eyed"));
    }
    assert_eq!(pair.tag("eyed", "Seen"), true);
    assert_eq!(pair.tag("eyed", "Valid"), true);
    assert!((1..5).contains(&woken), "{woken}");
}

/// A case that is put somewhere else in one step passes no sensor on the way.
/// The one it left and the one it reached both have to wake, and so does the
/// one it stands in when it is taken away.
#[test]
fn a_case_moved_by_hand_wakes_the_sensors_at_both_ends() {
    let on_floor = |id: &str, package: &str, x: f64, params: Value| {
        json!({"id":id,"type":"part","packageId":package,"position":[x,0,0],"rotationY":0,
            "params":params})
    };
    // Parts that share an output signal stay awake, so each has its own names.
    let mut other = READER.to_owned();
    for tag in ["Gap", "Seen", "Valid", "Items", "Marked", "Passed"] {
        other = other.replace(&format!("\"{tag}\""), &format!("\"{tag}2\""));
    }
    let doc = document(
        json!([station("reader", READER), station("other", &other)]),
        json!([
            on_floor("here", "reader", 0., json!({})),
            on_floor("there", "other", 5., json!({})),
            {"id":"infeed","type":"part","packageId":"oip.box-spawner","position":[0,0.6,0],
                "rotationY":0,"params":{"boxesPerMinute":30,"runTag":"Feed"}},
            on_floor("end", "oip.despawner", 5., json!({"blockTag":"Block"})),
        ]),
    );
    let mut pair = Pair::new(&doc, 100);
    drive(&mut pair, &["Feed", "Block"]);
    pair.set(json!({"Feed":true,"Block":true}));
    while pair.resting.cargo.boxes.is_empty() {
        pair.step();
    }
    pair.set(json!({"Feed":false,"Block":true}));
    let settle = |pair: &mut Pair, items: [f64; 2]| {
        for _ in 0..400 {
            pair.step();
        }
        for ((id, tag), n) in [("here", "Items"), ("there", "Items2")].into_iter().zip(items) {
            assert_eq!(pair.tag(id, tag).as_f64(), Some(n), "{id}");
            assert!(asleep(&pair.resting, id), "{id} with {n}");
        }
    };
    settle(&mut pair, [1., 0.]);
    let move_across = |pair: &mut Pair| {
        let item = pair.resting.cargo.boxes.last().unwrap();
        let (id, y) = (item.id, f64::from(item.pose[1]));
        for command in [
            json!({"type":"grabBody","bodyId":id}),
            json!({"type":"setGrabbedPose","bodyId":id,"position":[5,y,0],"quat":[0,0,0,1]}),
        ] {
            pair.each(|w| assert!(w.control(&command).unwrap()));
        }
        for _ in 0..20 {
            pair.step();
        }
        pair.each(|w| assert!(w.control(&json!({"type":"releaseBody","bodyId":id})).unwrap()));
    };
    move_across(&mut pair);
    settle(&mut pair, [0., 1.]);
    // Taken from before another case in the list, then as the last one.
    pair.set(json!({"Feed":true,"Block":true}));
    while pair.resting.cargo.boxes.len() < 2 {
        pair.step();
    }
    pair.set(json!({"Feed":false,"Block":true}));
    settle(&mut pair, [1., 1.]);
    pair.set(json!({"Feed":false,"Block":false}));
    settle(&mut pair, [1., 0.]);
    pair.set(json!({"Feed":false,"Block":true}));
    pair.step();
    move_across(&mut pair);
    settle(&mut pair, [0., 1.]);
    pair.set(json!({"Feed":false,"Block":false}));
    settle(&mut pair, [0., 0.]);
    assert!(pair.resting.cargo.boxes.is_empty());
}

/// A new case has not moved yet when the parts after its spawner run, so only
/// its arrival can wake a sensor that stands around it.
#[test]
fn a_case_that_appears_in_front_of_a_sleeping_sensor_is_read_on_that_step() {
    let on_floor = |id: &str, package: &str, x: f64, params: Value| {
        json!({"id":id,"type":"part","packageId":package,"position":[x,0,0],"rotationY":0,
            "params":params})
    };
    let mut other = READER.to_owned();
    for tag in ["Gap", "Seen", "Valid", "Items", "Marked", "Passed"] {
        other = other.replace(&format!("\"{tag}\""), &format!("\"{tag}2\""));
    }
    let doc = document(
        json!([station("reader", READER), station("other", &other)]),
        json!([
            {"id":"infeed","type":"part","packageId":"oip.box-spawner","position":[0,0.3,0],
                "rotationY":0,"params":{"boxesPerMinute":30,"runTag":"Feed"}},
            on_floor("here", "reader", 0., json!({})),
            on_floor("away", "other", 5., json!({})),
        ]),
    );
    let mut pair = Pair::new(&doc, 100);
    drive(&mut pair, &["Feed"]);
    pair.set(json!({"Feed":false}));
    for _ in 0..50 {
        pair.step();
    }
    pair.set(json!({"Feed":true}));
    let mut waited = 0;
    while pair.resting.cargo.boxes.is_empty() {
        assert!(asleep(&pair.resting, "here") && asleep(&pair.resting, "away"));
        assert_eq!(pair.tag("here", "Items").as_f64(), Some(0.));
        pair.step();
        waited += 1;
        assert!(waited < 400, "no case appeared");
    }
    // The case stands in the zone and across the beam from its first step.
    assert_eq!(pair.tag("here", "Items").as_f64(), Some(1.));
    let half = pair.resting.cargo.boxes[0].half[2];
    let gap = pair.tag("here", "Gap").as_f64().unwrap();
    assert!((gap - (0.8 - half)).abs() < 0.01, "{gap} with half {half}");
    assert!(asleep(&pair.resting, "away"));
    for _ in 0..100 {
        pair.step();
    }
    pair.same_state();
}

const FEEDER: &str = r#"oip Feeder {
    input on: bool = "On";
    param period: number = 1;
    param item: string = "oip.box" { product: true };
    param again: number = 100000;
    output go: bool = "Go";
    output made: int = "Made";
    timer due = after(period, on && !previous(go));
    write go = due;
    component spawner { productParam: "item", intervalParam: "again", offset: [0, 0.3, 0],
        runFrom: "go", countTagParam: "made" };
}"#;

/// The script decides when a spawner releases. Between two cases the part sleeps, and the spawner's own
/// timer starts again from zero each time the script switches it on.
#[test]
fn a_spawner_its_script_holds_off_sleeps_between_cases() {
    let hz = 100;
    let doc = document(
        json!([box_package("feeder", FEEDER)]),
        json!([part("feeder", "feeder", 0., json!({}))]),
    );
    let mut pair = Pair::new(&doc, hz);
    drive(&mut pair, &["On"]);
    let mut slept = 0;
    // Off for a second, on for 5.5 s, then off again.
    for step in 0..900 {
        match step {
            100 => pair.set(json!({"On":true})),
            650 => pair.set(json!({"On":false})),
            _ => (),
        }
        pair.step();
        slept += u32::from(asleep(&pair.resting, "feeder"));
        assert_eq!(pair.resting.products(), pair.awake.products(), "step {step}");
    }
    // One case a second, each a few steps late since the script sees its own release a step later.
    assert_eq!(pair.tag("feeder", "Made").as_f64(), Some(5.));
    assert_eq!(pair.resting.products(), 5);
    assert!(slept > 800, "slept {slept} of 900 steps");
    pair.same_state();
}

/// A spawner that is switched on counts down to its next case on every step.
#[test]
fn a_running_spawner_stays_awake_until_it_is_switched_off() {
    let script = FEEDER
        .replace("again: number = 100000", "again: number = 0.5")
        .replace("write go = due;", "write go = on;");
    let doc = document(
        json!([box_package("feeder", &script)]),
        json!([part("feeder", "feeder", 0., json!({}))]),
    );
    let mut pair = Pair::new(&doc, 100);
    drive(&mut pair, &["On"]);
    for step in 0..600 {
        match step {
            0 | 400 => pair.set(json!({"On":true})),
            220 => pair.set(json!({"On":false})),
            _ => (),
        }
        pair.step();
        let on = (2..220).contains(&step) || step > 401;
        if on || (230..400).contains(&step) {
            assert_eq!(asleep(&pair.resting, "feeder"), !on, "step {step}");
        }
    }
    // A case at once and then one each half second: five in 2.2 s and four in the last 2 s.
    assert_eq!(pair.tag("feeder", "Made").as_f64(), Some(9.));
    pair.same_state();
}

/// Copies of a part often keep the default names of their signals. No controller reads these, so the
/// copies sleep, and each still works with its own readings.
#[test]
fn copies_with_the_same_signal_names_sleep_when_no_controller_reads_them() {
    let doc = case_line(
        json!([station("reader", READER)]),
        &[over("first", "reader", 1.5), over("last", "reader", 2.6)],
    );
    let mut pair = Pair::new(&doc, 100);
    let names = ["Gap", "Seen", "Items", "Passed"];
    let mut slept = [0; 2];
    let mut apart = false;
    for step in 0..2000 {
        pair.step();
        for (n, id) in slept.iter_mut().zip(["first", "last"]) {
            *n += u32::from(asleep(&pair.resting, id));
        }
        let read = pair.resting.read_tags(&names);
        assert_eq!(read, pair.awake.read_tags(&names), "step {step}");
        for name in names {
            assert_eq!(read[name], pair.tag("last", name), "{name} at step {step}");
        }
        apart |= pair.tag("first", "Items") != pair.tag("last", "Items");
    }
    assert!(apart, "the readers never saw different cases");
    assert!(slept.iter().all(|&n| n > 800), "slept {slept:?} of 2000 steps");
    // A case every 2 s. The first one reaches the readers 1.1 m apart about 1.5 s and 2.6 s after the start,
    // and each reader also counts its empty start as an edge.
    for (id, cases) in [("first", 10.), ("last", 9.)] {
        let passed = pair.tag(id, "Passed").as_f64().unwrap() - 1.;
        assert!((passed - cases).abs() <= 1., "{id} counted {passed}");
    }
    pair.same_state();
}

/// The same copies with a controller that reads the shared count: the last one decides it on every step.
#[test]
fn copies_that_share_a_signal_a_controller_reads_stay_awake() {
    let mut doc = case_line(
        json!([station("reader", READER)]),
        &[over("first", "reader", 1.5), over("last", "reader", 2.6)],
    );
    doc["stProgram"] = "VAR_INPUT Passed : DINT; END_VAR VAR_OUTPUT Count : DINT; END_VAR Count := Passed;".into();
    let mut pair = Pair::new(&doc, 100);
    let mut before = Value::Null;
    for step in 0..1200 {
        pair.step();
        assert_eq!(pair.resting.outputs(), pair.awake.outputs());
        for id in ["first", "last"] {
            assert!(step < 3 || !asleep(&pair.resting, id), "{id} slept at step {step}");
        }
        if step > 3 {
            let count = &pair.resting.outputs()["Count"];
            assert_eq!(count.as_f64(), before.as_f64(), "step {step}");
        }
        before = pair.tag("last", "Passed");
    }
    assert!(before.as_f64() > Some(2.));
}

/// Three copies of a gate that only asks whether its zone holds cargo, beside a belt that never stops, and one
/// that counts. A case is in the zone for about 1.1 s of each 2 s, and moves on every step of it.
#[test]
fn a_part_that_asks_only_whether_its_zone_is_taken_sleeps_while_a_case_moves_through() {
    let gate = |id: &str, port: &str| {
        let kind = if port == "countTagParam" { "int" } else { "bool" };
        let script = format!(
            "oip Gate {{ output held: {kind} = \"Held\"; component zoneSensor {{ zone: \"area\", {port}: \"held\" }}; }}"
        );
        json!({"id":id,"name":id,"behavior":script,"geometry":{"kind":"rig","joints":[],"links":[
            {"name":"housing","offset":[0,0.9,0],"shape":{"kind":"box","size":[0.1,0.1,0.1]}},
            {"name":"area","offset":[0,0.2,0],"shape":{"kind":"frame"},"zone":{"size":[1,0.6,1.5]}}]}})
    };
    let doc = case_line(
        json!([gate("asks", "presentTagParam"), gate("counts", "countTagParam")]),
        &[
            over("a", "asks", 2.),
            over("b", "asks", 2.),
            over("c", "asks", 3.),
            over("n", "counts", 2.),
            json!({"id":"end","type":"part","packageId":"oip.despawner","position":[5,0,0],"rotationY":0,"params":{}}),
        ],
    );
    let mut pair = Pair::new(&doc, 100);
    let (mut slept, mut changes, mut last) = ([0; 2], 0, false);
    for step in 0..1500 {
        pair.step();
        let held = pair.tag("a", "Held") == true;
        assert_eq!(held, pair.tag("b", "Held") == true);
        assert_eq!(held, pair.tag("n", "Held").as_f64() > Some(0.));
        changes += u32::from(held != last);
        last = held;
        // The zone is 1 m long about x = 2 and holds a case whose centre is in it. The part read it one step ago.
        let centre = |edge: f64| {
            let boxes = &pair.resting.cargo.boxes;
            boxes.iter().any(|b| (f64::from(b.pose[0]) - 2.).abs() < edge)
        };
        assert!(!held || centre(0.53), "nothing is there on step {step}");
        assert!(held || !centre(0.47), "a case is there on step {step}");
        if held {
            for (n, id) in slept.iter_mut().zip(["a", "n"]) {
                *n += u32::from(asleep(&pair.resting, id));
            }
        }
    }
    assert!((8..=16).contains(&changes), "{changes} changes");
    assert!(slept[0] > 300, "slept {} steps with a case in the zone", slept[0]);
    // The count is read again whenever the case moves. It can fall asleep after a visit and wake before the next.
    assert!(slept[1] * 3 < slept[0], "{slept:?}");
    pair.same_state();
}
