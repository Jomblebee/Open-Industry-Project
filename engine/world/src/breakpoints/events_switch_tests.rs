//! The page's facts switch (`facts` in the breakpoint config) only changes what is observed.
use crate::World;
use serde_json::{Value, json};

const CATALOG: &[u8] = include_bytes!("../../web/catalog.json");
const HZ: u64 = 60;
const STEPS: u64 = 900;

/// A short belt that a feed fills every 2 s, with an eye over it. Each carton falls off the
/// far end, so the run has drops to report. `product` "" gives the guided solver.
fn line(product: &str) -> World {
    let catalog: Value = serde_json::from_slice(CATALOG).unwrap();
    let ids = ["oip.belt-conveyor", "oip.box-spawner", "oip.diffuse-sensor"];
    let packages: Vec<_> = catalog["binding"]["catalog"]["contact"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pkg| ids.iter().any(|id| pkg["id"] == *id))
        .map(|pkg| json!({"id":pkg["id"],"signature":pkg["signature"]}))
        .collect();
    let parts = json!([
        {"type":"part","id":"BC1","packageId":ids[0],"position":[0,1,0],"rotationY":0,
            "params":{"segments":[[3,0]],"width":0.6,"fpmUnits":false,"speed":0.5}},
        {"type":"part","id":"feed","packageId":ids[1],"position":[0.6,1.5,0],"rotationY":0,
            "params":{"conveyorId":"BC1","length":0.4,"width":0.3,"height":0.3,"boxesPerMinute":30,
                "productSettings":product,"fixedRate":true}},
        {"type":"part","id":"PE1","packageId":ids[2],"position":[1.5,0.98,0.4],
            "rotationY":std::f64::consts::PI,"params":{"maxRange":0.8}},
    ]);
    let scene = json!({"version":catalog["binding"]["scene"]["version"],"parts":parts,"packages":packages});
    let plan = crate::compile_project(CATALOG, &json!({"scene":scene,"packages":[]}), HZ as u32).unwrap();
    let mut world = World::from_plan(plan).unwrap();
    // As a live session starts (session.rs `Run::new`).
    world.collect_flow_facts();
    world
}

fn facts_switch(world: &mut World, on: bool, kinds: &[&str]) {
    world
        .configure_breakpoints(&json!({"kinds":kinds,"stallSeconds":3,"facts":on}))
        .unwrap();
}

/// Steps the run, calling `at` before each step, and returns every fact reported.
fn run(mut world: World, mut at: impl FnMut(&mut World, u64)) -> (Vec<Value>, Vec<[f32; 7]>, i32) {
    let mut facts = Vec::new();
    let mut poses = Vec::new();
    for step in 0..STEPS {
        at(&mut world, step);
        world.step().unwrap();
        world.check_breakpoints();
        poses.extend(world.motion().map(|(_, pose)| *pose));
        facts.extend(world.drain_events().0);
    }
    world.finish_flow();
    facts.extend(world.drain_events().0);
    (facts, poses, world.hashes().unwrap().0)
}

fn key(fact: &Value) -> String {
    format!("{} {} {}", fact["kind"], fact["t"], fact["cargo"])
}

#[test]
fn the_facts_switch_moves_nothing_and_reports_only_real_facts_from_when_it_is_on() {
    for product in ["", r#"{"cargoModel":"softParcel"}"#] {
        let (all, poses, hash) = run(line(product), |_, _| {});
        assert!(all.iter().any(|f| f["kind"] == "dropped"), "{product}: the line drops cartons: {all:?}");

        // Off from the start: the same motion and no facts.
        let (none, off_poses, off_hash) = run(line(product), |w, step| {
            if step == 0 {
                facts_switch(w, false, &[]);
                assert!(!w.collects_flow_facts());
            }
        });
        assert_eq!(off_poses, poses, "{product}: poses with facts off");
        assert_eq!(off_hash, hash, "{product}: world hash with facts off");
        assert!(none.is_empty(), "{product}: {none:?}");

        // On, off at 2.5 s, on again at 6.5 s: the facts before the gap, and after it only
        // facts the run that never stopped watching also reports.
        let (off_at, on_at) = (150, 390);
        let (gapped, gap_poses, gap_hash) = run(line(product), |w, step| {
            if step == off_at {
                facts_switch(w, false, &[]);
            } else if step == on_at {
                facts_switch(w, true, &[]);
                assert!(w.collects_flow_facts());
            }
        });
        assert_eq!(gap_poses, poses, "{product}: poses with facts switched");
        assert_eq!(gap_hash, hash, "{product}: world hash with facts switched");
        let (off_t, on_t) = (off_at as f64 / HZ as f64, on_at as f64 / HZ as f64);
        let known: std::collections::HashSet<_> = all.iter().map(key).collect();
        for fact in &gapped {
            let t = fact["t"].as_f64().unwrap();
            assert!(t <= off_t || t >= on_t, "{product}: a fact inside the gap: {fact}");
            assert!(known.contains(&key(fact)), "{product}: a fact the full run does not have: {fact}");
        }
        let later: Vec<_> = all
            .iter()
            .filter(|f| f["kind"] == "dropped" && f["t"].as_f64().unwrap() >= on_t + 1.)
            .map(key)
            .collect();
        assert!(!later.is_empty(), "{product}: the line drops after the gap");
        let seen: std::collections::HashSet<_> = gapped.iter().map(key).collect();
        for k in &later {
            assert!(seen.contains(k), "{product}: a drop after the gap is missing: {k}");
        }
    }
}

#[test]
fn turning_facts_off_keeps_a_breakpoints_own_kind() {
    let product = r#"{"cargoModel":"softParcel"}"#;
    let drops = |facts: Vec<Value>| -> Vec<String> {
        facts.iter().filter(|f| f["kind"] == "dropped").map(key).collect()
    };
    let (all, _, _) = run(line(product), |w, step| {
        if step == 0 {
            facts_switch(w, true, &["dropped"]);
        }
    });
    let (watched, _, _) = run(line(product), |w, step| {
        if step == 0 {
            facts_switch(w, true, &["dropped"]);
        } else if step == 100 {
            facts_switch(w, false, &["dropped"]);
        }
    });
    assert!(!drops(all.clone()).is_empty());
    assert_eq!(drops(watched.clone()), drops(all));
    assert!(watched.iter().all(|f| f["kind"] == "dropped" || f["t"].as_f64().unwrap() <= 100. / HZ as f64));
}
