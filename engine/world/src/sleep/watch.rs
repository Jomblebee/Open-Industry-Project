//! What wakes a sleeping part that senses cargo. The table keeps each product as
//! the sensors last saw it. A product that differs wakes the parts whose beams,
//! zones or load cells reach the place it left or the place it is now.
use crate::cargo::{Cargo, Holder, Product};
use std::sync::Arc;

const CELL: f64 = 2.;
/// Cells share these buckets. Two cells in one bucket cost an extra test.
const BUCKETS: usize = 1024;
/// An area over more cells than this is tested against every changed product.
const WIDE: i64 = 64;
/// Covers the rounding between a product's corner and its centre distance.
const SLACK: f64 = 1e-3;
/// A soft parcel's film can reach past its authored corners.
const SOFT: f64 = 3.;

/// A move within this wakes everything between the two places as well.
const SHORT: f64 = 0.1;

/// Bounds in the world, lowest corner first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area(pub [f64; 3], pub [f64; 3]);

impl Area {
    pub fn around(p: [f64; 3], reach: [f64; 3]) -> Self {
        Self(
            std::array::from_fn(|i| p[i] - reach[i]),
            std::array::from_fn(|i| p[i] + reach[i]),
        )
    }

    pub fn join(self, other: Self) -> Self {
        Self(
            std::array::from_fn(|i| self.0[i].min(other.0[i])),
            std::array::from_fn(|i| self.1[i].max(other.1[i])),
        )
    }

    fn meets(&self, other: &Self) -> bool {
        (0..3).all(|i| self.0[i] <= other.1[i] && other.0[i] <= self.1[i])
    }

    /// The buckets of the grid cells it covers, or None if it covers too many.
    fn cells(&self) -> Option<impl Iterator<Item = usize> + use<>> {
        let cell = |v: f64| (v / CELL).floor().clamp(-1e9, 1e9) as i32;
        let (a, b) = (cell(self.0[0]), cell(self.1[0]));
        let (c, d) = (cell(self.0[2]), cell(self.1[2]));
        let count = i64::from(b - a + 1) * i64::from(d - c + 1);
        ((1..=WIDE).contains(&count)).then(|| {
            (a..=b).flat_map(move |x| {
                let x = x.wrapping_mul(73_856_093);
                (c..=d).map(move |z| (x ^ z.wrapping_mul(19_349_663)) as usize % BUCKETS)
            })
        })
    }
}

/// Everything a sensor can read from a product. The shared marks and
/// specification are held, so a write to either makes a new allocation.
#[derive(Clone)]
struct Seen {
    id: u32,
    body: u32,
    anchor: u32,
    holder: Holder,
    pose: [f32; 7],
    marks: Option<Arc<crate::Tags>>,
    spec: Arc<crate::cargo::Spec>,
    load: Option<String>,
    /// A soft parcel that can still change shape.
    live: bool,
    /// Awake in the solver, kept only while a scale sleeps.
    awake: bool,
    reach: f64,
}

impl Seen {
    fn of(item: &Product, live: bool, awake: bool) -> Self {
        let corner = item.half.iter().map(|h| h * h).sum::<f64>().sqrt();
        Self {
            id: item.id,
            body: item.body,
            anchor: item.anchor,
            holder: item.holder,
            pose: item.pose,
            marks: item.marks.clone(),
            spec: item.spec.clone(),
            load: item.load.clone(),
            live,
            awake,
            reach: corner * if item.spec.soft { SOFT } else { 1. } + SLACK,
        }
    }

    /// Record a product again without copying what it still shares.
    fn update(&mut self, item: &Product, live: bool, awake: bool) {
        if !Arc::ptr_eq(&self.spec, &item.spec) {
            *self = Self::of(item, live, awake);
            return;
        }
        if !self.shares_marks(item) {
            self.marks.clone_from(&item.marks);
        }
        if self.load != item.load {
            self.load.clone_from(&item.load);
        }
        (self.body, self.anchor, self.holder) = (item.body, item.anchor, item.holder);
        (self.pose, self.live, self.awake) = (item.pose, live, awake);
    }

    fn shares_marks(&self, item: &Product) -> bool {
        match (&self.marks, &item.marks) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    fn same(&self, item: &Product, live: bool, awake: bool) -> bool {
        // A parcel that comes to rest had one more step to change shape.
        !live
            && !self.live
            && self.awake == awake
            && self.pose.map(f32::to_bits) == item.pose.map(f32::to_bits)
            && self.shares_marks(item)
            && Arc::ptr_eq(&self.spec, &item.spec)
            && (self.body, self.anchor, self.holder) == (item.body, item.anchor, item.holder)
            && self.load == item.load
    }

    fn area(&self) -> Area {
        let [x, y, z] = [self.pose[0], self.pose[1], self.pose[2]].map(f64::from);
        Area::around([x, y, z], [self.reach; 3])
    }
}

#[derive(Clone, Default)]
pub(crate) struct Watch {
    /// The areas of each sleeping part that senses cargo.
    areas: Vec<Vec<Area>>,
    /// How many parts have areas here.
    count: usize,
    cells: Vec<Vec<usize>>,
    wide: Vec<usize>,
    seen: Vec<Seen>,
    person: Option<[f64; 3]>,
    /// Sleeping parts with a scale.
    scales: Vec<usize>,
    stamp: [u64; 3],
    moved: Vec<u32>,
    /// The table matches the cargo. It is left to go stale while no part needs it.
    current: bool,
}

fn whole(areas: &[Area]) -> Option<Area> {
    areas.iter().copied().reduce(Area::join)
}

impl Watch {
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn add(&mut self, part: usize, areas: Vec<Area>, weighs: bool, cargo: &Cargo) {
        let Some(bounds) = whole(&areas) else { return };
        if weighs {
            if self.scales.is_empty() {
                for (seen, item) in self.seen.iter_mut().zip(&cargo.boxes) {
                    seen.awake = cargo.awake(item);
                }
            }
            self.scales.push(part);
        }
        if !self.current {
            let awake = |b| !self.scales.is_empty() && cargo.awake(b);
            let rows = cargo.boxes.iter();
            self.seen = rows
                .map(|b| Seen::of(b, cargo.reshaping(b), awake(b)))
                .collect();
            self.person = cargo.pilot_position();
            self.stamp = cargo.stamp();
            self.current = true;
        }
        match bounds.cells() {
            Some(cells) => {
                self.cells.resize_with(BUCKETS, Vec::new);
                for cell in cells {
                    self.cells[cell].push(part);
                }
            }
            None => self.wide.push(part),
        }
        if self.areas.len() <= part {
            self.areas.resize_with(part + 1, Vec::new);
        }
        self.areas[part] = areas;
        self.count += 1;
    }

    pub fn remove(&mut self, part: usize) {
        let areas = self.areas.get_mut(part).map(std::mem::take);
        let Some(areas) = areas.filter(|areas| !areas.is_empty()) else {
            return;
        };
        self.count -= 1;
        let drop = |parts: &mut Vec<usize>| {
            if let Some(i) = parts.iter().position(|&p| p == part) {
                parts.swap_remove(i);
            }
        };
        match whole(&areas).and_then(|bounds| bounds.cells()) {
            Some(cells) => {
                for cell in cells {
                    drop(&mut self.cells[cell]);
                }
            }
            None => drop(&mut self.wide),
        }
        if self.scales.contains(&part) {
            self.scales.retain(|&p| p != part);
            if self.scales.is_empty() {
                self.seen.iter_mut().for_each(|s| s.awake = false);
            }
        }
        self.current &= self.count != 0;
    }

    fn stir(&self, at: Area, woken: &mut Vec<usize>) {
        let mut test = |parts: &[usize]| {
            for &part in parts {
                if !woken.contains(&part) && self.areas[part].iter().any(|a| a.meets(&at)) {
                    woken.push(part);
                }
            }
        };
        test(&self.wide);
        match at.cells() {
            Some(cells) => {
                for cell in cells {
                    if let Some(parts) = self.cells.get(cell) {
                        test(parts);
                    }
                }
            }
            None => self.cells.iter().for_each(|parts| test(parts)),
        }
    }

    /// Whether the cargo was changed since the last comparison. Between steps
    /// the solver, an edit or a person can also change it.
    pub fn stale(&self, cargo: &Cargo) -> bool {
        self.current && self.stamp != cargo.stamp()
    }

    /// Drop the products that are gone, so that each row holds the same product
    /// as the cargo or lies past the end.
    fn match_rows(&self, seen: &mut Vec<Seen>, cargo: &Cargo, woken: &mut Vec<usize>) {
        // Products keep their order and new ones follow them. Any other change
        // reads as a removal and an arrival, which wakes more parts than needed.
        for (row, item) in cargo.boxes.iter().enumerate() {
            if seen.get(row).is_some_and(|old| old.id == item.id) {
                continue;
            }
            let start = row.min(seen.len());
            let gone = seen[start..].iter().position(|old| old.id == item.id);
            let end = gone.map_or(seen.len(), |n| start + n);
            for old in seen.drain(start..end) {
                self.stir(old.area(), woken);
            }
        }
        for old in seen.drain(cargo.boxes.len().min(seen.len())..) {
            self.stir(old.area(), woken);
        }
    }

    fn look(
        &self,
        seen: &mut Vec<Seen>,
        row: usize,
        item: &Product,
        cargo: &Cargo,
        woken: &mut Vec<usize>,
    ) {
        let live = cargo.reshaping(item);
        let awake = !self.scales.is_empty() && cargo.awake(item);
        let Some(last) = seen.get_mut(row) else {
            let next = Seen::of(item, live, awake);
            self.stir(next.area(), woken);
            seen.push(next);
            return;
        };
        if last.same(item, live, awake) {
            return;
        }
        let old = last.area();
        last.update(item, live, awake);
        let new = last.area();
        // Most moves are short, so one test covers both places.
        if (0..3).all(|i| (new.0[i] - old.0[i]).abs() < SHORT) {
            self.stir(old.join(new), woken);
        } else {
            self.stir(old, woken);
            self.stir(new, woken);
        }
    }

    /// The sleeping parts that would sense something else now.
    pub fn compare(&mut self, cargo: &Cargo) -> Vec<usize> {
        let mut woken = Vec::new();
        if !self.current {
            return woken;
        }
        let mut moved = std::mem::take(&mut self.moved);
        let listed = self.scales.is_empty() && cargo.moved(self.stamp, &mut moved).is_some();
        self.stamp = cargo.stamp();
        // A line can hold a thousand products at rest, so a step that only moved
        // some of them looks at no others.
        let mut seen = std::mem::take(&mut self.seen);
        if listed {
            for &row in &moved {
                let row = row as usize;
                self.look(&mut seen, row, &cargo.boxes[row], cargo, &mut woken);
            }
            debug_assert!(
                seen.len() == cargo.boxes.len()
                    && std::iter::zip(&seen, &cargo.boxes)
                        .all(|(last, item)| last.id == item.id && last.same(item, false, false)),
                "a product changed without a note of it"
            );
        } else {
            self.match_rows(&mut seen, cargo, &mut woken);
            for (row, item) in cargo.boxes.iter().enumerate() {
                self.look(&mut seen, row, item, cargo, &mut woken);
            }
        }
        self.seen = seen;
        self.moved = moved;
        let person = cargo.pilot_position();
        if person != self.person {
            for at in [self.person, person].into_iter().flatten() {
                self.stir(Area::around(at, crate::cargo::PERSON), &mut woken);
            }
            self.person = person;
        }
        woken
    }
}
