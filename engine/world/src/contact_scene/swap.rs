//! Replace machines of a running world. Compile the layout before and after
//! the edit, compare them part by part, and exchange only the parts that differ.
//! Everything else keeps its bodies, contacts, cargo and controller state.
//! A recorded edit must replay to the same world, so rows are visited in scene order.
use super::edit::{Definitions, SceneEdits, bounds, discard_rows, passive, same_binding, wake};
use super::stock::is_unit;
use super::{HashMap, HashSet, Value, transfer_layout};
use crate::cargo::Placement;
use crate::cargo::loads::Load;
use crate::layout::{Body, Contact};
use crate::{Cargo, Part, PartLayout, World, bridge};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;

#[cfg(test)]
mod tests;

const BINDINGS: [&str; 5] = ["feeds", "dispensers", "changes", "wrappers", "grips"];

/// A body of a part, counted from the part's own first body.
type End = (String, usize);

/// One part of a compiled layout. Bodies and belt slots are counted from the
/// part's own first one, so an equal part compares equal wherever it was compiled.
#[derive(Default, PartialEq)]
struct Unit {
    cfg: Option<Value>,
    bodies: Vec<(Value, String)>,
    decks: Vec<[usize; 3]>,
    facets: Vec<Value>,
    cargo: Vec<(&'static str, Value)>,
}

impl Unit {
    fn same_solids(&self, other: &Self) -> bool {
        self.bodies == other.bodies
            && self.decks == other.decks
            && self.facets.len() == other.facets.len()
    }

    /// A moving link's body follows the rig, so it is rebuilt with the rig.
    fn moves(&self) -> bool {
        self.cfg.as_ref().is_some_and(|cfg| {
            let rig = &cfg["rig"];
            rig["count"].as_u64().is_some_and(|n| n > 0)
                || ["copies", "rows"]
                    .iter()
                    .any(|k| rig[*k].as_array().is_some_and(|rows| !rows.is_empty()))
        })
    }

    /// The part's settings with its references pointed at live bodies and slots.
    fn placed(&self, ids: &[u32], base: usize) -> Option<Value> {
        let mut cfg = self.cfg.clone()?;
        references(
            &mut cfg,
            &mut |v| {
                *v = (*ids.get(v.as_u64()? as usize)?).into();
                Some(())
            },
            &mut |v| {
                *v = (v.as_u64()? as usize + base).into();
                Some(())
            },
        )?;
        Some(cfg)
    }
}

pub(super) struct Compiled {
    units: HashMap<String, Unit>,
    seams: HashSet<[End; 2]>,
    floor: Value,
}

/// Visit every body and belt slot a part's settings name. `Assembly::place_part`
/// shifts the same fields.
fn references(
    cfg: &mut Value,
    body: &mut dyn FnMut(&mut Value) -> Option<()>,
    slot: &mut dyn FnMut(&mut Value) -> Option<()>,
) -> Option<()> {
    for row in cfg["slots"].as_array_mut().into_iter().flatten() {
        for v in row.as_array_mut()? {
            slot(v)?;
        }
    }
    for v in cfg["bodies"].as_array_mut().into_iter().flatten() {
        body(v)?;
    }
    for cell in cfg
        .get_mut("loadCells")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        body(&mut cell["body"])?;
    }
    let Some(rig) = cfg.get_mut("rig").filter(|rig| rig.is_object()) else {
        return Some(());
    };
    for i in 0..rig["count"].as_u64()? as usize {
        body(rig["packet"].get_mut(6 + 4 * i)?)?;
    }
    for copy in rig["copies"].as_array_mut().into_iter().flatten() {
        body(&mut copy["id"])?;
    }
    for row in rig
        .get_mut("rows")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        for belt in row
            .get_mut("belts")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            body(&mut belt[0])?;
            slot(&mut belt[1])?;
        }
    }
    Some(())
}

impl Compiled {
    fn new(plan: &mut Value) -> Option<Self> {
        let map: HashMap<String, Vec<u32>> = serde_json::from_value(plan["bodyMap"].take()).ok()?;
        let mut owners = HashMap::new();
        let mut units: HashMap<String, Unit> = HashMap::with_capacity(map.len());
        let mut layout = plan["layout"].take();
        let mut labels = HashMap::new();
        for row in plan["cargo"]["solids"].as_array_mut()? {
            labels.insert(row[0].as_u64()? as u32, row[1].as_str()?.to_owned());
        }
        for (id, bodies) in map {
            let mut unit = Unit::default();
            for (i, body) in bodies.into_iter().enumerate() {
                let words = layout["bodies"]
                    .get_mut(body.checked_sub(1)? as usize)?
                    .take();
                unit.bodies.push((words, labels.remove(&body)?));
                owners.insert(u64::from(body), (id.clone(), i));
            }
            units.insert(id, unit);
        }
        for cfg in plan["parts"].as_array_mut()? {
            let unit = units.get_mut(cfg["id"].as_str()?)?;
            if unit.cfg.replace(cfg.take()).is_some() {
                return None;
            }
        }
        for deck in layout["decks"].as_array()? {
            let (id, body) = owners.get(&deck[0].as_u64()?)?;
            let count = deck[2].as_u64()? as usize;
            let base = if count > 0 {
                deck[1].as_u64()? as usize
            } else {
                0
            };
            units.get_mut(id)?.decks.push([*body, base, count]);
        }
        for (id, unit) in &mut units {
            let mut slots: Vec<_> = unit
                .decks
                .iter()
                .flat_map(|&[_, base, count]| base..base + count)
                .collect();
            if let Some(cfg) = &mut unit.cfg {
                references(
                    cfg,
                    &mut |v| {
                        let (owner, i) = owners.get(&v.as_u64()?)?;
                        *v = (*i).into();
                        (owner == id).then_some(())
                    },
                    &mut |v| {
                        slots.push(v.as_u64()? as usize);
                        Some(())
                    },
                )?;
            }
            slots.sort_unstable();
            slots.dedup();
            let Some(&base) = slots.first() else {
                continue;
            };
            // A part's slots are laid out together.
            if slots.last()? - base + 1 != slots.len() {
                return None;
            }
            for deck in unit.decks.iter_mut().filter(|deck| deck[2] > 0) {
                deck[1] -= base;
            }
            if let Some(cfg) = &mut unit.cfg {
                references(cfg, &mut |_| Some(()), &mut |v| {
                    *v = (v.as_u64()? as usize - base).into();
                    Some(())
                })?;
            }
            for slot in slots {
                unit.facets.push(layout["facets"].get_mut(slot)?.take());
            }
        }
        for kind in BINDINGS {
            for row in plan["cargo"][kind].as_array_mut().into_iter().flatten() {
                units
                    .get_mut(row["id"].as_str()?)?
                    .cargo
                    .push((kind, row.take()));
            }
        }
        let mut seams = HashSet::new();
        for pair in layout["seams"].as_array()? {
            let mut ends = [
                owners.get(&pair[0].as_u64()?)?.clone(),
                owners.get(&pair[1].as_u64()?)?.clone(),
            ];
            ends.sort();
            seams.insert(ends);
        }
        Some(Self {
            units,
            seams,
            floor: layout["bodies"].get_mut(0)?.take(),
        })
    }
}

pub(crate) struct Swap {
    rows: Vec<Value>,
    parents: HashMap<String, String>,
    definitions: Definitions,
    before: Arc<Compiled>,
    after: Arc<Compiled>,
    /// Parts whose bodies leave the solver. One that is still in the scene comes back.
    rebuilt: HashSet<String>,
    /// Parts with new settings on the bodies they have.
    rebound: HashSet<String>,
    /// Parts edited without a change to their own settings, such as a move.
    steady: HashSet<String>,
    /// Parts whose definition changed. They keep no state.
    restarted: HashSet<String>,
    seams: Vec<[End; 2]>,
    discard: Vec<usize>,
    additions: Vec<Placement>,
    loads: Vec<Load>,
    cargo: Cargo,
    /// `cargo` was bound to this empty world.
    _side: Contact,
}

fn packages(templates: &[&Value], signatures: &HashMap<String, Value>) -> Vec<Value> {
    templates[1..]
        .iter()
        .filter(|row| {
            row["signature"].is_string()
                && row["id"].as_str().and_then(|id| signatures.get(id)) == Some(&row["signature"])
        })
        .map(|row| json!({"id":row["id"],"signature":row["signature"]}))
        .collect()
}

fn index(rows: &[Value]) -> HashMap<&str, (usize, &Value)> {
    rows.iter()
        .enumerate()
        .filter_map(|(i, row)| Some((row["id"].as_str()?, (i, row))))
        .collect()
}

/// The first of `n` adjacent free slots, or the end of the table.
fn claim(free: &mut BTreeSet<usize>, n: usize, end: usize) -> usize {
    let mut run = 0;
    let mut found = None;
    let mut last = None;
    for &slot in free.iter() {
        run = if last.is_some_and(|l| l + 1 == slot) {
            run + 1
        } else {
            1
        };
        last = Some(slot);
        if run == n {
            found = Some(slot + 1 - n);
            break;
        }
    }
    let Some(base) = found else { return end };
    for slot in base..base + n {
        free.remove(&slot);
    }
    base
}

impl SceneEdits {
    fn compiled(
        &self,
        recipes: &HashMap<String, Value>,
        signatures: &HashMap<String, Value>,
        rows: &[Value],
        hz: u32,
    ) -> Option<(Compiled, Value)> {
        let templates = self.templates(recipes)?;
        let packages = packages(&templates, signatures);
        // Products belong to the run. The live ones stay where they are.
        let mut stock = HashSet::new();
        for row in rows.iter().filter(|row| row["type"] == "part") {
            let recipe = self.lookup(recipes, row)?;
            let items = recipe["cargo"]["stock"].as_array().map_or(0, Vec::len);
            if items > 0 {
                if recipe["layout"]["bodies"].as_array()?.len() != items + 1 {
                    return None;
                }
                stock.insert(row["id"].as_str()?.to_owned());
            }
        }
        let mut scene = json!({"packages":packages});
        scene["parts"] = rows.to_vec().into();
        let (mut plan, placed) = transfer_layout(&templates, &scene, hz, &stock)?;
        let compiled = Compiled::new(&mut plan)?;
        plan["cargo"]["placed"] = placed.values().map(|spec| spec["shape"].clone()).collect();
        Some((compiled, plan["cargo"].take()))
    }

    /// Compile a load with the products filed under it. Those stay as they are.
    fn stack(
        &self,
        next: &Definitions,
        rows: &[Value],
        load: &Value,
        hz: u32,
        additions: &mut Vec<Placement>,
        loads: &mut Vec<Load>,
    ) -> Option<()> {
        let id = load["id"].as_str()?;
        let above = index(rows);
        let under = |row: &Value| {
            let mut at = row;
            for _ in 0..rows.len() {
                let Some(parent) = at["parent"].as_str() else {
                    return false;
                };
                if parent == id {
                    return true;
                }
                let Some((_, row)) = above.get(parent) else {
                    return false;
                };
                at = row;
            }
            false
        };
        let members: Vec<Value> = rows
            .iter()
            .filter(|row| row["id"] == id || under(row))
            .map(|row| {
                let own = row["id"] == id
                    || (row["type"] == "part"
                        && self.lookup(&next.recipes, row).is_some_and(passive));
                if own {
                    row.clone()
                } else {
                    json!({"type":"group","id":row["id"],"parent":row["parent"]})
                }
            })
            .collect();
        let templates = self.templates(&next.recipes)?;
        let scene = json!({"parts":members,"packages":packages(&templates, &next.signatures)});
        let (plan, _) = transfer_layout(&templates, &scene, hz, &HashSet::new())?;
        let cargo = &plan["cargo"];
        loads.push(Load::prepare(cargo, additions.len())?);
        for (i, item) in cargo["stock"].as_array()?.iter().enumerate() {
            if item["spec"]["partId"] == id {
                additions.push(Placement::piece(&plan["layout"], cargo, i)?);
            }
        }
        Some(())
    }

    /// The template that holds the ground slab comes first.
    fn templates<'a>(&'a self, recipes: &'a HashMap<String, Value>) -> Option<Vec<&'a Value>> {
        let mut templates = vec![self.catalog.get(self.ground.as_ref()?)?];
        templates.extend(recipes.values());
        templates.extend(
            self.catalog
                .iter()
                .filter(|(id, _)| !recipes.contains_key(*id))
                .map(|(_, row)| row),
        );
        Some(templates)
    }

    /// None when this edit needs the other host. Nothing has changed then.
    pub(super) fn prepare_swap(
        &self,
        world: &World,
        edit: &Value,
        now: &Definitions,
        next: Definitions,
    ) -> Option<Swap> {
        let Definitions {
            signatures,
            recipes,
            ..
        } = &next;
        let rows = if let Some(changes) = edit["changes"].as_array() {
            let mut rows = (**self.rows()).clone();
            for change in changes {
                let row = rows.get_mut(change[0].as_u64()? as usize)?;
                if row["id"] != change[1]["id"] {
                    return None;
                }
                row.clone_from(&change[1]);
            }
            rows
        } else if edit["type"] == "reloadPackage" {
            (**self.rows()).clone()
        } else {
            edit["scene"]["parts"].as_array()?.clone()
        };
        let parents = oip_project::parent_map(&rows).ok()?;
        let old = index(self.rows());
        let new = index(&rows);
        let stocked = |row: &Value| {
            self.lookup(recipes, row).is_some_and(|recipe| {
                recipe["cargo"]["stock"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            })
        };
        let mut gone = HashSet::new();
        for (&id, &(_, row)) in &old {
            if !stocked(row) || new.contains_key(id) {
                continue;
            }
            if world.has_live_product(id) {
                gone.insert(id);
            }
        }
        // A new definition starts its machine again.
        let fresh = |row: &Value| {
            row["packageId"].as_str().is_some_and(|key| {
                next.changed.contains(key) && next.signatures.get(key) != now.signatures.get(key)
            })
        };
        let mut additions = Vec::new();
        let mut loads = Vec::new();
        for row in &rows {
            let id = row["id"].as_str()?;
            if !stocked(row) {
                continue;
            }
            let live = world.has_live_product(id);
            let unit = self.lookup(recipes, row).is_some_and(is_unit);
            let changed = old.get(id).is_none_or(|(_, before)| {
                !same_binding(before, row) || (unit && live && fresh(row))
            });
            // Physics owns a placed product. A load is stacked again from its settings.
            if !changed || (live && !unit) || world.cargo.is_spent(id) {
                continue;
            }
            if live {
                gone.insert(id);
            }
            if unit {
                self.stack(&next, &rows, row, world.hz, &mut additions, &mut loads)?;
            } else {
                additions.push(self.product(recipes, row, signatures)?);
            }
        }
        let discard = if world.is_guided() {
            discard_rows(world, &gone)?
        } else {
            let owned = |item: &crate::cargo::Product| {
                item.spec
                    .part_id
                    .as_deref()
                    .is_some_and(|id| gone.contains(id))
            };
            let boxes = &world.cargo.boxes;
            (0..boxes.len()).filter(|&row| owned(&boxes[row])).collect()
        };

        let before = match &self.compiled {
            Some(compiled) if now.changed.is_empty() => compiled.clone(),
            _ => Arc::new(
                self.compiled(&now.recipes, &now.signatures, self.rows(), world.hz)?
                    .0,
            ),
        };
        let (after, mut bindings) = self.compiled(recipes, signatures, &rows, world.hz)?;
        let mut rebuilt = HashSet::new();
        let mut rebound = HashSet::new();
        for (id, unit) in &before.units {
            match after.units.get(id) {
                Some(next) if next == unit => {}
                Some(next) if next.same_solids(unit) && !next.moves() && !unit.moves() => {
                    rebound.insert(id.clone());
                }
                _ => {
                    rebuilt.insert(id.clone());
                }
            }
        }
        rebuilt.extend(
            after
                .units
                .keys()
                .filter(|id| !before.units.contains_key(*id))
                .cloned(),
        );
        // The solver drops a seam with either of its bodies.
        for [a, b] in before.seams.difference(&after.seams) {
            if !rebuilt.contains(&a.0) && !rebuilt.contains(&b.0) {
                rebound.remove(&a.0);
                rebuilt.insert(a.0.clone());
            }
        }
        let mut seams: Vec<_> = after
            .seams
            .iter()
            .filter(|ends| {
                !before.seams.contains(*ends) || ends.iter().any(|end| rebuilt.contains(&end.0))
            })
            .cloned()
            .collect();
        seams.sort();

        let mut settings = json!({"restitution":bindings["restitution"].take(),
            "loadTypes":bindings["loadTypes"].take(),"shapeRefs":bindings["shapeRefs"].take(),
            "stock":[],"units":[],"feeds":[],"dispensers":[],"changes":[],"wrappers":[],"grips":[]});
        for (id, _) in rows
            .iter()
            .filter_map(|row| new.get_key_value(row["id"].as_str()?))
        {
            if (rebuilt.contains(*id) || rebound.contains(*id))
                && let Some(unit) = after.units.get(*id)
            {
                for (kind, row) in &unit.cargo {
                    settings[*kind].as_array_mut()?.push(row.clone());
                }
            }
        }
        // Placed products publish their own shapes. Keep the ones a machine makes too.
        let placed = bindings["placed"].take();
        if placed.as_array().is_some_and(|keys| !keys.is_empty()) {
            let made = rebuilt.union(&rebound).filter_map(|id| after.units.get(id));
            let made = made.filter_map(|unit| unit.cfg.as_ref());
            let made: Vec<_> = made.map(|cfg| &cfg["rig"]["magazines"]).collect();
            let used = format!("{}{}", json!(made), {
                let refs = settings["shapeRefs"].take();
                let text = settings.to_string();
                settings["shapeRefs"] = refs;
                text
            });
            if let Some(refs) = settings["shapeRefs"].as_object_mut() {
                for key in placed.as_array().into_iter().flatten() {
                    if !used.contains(&key.to_string()) {
                        refs.remove(key.as_str().unwrap_or_default());
                    }
                }
            }
        }
        let side = Contact(bridge::create_world(false, 0));
        let cargo = Cargo::new(side.0, &settings).ok()?;
        let mut steady = HashSet::new();
        for id in rebuilt.iter().chain(&rebound) {
            let previous = old.get(id.as_str()).map(|row| row.1);
            let following = new.get(id.as_str()).map(|row| row.1);
            if let (Some(a), Some(b)) = (previous, following)
                && a["packageId"] == b["packageId"]
                && a["params"] == b["params"]
                && !fresh(b)
            {
                steady.insert(id.clone());
            }
            let Some(unit) = after.units.get(id).filter(|unit| unit.cfg.is_some()) else {
                continue;
            };
            let ids: Vec<u32> = (1..=unit.bodies.len() as u32).collect();
            let layout = PartLayout::try_from(unit.placed(&ids, 0)?).ok()?;
            Part::bind(&layout, unit.facets.len(), Some(&cargo)).ok()?;
            for body in &unit.bodies {
                Body::deserialize(&body.0).ok()?.validate().ok()?;
            }
        }
        let solids: usize = after.units.values().map(|unit| unit.bodies.len()).sum();
        let stock = world.products() - discard.len() + additions.len();
        let pilot = usize::from(world.cargo.pilot_position().is_some());
        if solids + stock + pilot + 1 > bridge::body_limit() || !self.room(world, &additions) {
            return None;
        }
        let restarted = rows
            .iter()
            .filter(|row| fresh(row))
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect();
        Some(Swap {
            parents,
            restarted,
            before,
            after: Arc::new(after),
            rebuilt,
            rebound,
            steady,
            seams,
            discard,
            additions,
            loads,
            cargo,
            _side: side,
            rows,
            definitions: next,
        })
    }

    pub(super) fn commit_swap(&mut self, world: &mut World, swap: Swap) -> Result<(), String> {
        let handle = world.contact.as_ref().ok_or("Missing contact layout")?.0;
        let Swap {
            rows,
            parents,
            restarted,
            definitions:
                Definitions {
                    signatures,
                    recipes,
                    library,
                    ..
                },
            before,
            after,
            rebuilt,
            rebound,
            steady,
            seams,
            discard,
            additions,
            loads,
            cargo,
            _side,
        } = swap;
        world.settle_scans()?;
        // The parts change places below, and sleep is kept by place.
        world.rouse();
        // Loads that wait for the first step name their pieces by row.
        if world.cargo.pending_units() {
            world.cargo.seed()?;
        }
        let mut areas = Vec::new();
        self.discard(world, handle, &discard, &mut areas)?;
        let changed: HashSet<String> = rebuilt.union(&rebound).cloned().collect();
        world.cargo.let_go(&changed)?;
        let mut parts: HashMap<String, Part> = std::mem::take(&mut world.parts)
            .into_iter()
            .map(|part| (part.id.clone(), part))
            .collect();
        for id in self.scene.iter().filter_map(|row| row["id"].as_str()) {
            if !rebuilt.contains(id) {
                continue;
            }
            for body in self.bodies.remove(id).unwrap_or_default() {
                bounds(handle, body, &mut areas);
                if !bridge::remove_body(handle, body) {
                    return Err("Missing edited body".into());
                }
                world.cargo.solids.remove(&body);
            }
            if let Some(part) = parts.get(id) {
                self.free.extend(part.slots());
            }
        }
        let old = index(&self.scene);
        for row in &rows {
            let Some(id) = row["id"].as_str().filter(|id| changed.contains(*id)) else {
                continue;
            };
            let Some(unit) = after.units.get(id) else {
                continue;
            };
            let mut prior = parts.remove(id);
            let (ids, base) = if rebound.contains(id) {
                let slot = prior.as_ref().and_then(|p| p.slots().into_iter().min());
                (
                    self.bodies.get(id).cloned().unwrap_or_default(),
                    slot.unwrap_or(0),
                )
            } else {
                let mut ids = Vec::with_capacity(unit.bodies.len());
                for (words, label) in &unit.bodies {
                    let body = Body::deserialize(words)
                        .map_err(|e| format!("Edited body: {e}"))?
                        .create(handle);
                    if body == 0 {
                        return Err("Cannot allocate edited body".into());
                    }
                    world.cargo.solids.insert(body, label.clone());
                    bounds(handle, body, &mut areas);
                    ids.push(body);
                }
                let n = unit.facets.len();
                let base = if n == 0 {
                    0
                } else {
                    claim(&mut self.free, n, world.facets.len())
                };
                self.bodies.insert(id.to_owned(), ids.clone());
                (ids, base)
            };
            if world.facets.len() < base + unit.facets.len() {
                world.facets.resize(base + unit.facets.len(), [0.; 16]);
            }
            for (out, facet) in world.facets[base..].iter_mut().zip(&unit.facets) {
                *out = <[f64; 16]>::deserialize(facet).map_err(|e| format!("Edited belt: {e}"))?;
            }
            if rebuilt.contains(id) {
                for &[body, slot, count] in &unit.decks {
                    bridge::deck(handle, ids[body], (base + slot) as u32, count as u32);
                }
            }
            if unit.cfg.is_none() {
                continue;
            }
            let layout = PartLayout::try_from(unit.placed(&ids, base).ok_or("Edited part")?)?;
            let bind = |facets: usize| -> Result<Part, String> {
                let mut part = Part::bind(&layout, facets, Some(&cargo))?;
                if let Some(drive) = &mut part.drive
                    && let Some(i) = unit.cfg.as_ref().and_then(|cfg| cfg["bodies"][0].as_u64())
                {
                    let body = Body::deserialize(&unit.bodies[i as usize].0)
                        .map_err(|e| format!("Edited belt: {e}"))?;
                    drive.bind_span(body.belt_span());
                }
                Ok(part)
            };
            let mut part = bind(world.facets.len())?;
            if let Some(prior) = &mut prior
                && let Some((_, previous)) = old.get(id)
                && let Some(settings) = before.units.get(id).and_then(|unit| unit.cfg.clone())
                && previous["packageId"] == row["packageId"]
                && !restarted.contains(id)
            {
                let feedback = self
                    .lookup(&recipes, row)
                    .zip(
                        previous["params"]
                            .as_object()
                            .zip(row["params"].as_object()),
                    )
                    .is_some_and(|(recipe, (a, b))| {
                        crate::project::retains_feedback(recipe, &Value::Null, a, b)
                    });
                if matches!(
                    part.transfer_from(prior, &PartLayout::try_from(settings)?, &layout, feedback),
                    Ok(true)
                ) {
                    if steady.contains(id) {
                        part.frame = std::mem::take(&mut prior.frame);
                    }
                } else {
                    // A declined transfer can have copied part of the state.
                    part = bind(world.facets.len())?;
                }
            }
            if !part.frame.joints.is_empty()
                && let Some(rig) = &mut part.rig
            {
                rig.sync_joints(&part.frame.joints);
                rig.drive(handle)?;
                part.sensors.update(rig);
            }
            parts.insert(id.to_owned(), part);
        }
        bridge::with_buffers(handle, |b| {
            b.factory
                .reserve_drives(world.facets.len())
                .copy_from_slice(&world.facets)
        });
        for [a, b] in &seams {
            bridge::seam(handle, self.bodies[&a.0][a.1], self.bodies[&b.0][b.1]);
        }
        let new = index(&rows);
        world.parts = parts
            .into_values()
            .filter(|part| new.contains_key(part.id.as_str()))
            .collect();
        world
            .parts
            .sort_unstable_by_key(|part| new[part.id.as_str()].0);
        world.cargo.exchange(cargo, &changed, &steady);
        world.cargo.layout_revision += 1;
        if before.floor != after.floor {
            let body = Body::deserialize(&after.floor).map_err(|e| format!("Ground slab: {e}"))?;
            self.replace_floor(world, handle, &body)?;
        }
        wake(world, handle, std::mem::take(&mut areas));
        let added = additions.len();
        self.stock(world, handle, additions)?;
        world.cargo.file(loads, added);
        world.components = crate::Components::bind(&world.parts);
        world.bind_bus();
        world.rewatch_zones();
        world.parents = parents;
        if !recipes.is_empty() {
            Arc::make_mut(&mut self.catalog).extend(recipes);
        }
        if !library.is_empty() {
            Arc::make_mut(&mut self.library).extend(library);
        }
        world.reloaded_scripts.clear();
        self.scene = Arc::new(rows);
        *world.event_names() = crate::scene::part_names(&self.scene, self.catalog.values());
        self.signatures = Arc::new(signatures);
        self.compiled = Some(after);
        Ok(())
    }
}
