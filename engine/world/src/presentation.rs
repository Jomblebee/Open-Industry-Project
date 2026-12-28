//! Editor samples are independent of the platform's renderer and transport.
pub(crate) mod columns;
use crate::{Dressing, Tags, World};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Default)]
struct Drive {
    speed: Option<f64>,
    time: f64,
    travel: f64,
    distance: f64,
    reverse: bool,
}

impl Drive {
    // Commands take effect at the beginning of their step. Integrate at
    // every speed change even when the editor misses several commands.
    fn update(&mut self, speed: f64, time: f64) -> bool {
        if self.speed == Some(speed) {
            return false;
        }
        let previous = self.speed.replace(speed).unwrap_or(0.);
        let delta = previous * (time - self.time);
        self.time = time;
        self.travel += delta;
        self.distance += delta.abs();
        self.reverse = (if speed == 0. { previous } else { speed }) < 0.;
        true
    }

    fn row(&self) -> Value {
        json!({"time":self.time, "travel":self.travel, "distance":self.distance, "reverse":self.reverse})
    }

    fn matches(&self, row: &Value) -> bool {
        row["time"].as_f64() == Some(self.time)
            && row["travel"].as_f64() == Some(self.travel)
            && row["distance"].as_f64() == Some(self.distance)
            && row["reverse"] == self.reverse
    }
}

/// Keep belt travel at solver frequency, including between UI frames.
#[derive(Default)]
pub struct Presentation {
    drives: Vec<Drive>,
    editor: Editor,
}

impl Presentation {
    /// A live editor decodes changed cells in stable tag banks.
    pub fn compact_io(&mut self) {
        self.editor.tag_changes = Some(Vec::new());
    }

    pub fn track(&mut self, world: &World) -> bool {
        let start = world.steps().saturating_sub(1) as f64 / world.hz() as f64;
        self.drives
            .resize_with(world.frames().len(), Drive::default);
        let mut changed = false;
        for ((_, frame), drive) in world.frames().zip(&mut self.drives) {
            if let Some(speed) = frame.speed
                && drive.update(speed, start)
            {
                changed = true;
            }
        }
        self.editor.drives_changed |= changed;
        changed
    }

    /// Belt travel at the last tracked step, for a keyframe.
    pub fn drives(&self) -> ReviewMotion {
        ReviewMotion(self.drives.clone())
    }

    /// Continue from an earlier step. The next sample needs a new layout.
    pub fn rewind(&mut self, drives: ReviewMotion) {
        self.drives = drives.0;
        self.editor.drives_changed = true;
    }

    /// The editor's sample, and with a new layout the places of links and beams in the native motion stream.
    pub fn emit(&mut self, world: &World, layout: u32, header: &mut Value) -> Vec<f32> {
        let fresh = self.editor.layout != layout;
        let poses = self.emit_records(world, layout, header);
        if fresh {
            world.publish_links(header);
        }
        poses
    }

    /// The editor's sample for a page that takes link poses and beams from the records. It has no motion stream.
    pub fn emit_records(&mut self, world: &World, layout: u32, header: &mut Value) -> Vec<f32> {
        self.editor.emit(world, layout, &self.drives, header)
    }
}

/// Review builds one independent sample. It has no access to the running
/// publisher or its shared motion stream.
#[derive(Clone, Default)]
pub struct ReviewMotion(Vec<Drive>);
impl ReviewMotion {
    pub fn track(&mut self, world: &World) {
        self.0.resize_with(world.frames().len(), Drive::default);
        let start = world.steps().saturating_sub(1) as f64 / world.hz() as f64;
        for ((_, frame), drive) in world.frames().zip(&mut self.0) {
            if let Some(speed) = frame.speed {
                drive.update(speed, start);
            }
        }
    }
    pub fn sample(&self, world: &World, variables: &[String]) -> (Value, Vec<f32>) {
        let (mut header, poses) = self.frame(world);
        let mut plc = world.plc_frame(variables.is_empty()).unwrap_or_default();
        if !variables.is_empty() && !plc.is_null() {
            let watch = variables
                .iter()
                .filter_map(|name| world.plc_watch(name).map(|value| (name.clone(), value)))
                .collect();
            plc["watch"] = Value::Object(watch);
        }
        header["plc"] = plc;
        (header, poses)
    }
    pub(crate) fn frame(&self, world: &World) -> (Value, Vec<f32>) {
        let mut header = json!({"type":"frame","count":world.products(),"simTime":world.steps() as f64/world.hz() as f64,
            "step":world.steps()});
        let poses = Editor::default().emit(world, 1, &self.0, &mut header);
        world.publish_links(&mut header);
        (header, poses)
    }
}

#[derive(Default)]
struct Editor {
    layout: u32,
    poses: Vec<[f32; 7]>,
    records: Tags,
    tag_changes: Option<Vec<usize>>,
    drives_changed: bool,
    beams: Vec<(f64, [f64; 3], bool)>,
    /// The parts that had a marked beam at the last sample.
    marked: HashSet<String>,
    /// The cargo shapes the page holds.
    shapes: Tags,
    dressings: Vec<Dressing>,
}

/// The machine columns sent as records, in the order of `columns`.
const FIELDS: [&str; 6] = ["joints", "subPoses", "lamps", "displays", "values", "copySpeeds"];

fn columns(f: &crate::Frame) -> [&crate::frame::Fields; 6] {
    [&f.joints, &f.sub_poses, &f.lamps, &f.displays, &f.values, &f.copy_speeds]
}

fn yaw(fwd: [f64; 3]) -> f64 {
    (-fwd[2]).atan2(fwd[0])
}

/// The beamHits rows of the parts `wanted` accepts.
fn beam_rows(world: &World, wanted: impl Fn(&str) -> bool) -> Value {
    let mut rows = Value::Object(Tags::new());
    for (id, name, distance, color, hit) in world.motion_beams() {
        if wanted(id) {
            rows[id][name] = json!({"distance":distance, "color":color, "hit":hit});
        }
    }
    for (id, name, marks) in world.beam_marks() {
        if wanted(id) {
            rows[id][name]["marks"] = Value::Object(marks.clone());
        }
    }
    rows
}

/// Send the rows of a column that differ from the page's, and drop the ones that are gone. Rows are compared
/// before any JSON is built, since most are constant. A column the page lacks is sent whole.
fn update<'a, R>(
    records: &mut Tags,
    header: &mut Value,
    field: &str,
    rows: impl Iterator<Item = (&'a str, R)> + Clone,
    same: impl Fn(&Value, &R) -> bool,
    build: impl Fn(&R) -> Value,
) {
    let Some(Value::Object(stored)) = records.get_mut(field) else {
        let whole: Tags = rows.map(|(id, row)| (id.to_owned(), build(&row))).collect();
        header[field] = Value::Object(whole.clone());
        records.insert(field.into(), Value::Object(whole));
        return;
    };
    let mut set = Tags::new();
    let mut count = 0;
    for (id, row) in rows.clone() {
        count += 1;
        if !stored.get(id).is_some_and(|last| same(last, &row)) {
            let row = build(&row);
            stored.insert(id.to_owned(), row.clone());
            set.insert(id.to_owned(), row);
        }
    }
    let mut drop = Vec::new();
    if stored.len() != count {
        let live: HashSet<&str> = rows.map(|(id, _)| id).collect();
        stored.retain(|id, _| {
            let keep = live.contains(id.as_str());
            if !keep {
                drop.push(id.clone());
            }
            keep
        });
    }
    if !set.is_empty() || !drop.is_empty() {
        header["recordPatches"][field] = json!({"set": set, "drop": drop});
    }
}

impl World {
    pub(crate) fn publish_links(&self, header: &mut Value) {
        let mut links = Tags::new();
        let mut start = 0;
        for (part, poses) in self.motion_links() {
            links.insert(part.to_owned(), json!([start, poses.len()]));
            start += poses.len();
        }
        header["nativeLinks"] = Value::Object(links);
        header["nativeBeams"] = json!(
            self.motion_beams()
                .map(|(part, name, ..)| (part, name))
                .collect::<Vec<_>>()
        );
    }
}

impl Editor {
    fn emit(
        &mut self,
        world: &World,
        layout: u32,
        drives: &[Drive],
        header: &mut Value,
    ) -> Vec<f32> {
        // The ring can change layout between editor samples. Compare with
        // the last delivered layout, never with the preceding solver step.
        let changed = self.layout != layout;
        if changed {
            self.layout = layout;
            let Value::Object(mut columns) = world.motion_layout() else {
                unreachable!()
            };
            if let Some(Value::Object(shapes)) = columns.shift_remove("shapeRefs") {
                self.shapes(shapes, header);
            }
            header.as_object_mut().unwrap().extend(columns);
            self.poses.resize(world.products(), [0.; 7]);
        }
        let mut payload = Vec::new();
        let mut rows = Vec::new();
        for (i, (_, pose)) in world.motion().enumerate() {
            if changed || self.poses[i] != *pose {
                self.poses[i] = *pose;
                payload.extend_from_slice(pose);
                if !changed {
                    rows.push(i);
                }
            }
        }
        if !changed && rows.len() < world.products() {
            header["poseRows"] = json!(rows);
        }
        let films = world.dressings();
        if changed {
            header["dressings"] = json!(films);
            films.clone_into(&mut self.dressings);
        } else if films != self.dressings {
            let mut updates = Vec::new();
            for (i, film) in films.iter().enumerate() {
                if let Some(previous) = self.dressings.get_mut(i) {
                    if previous == film {
                        continue;
                    }
                    previous.clone_from(film);
                } else {
                    self.dressings.push(film.clone());
                }
                updates.push((i, film));
            }
            self.dressings.truncate(films.len());
            header["dressingsPatch"] = json!({"length": films.len(), "changed": updates});
        }
        self.records(world, drives, header, changed);
        let mut surfaces = Vec::new();
        world.for_each_parcel(|id, vertices| {
            surfaces.push((id, vertices.len()));
            payload.extend_from_slice(vertices);
        });
        if !surfaces.is_empty() {
            header["surfaces"] = json!(surfaces);
        }
        payload
    }

    /// Send the shapes the page lacks. It keeps the shapes of products that left until they outnumber the live
    /// ones, and then gets the table whole.
    fn shapes(&mut self, now: Tags, header: &mut Value) {
        let mut added = Tags::new();
        for (key, shape) in &now {
            if self.shapes.get(key) != Some(shape) {
                added.insert(key.clone(), shape.clone());
            }
        }
        let kept = self.shapes.len() + added.len();
        if self.shapes.is_empty() || kept > now.len() * 2 + 64 {
            header["shapeRefs"] = Value::Object(now.clone());
            self.shapes = now;
        } else if !added.is_empty() {
            self.shapes.extend(added.clone());
            header["shapeRefsNew"] = Value::Object(added);
        }
    }

    /// Send the beamHits rows of the parts whose readings or marks changed. Marks can change while the distance
    /// and color stay constant, including when the last mark clears.
    fn beams(&mut self, world: &World, header: &mut Value, layout_changed: bool) {
        let before = self.beams.len();
        let mut moved: HashSet<&str> = HashSet::new();
        let mut n = 0;
        for (id, _, distance, color, hit) in world.motion_beams() {
            let reading = (distance, color, hit);
            match self.beams.get_mut(n) {
                Some(last) if *last == reading => {}
                Some(last) => {
                    *last = reading;
                    moved.insert(id);
                }
                None => self.beams.push(reading),
            }
            n += 1;
        }
        self.beams.truncate(n);
        let marked: HashSet<String> = world.beam_marks().map(|(id, ..)| id.to_owned()).collect();
        let last_marked = std::mem::replace(&mut self.marked, marked);
        // Readings are compared by place. A layout can put another beam in a place.
        let known = |rows: &Value| {
            before == n
                && (!layout_changed || world.motion_beams().all(|(id, name, ..)| rows[id].get(name).is_some()))
        };
        if !self.records.get("beamHits").is_some_and(known) {
            return self.replace(header, "beamHits", beam_rows(world, |_| true));
        }
        let wanted = |id: &str| moved.contains(id) || self.marked.contains(id) || last_marked.contains(id);
        if moved.is_empty() && self.marked.is_empty() && last_marked.is_empty() {
            return;
        }
        let Value::Object(mut set) = beam_rows(world, wanted) else {
            unreachable!("beam rows are an object")
        };
        let stored = self.records["beamHits"].as_object_mut().unwrap();
        set.retain(|id, row| stored.get(id) != Some(row));
        if !set.is_empty() {
            stored.extend(set.clone());
            header["recordPatches"]["beamHits"] = json!({"set": set, "drop": []});
        }
    }

    /// Compare a column built whole with the page's, and send the difference.
    fn replace(&mut self, header: &mut Value, field: &str, now: Value) {
        let rows = now.as_object().unwrap();
        let rows = rows.iter().map(|(id, row)| (id.as_str(), row));
        update(&mut self.records, header, field, rows, |last, row| last == *row, |row| (*row).clone());
    }

    // Products come and go many times a second in a large line. A new layout of products says nothing about
    // the parts, so each record column finds its own changes. An absent column retains its last snapshot.
    fn records(&mut self, world: &World, drives: &[Drive], header: &mut Value, layout_changed: bool) {
        columns::tags(world, &mut self.records, header, self.tag_changes.as_mut());
        for (i, field) in FIELDS.into_iter().enumerate() {
            let rows = world
                .frames()
                .map(|(id, frame)| (id, columns(frame)[i]))
                .filter(|(_, row)| !row.is_empty());
            update(
                &mut self.records,
                header,
                field,
                rows,
                |last, row| last.as_object().is_some_and(|last| last.iter().eq(row.iter())),
                |row| Value::Object((*row).clone().into_iter().collect()),
            );
        }
        let placed = world.frames().filter_map(|(id, frame)| Some((id, (frame.pos?, frame.fwd?))));
        update(
            &mut self.records,
            header,
            "basePoses",
            placed,
            |last, (pos, fwd)| {
                last["yaw"].as_f64() == Some(yaw(*fwd)) && (0..3).all(|i| last["pos"][i].as_f64() == Some(pos[i]))
            },
            |(pos, fwd)| json!({"pos":pos, "yaw":yaw(*fwd)}),
        );
        let moving = world
            .frames()
            .zip(drives)
            .filter_map(|((id, frame), drive)| Some((id, (frame.speed?, drive))));
        let known = self.records.get("conveyorSpeeds").and_then(Value::as_object).map(Tags::len);
        if std::mem::take(&mut self.drives_changed) || layout_changed || known != Some(moving.clone().count()) {
            update(
                &mut self.records,
                header,
                "conveyorSpeeds",
                moving.clone(),
                |last, (speed, _)| last.as_f64() == Some(*speed),
                |(speed, _)| (*speed).into(),
            );
            update(
                &mut self.records,
                header,
                "conveyorMotion",
                moving,
                |last, (_, drive)| drive.matches(last),
                |(_, drive)| drive.row(),
            );
        }
        self.beams(world, header, layout_changed);
        let mut marks = Tags::new();
        for (id, tags) in world.product_marks() {
            marks.insert(id.to_owned(), Value::Object(tags.clone()));
        }
        self.replace(header, "marks", Value::Object(marks));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factory() -> World {
        let mut floor = [0f32; 25];
        floor[6] = 1.;
        floor[18] = 1.;
        floor[21..24].copy_from_slice(&[2., 0.1, 2.]);
        let product = json!({
            "kind":0,"product":"box","caps":0,"half":[0.25,0.25,0.25],
            "color":[1,0,0],"mass":3,"friction":0.5,"sensor":[],
            "pieces":[{"pose":[0,0,0,0,0,0,1],"geometry":[0,0,0.25,0.25,0.25,0]}]
        });
        let feed = json!({
            "id":"feed","run":"run","count":"made","pos":[1,1,0],"fwd":[1,0,0],
            "offset":[0,0,0],"yaw":0,"floor":-0.25,"periodSec":1,"disabled":false,
            "rearm":false,"keepSpacing":true,"spec":product
        });
        World::from_plan(json!({
            "version":1, "hz":60, "plc":null,
            "layout":{"bodies":[{"pieces":1,"words":floor.map(f32::to_bits)}],
                "floors":[1],"decks":[],"facets":[],"seams":[],"stock":[]},
            "parts":[{"id":"feed","packageId":"oip.box-spawner",
                "beams":[{"name":"eye","dir":[1,0,0],"origin":[0,1.25,0],"range":2}]}],
            "cargo":{"restitution":0, "stock":[], "units":[], "grips":[], "dispensers":[],
                "feeds":[feed]}
        }))
        .unwrap()
    }

    #[test]
    fn retained_records_match_full_snapshots_after_skipped_steps_and_replacement() {
        let mut world = factory();
        let mut retained = Editor::default();
        let mut drive = ReviewMotion::default();
        for i in 1..=125 {
            world.step().unwrap();
            drive.track(&world);
            if i % 5 != 0 {
                continue;
            }
            let mut header = json!({});
            let layout = world.layout_revision() as u32 + 1;
            retained.emit(&world, layout, &drive.0, &mut header);
            let mut full = Editor::default();
            full.emit(&world, layout, &drive.0, &mut json!({}));
            assert_eq!(retained.records, full.records);
            let mut same = json!({});
            retained.emit(&world, layout, &drive.0, &mut same);
            assert!(same.get("recordPatches").is_none());
        }
        let mut replacement = factory();
        replacement.step().unwrap();
        let mut header = json!({});
        retained.emit(&replacement, u32::MAX, &drive.0, &mut header);
        let mut full = Editor::default();
        full.emit(&replacement, 1, &drive.0, &mut json!({}));
        assert_eq!(retained.records, full.records);
    }

    #[test]
    fn reordered_and_replaced_tag_rows_reset_the_dense_baseline() {
        for compact in [false, true] {
            let mut world = factory();
            let mut publisher = Presentation::default();
            if compact {
                publisher.compact_io();
            }
            publisher.track(&world);
            let mut send = |world: &World, layout| {
                let mut header = json!({});
                publisher.emit(world, layout, &mut header);
                header
            };
            fn row(world: &mut World) -> &mut crate::frame::Fields {
                &mut world.parts[0].frame.tags
            }
            let n = columns::BANK;
            for i in 0..n {
                row(&mut world).insert(format!("A[{i}]"), Value::Bool(false));
            }
            assert_eq!(send(&world, 1)["tags"]["feed"]["A[0]"], false);
            row(&mut world).swap_indices(0, 1);
            let changed = send(&world, 1);
            let updated = changed["recordPatches"]["tags"]["set"]["feed"]
                .as_object()
                .unwrap();
            assert_eq!(updated.keys().next().unwrap(), "A[1]");
            for bit in row(&mut world).values_mut().take(n - 1) {
                *bit = true.into();
            }
            row(&mut world).swap_indices(1, n - 1);
            let replaced = send(&world, 2);
            assert_eq!(
                replaced["recordPatches"]["tags"]["set"]["feed"]["A[0]"],
                true
            );
            for bit in row(&mut world).values_mut() {
                *bit = (!bit.as_bool().unwrap()).into();
            }
            let next = send(&world, 2);
            let patch = &next["recordPatches"]["tags"];
            if compact {
                assert_eq!(
                    patch["cells"]["feed"]["values"],
                    format!("01{}", "0".repeat(n - 2))
                );
            } else {
                assert_eq!(patch["set"]["feed"][format!("A[{}]", n - 1)], true);
            }
            row(&mut world).clear();
            assert_eq!(
                send(&world, 2)["recordPatches"]["tags"]["drop"],
                json!(["feed"])
            );
            row(&mut world).insert("level".into(), 0.0.into());
            send(&world, 2);
            row(&mut world)["level"] = (-0.0).into();
            let signed = send(&world, 2);
            assert!(
                signed["recordPatches"]["tags"]["set"]["feed"]["level"]
                    .as_f64()
                    .unwrap()
                    .is_sign_negative()
            );
            assert!(send(&world, 2).get("recordPatches").is_none());
        }
    }

    /// What the page holds once it has applied each sample's columns and patches.
    fn apply(page: &mut Tags, header: &Value) {
        for field in FIELDS
            .into_iter()
            .chain(["basePoses", "beamHits", "conveyorSpeeds", "conveyorMotion", "marks"])
        {
            if let Some(column) = header.get(field) {
                page.insert(field.into(), column.clone());
            }
            let Some(patch) = header.pointer(&format!("/recordPatches/{field}")) else {
                continue;
            };
            let column = page[field].as_object_mut().unwrap();
            column.extend(patch["set"].as_object().unwrap().clone());
            for id in patch["drop"].as_array().unwrap() {
                column.shift_remove(id.as_str().unwrap());
            }
        }
    }

    /// The page must hold what a first sample would give it, whatever changed: products, parts or beams.
    #[test]
    fn a_new_product_sends_only_product_columns_and_the_page_stays_whole() {
        let mut world = factory();
        let mut idle = world.parts[0].clone();
        idle.id = "idle".into();
        idle.frame.lamps.insert("on".into(), true.into());
        idle.frame.speed = Some(0.5);
        idle.frame.pos = Some([1., 0., 2.]);
        idle.frame.fwd = Some([0., 0., -1.]);
        world.parts.push(idle);
        let (mut page, mut live, mut shapes) = (Presentation::default(), Tags::new(), Tags::new());
        let mut arrivals = 0;
        for i in 0..200 {
            world.commands.insert("run".into(), (i > 5).into());
            let idle = &mut world.parts[1].frame;
            match i {
                20 => idle.lamps.insert("on".into(), false.into()).map(drop).unwrap(),
                30 => idle.pos = Some([1., 0., 3.]),
                90 => idle.speed = Some(-0.25),
                100 => idle.lamps.clear(),
                110 => idle.pos = None,
                120 => idle.speed = None,
                150 => idle.speed = Some(-0.25),
                160 => {
                    let mut copy = world.parts[0].clone();
                    copy.id = "third".into();
                    world.parts.insert(0, copy);
                }
                180 => world.parts.swap(0, 2),
                190 => {
                    world.parts.pop();
                }
                _ => {}
            }
            world.step().unwrap();
            // A mark that changes while the reading stands, and then clears.
            let marks = (40..50).contains(&i).then(|| Tags::from_iter([("lot".into(), json!(i / 5))]));
            let feed = world.parts.iter_mut().find(|p| p.id == "feed").unwrap();
            feed.sensors.set_marks(0, marks);
            page.track(&world);
            let mut header = json!({});
            // An edit of the parts comes with a new layout.
            let layout = world.layout_revision() as u32 + 1 + 1000 * ((i >= 160) as u32 + (i >= 180) as u32);
            page.emit_records(&world, layout, &mut header);
            apply(&mut live, &header);
            let mut whole = json!({});
            Editor::default().emit(&world, 1, &page.drives, &mut whole);
            for (field, column) in &live {
                assert_eq!(column, &whole[field.as_str()], "{field} at step {i}");
            }
            if let Some(Value::Object(table)) = header.get("shapeRefs") {
                shapes = table.clone();
            }
            if let Some(Value::Object(added)) = header.get("shapeRefsNew") {
                shapes.extend(added.clone());
            }
            for (key, shape) in whole["shapeRefs"].as_object().unwrap() {
                assert_eq!(shapes.get(key), Some(shape));
            }
            if i > 0 && i < 160 && header.get("ids").is_some() {
                arrivals += 1;
                assert!(header.get("nativeBeams").is_none() && header.get("lamps").is_none());
                for field in ["lamps", "basePoses", "conveyorSpeeds"] {
                    assert!(header.pointer(&format!("/recordPatches/{field}")).is_none(), "{header}");
                }
            }
            let patch = &header["recordPatches"];
            match i {
                40 => assert_eq!(patch["beamHits"]["set"]["feed"]["eye"]["marks"], json!({"lot": 8})),
                90 => assert_eq!(patch["conveyorSpeeds"], json!({"set":{"idle":-0.25},"drop":[]})),
                100 => assert_eq!(patch["lamps"], json!({"set":{},"drop":["idle"]})),
                120 => assert_eq!(patch["conveyorMotion"]["drop"], json!(["idle"])),
                _ => {}
            }
        }
        assert!(arrivals >= 2, "{arrivals} arrivals");
    }

    #[test]
    fn shapes_of_products_that_left_are_dropped_once_they_outnumber_the_live_ones() {
        let mut editor = Editor::default();
        let shape = |i: usize, size: usize| {
            let mut table = Tags::new();
            table.insert(format!("s{i}"), json!({"packageId":"box","params":{"length":size}}));
            table
        };
        let mut whole = 0;
        for i in 0..500 {
            let mut header = json!({});
            editor.shapes(shape(i, i), &mut header);
            whole += usize::from(header.get("shapeRefs").is_some());
            assert!(header.get("shapeRefs").is_some() != header.get("shapeRefsNew").is_some());
            assert!(editor.shapes.len() <= 66);
        }
        assert!((2..=10).contains(&whole), "{whole}");
        let mut header = json!({});
        editor.shapes(shape(499, 499), &mut header);
        assert_eq!(header, json!({}));
        // One key can come back with other dimensions.
        editor.shapes(shape(499, 7), &mut header);
        assert_eq!(header["shapeRefsNew"]["s499"]["params"]["length"], 7);
    }

    #[test]
    fn belt_reversals_between_ui_samples_preserve_total_distance() {
        let mut d = Drive::default();
        assert!(d.update(2., 0.));
        assert!(!d.update(2., 1.));
        assert!(d.update(-1., 2.));
        assert!(d.update(0., 5.));
        assert!(d.reverse);
        assert_eq!(d.travel, 1.);
        assert_eq!(d.distance, 7.);
    }
}
