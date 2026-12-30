//! The parts the step loop visits. A part leaves the loop when another visit
//! would change nothing, and returns when a signal it reads changes, a timer
//! in its script comes due, a product changes where it senses, someone operates
//! it or the scene is edited.
//!
//! The run must be the same as one that visits every part. The parts still
//! run in scene order, and a sleeping part's published signals stay on the bus.
use crate::sensors::Grid;
use crate::{Behavior, Cargo, Part, World};
use oip_signals::Subscriptions;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use watch::Watch;

mod places;
pub(crate) mod watch;

const AWAKE: u64 = u64::MAX;
/// A long timer wakes its part now and then, so catching up stays a short loop.
const LONGEST: u64 = 1024;
/// A part whose sensor woke it this soon after it fell asleep stays awake for as long.
/// Without this, a sensor on a busy belt would be put away and brought back on
/// every step, which costs more than the visit it saves.
const BUSY: u64 = 8;
const OPEN: usize = usize::MAX;

/// Part rows in scene order.
#[derive(Clone, Default)]
struct Rows(Vec<u64>);

impl Rows {
    fn new(rows: &[usize], parts: usize) -> Self {
        let mut set = Self(vec![0; parts.div_ceil(64)]);
        for &row in rows {
            set.insert(row);
        }
        set
    }

    fn insert(&mut self, row: usize) {
        self.0[row / 64] |= 1 << (row % 64);
    }

    fn remove(&mut self, row: usize) {
        self.0[row / 64] &= !(1 << (row % 64));
    }

    fn contains(&self, row: usize) -> bool {
        self.0[row / 64] & (1 << (row % 64)) != 0
    }

    /// The first row at or after `from`. It reads the current membership, so a
    /// part woken by an earlier one is still visited in the same step.
    fn next(&self, from: usize) -> Option<usize> {
        let mut word = from / 64;
        let mut bits = self.0.get(word)? & (!0 << (from % 64));
        while bits == 0 {
            word += 1;
            bits = *self.0.get(word)?;
        }
        Some(word * 64 + bits.trailing_zeros() as usize)
    }
}

#[derive(Clone, Default)]
pub(crate) struct Sleep {
    machines: Rows,
    rigs: Rows,
    /// Rigs left out of the loop with their part.
    parked: Rows,
    /// Parts that may rest at all, by what they are built from.
    able: Vec<bool>,
    /// The step a part was last visited on before it slept.
    since: Vec<u64>,
    /// The step a part with a busy sensor may sleep again.
    hold: Vec<u64>,
    /// The step its timer needs it back.
    until: Vec<u64>,
    due: BinaryHeap<Reverse<(u64, usize)>>,
    /// The parts that read each PLC output.
    readers: Subscriptions,
    /// The sleeping part whose value each bus sample holds, plus one.
    keeper: Vec<usize>,
    kept: Vec<Vec<usize>>,
    keeping: usize,
    asleep: usize,
    watch: Watch,
    places_held: places::Places,
    /// Sleeping outlets whose displayed rate still falls as time passes.
    outlets: Vec<usize>,
    /// Sleeping conveyors whose encoders count. A woken one stays until it is
    /// visited, since a part later in the scene can wake it after its turn.
    counters: Vec<usize>,
    /// The part, frame field and bus sample of each encoder signal the PLC reads.
    counted: Vec<[usize; 3]>,
    pub off: bool,
}

impl Sleep {
    pub fn new(parts: &[Part], machines: &[usize], rigs: &[usize], off: bool) -> Self {
        Self {
            machines: Rows::new(machines, parts.len()),
            rigs: Rows::new(rigs, parts.len()),
            parked: Rows::new(&[], parts.len()),
            able: parts.iter().map(|p| !off && can_rest(p)).collect(),
            since: vec![AWAKE; parts.len()],
            hold: vec![0; parts.len()],
            until: vec![AWAKE; parts.len()],
            kept: vec![Vec::new(); parts.len()],
            off,
            ..Self::default()
        }
    }

    pub fn able(&self, part: usize) -> bool {
        self.able[part]
    }

    pub fn count(&self) -> usize {
        self.asleep
    }

    #[cfg(test)]
    pub fn sleeping(&self, part: usize) -> bool {
        self.since[part] != AWAKE && !self.machines.contains(part)
    }

    pub fn next_machine(&self, from: usize) -> Option<usize> {
        self.machines.next(from)
    }

    pub fn next_rig(&self, from: usize) -> Option<usize> {
        self.rigs.next(from)
    }

    pub fn watch(&mut self, pin: usize, part: usize) {
        self.readers.watch(pin, part);
    }

    pub fn signal(&mut self, pin: usize) {
        if self.asleep == 0 {
            return;
        }
        let mut readers = std::mem::take(&mut self.readers);
        for part in readers.readers(pin) {
            self.wake(part);
        }
        std::mem::swap(&mut self.readers, &mut readers);
    }

    pub fn wake(&mut self, part: usize) {
        if self.since[part] == AWAKE || self.machines.contains(part) {
            return;
        }
        self.machines.insert(part);
        if self.parked.contains(part) {
            self.parked.remove(part);
            self.rigs.insert(part);
        }
        self.until[part] = AWAKE;
        self.asleep -= 1;
        self.watch.remove(part);
        self.places_held.remove(part);
        self.outlets.retain(|&p| p != part);
        for pin in self.kept[part].drain(..) {
            self.keeper[pin] = 0;
            self.keeping -= 1;
        }
    }

    /// Wake a part for good. Its place among the writers of a shared signal
    /// decides which value the PLC reads, so it has to write on every step.
    pub fn bar(&mut self, part: usize) {
        self.wake(part);
        self.able[part] = false;
    }

    /// Another part writes this encoder signal, later in the step.
    pub fn yield_count(&mut self, pin: usize) {
        self.counted.retain(|&[_, _, p]| p != pin);
    }

    pub fn wake_due(&mut self, step: u64) {
        while let Some(&Reverse((at, part))) = self.due.peek()
            && at <= step
        {
            self.due.pop();
            if self.until[part] == at {
                self.wake(part);
            }
        }
    }

    /// Wake the parts that sense a product that changed. The loop compares
    /// again after each part that changes one, since a later part sees it in
    /// the same step.
    pub fn sense(&mut self, world: usize, cargo: &Cargo, grid: &mut Grid, step: u64) {
        if !self.watch.is_empty() {
            self.places_held.refresh();
            for part in self.watch.compare(cargo) {
                if self.places_held.same(part, world, cargo, grid) {
                    continue;
                }
                if step - self.since[part] <= BUSY {
                    self.hold[part] = step + BUSY;
                }
                self.wake(part);
            }
        }
    }

    pub fn stale(&self, cargo: &Cargo) -> bool {
        self.watch.stale(cargo)
    }

    /// The steps a waking part was left out of. `step` is the one about to run.
    pub fn missed(&mut self, part: usize, step: u64) -> u64 {
        let since = std::mem::replace(&mut self.since[part], AWAKE);
        if since == AWAKE {
            0
        } else {
            step - since - 1
        }
    }

    pub fn holds(&self) -> bool {
        self.keeping != 0
    }

    pub fn keeps(&self, pin: usize) -> bool {
        self.keeper.get(pin).is_some_and(|&k| k != 0)
    }

    pub fn keeper(&self, pin: usize) -> Option<usize> {
        self.keeper.get(pin)?.checked_sub(1)
    }

    /// `kept` already holds the samples the part leaves on the bus.
    fn sleep(&mut self, part: usize, step: u64, steps: u64) {
        self.machines.remove(part);
        self.since[part] = step;
        self.asleep += 1;
        if steps != u64::MAX {
            let at = step + steps.min(LONGEST) + 1;
            self.until[part] = at;
            self.due.push(Reverse((at, part)));
        }
        for &pin in &self.kept[part] {
            if pin >= self.keeper.len() {
                self.keeper.resize(pin + 1, 0);
            }
            self.keeper[pin] = part + 1;
        }
        self.keeping += self.kept[part].len();
    }

    /// A sleeping part's rig is left out once its bodies have come to rest too.
    pub fn park_rig(&mut self, part: usize) {
        if !self.machines.contains(part) && self.since[part] != AWAKE {
            self.rigs.remove(part);
            self.parked.insert(part);
        }
    }
}

fn can_rest(part: &Part) -> bool {
    let Behavior::Device(device) = &part.behavior else {
        return false;
    };
    device.can_rest()
        && part.drive.as_ref().is_none_or(|drive| drive.can_rest())
        && part.rig.as_ref().is_none_or(|rig| rig.can_rest())
}

impl crate::bus::Bus {
    /// Take a part out of the loop if its last visit left nothing to do.
    pub(crate) fn rest(&mut self, row: usize, part: &Part, step: u64, cargo: &Cargo) {
        let Behavior::Device(device) = &part.behavior else {
            return;
        };
        if step < self.sleep.hold[row] {
            return;
        }
        let Some(steps) = device.rest().filter(|&steps| steps > 0) else {
            return;
        };
        let mut counts = false;
        if let Some(drive) = &part.drive {
            if !drive.still() {
                return;
            }
            let mut followed = false;
            drive.counts(&mut |name| {
                counts = true;
                followed |= device.reads_own(name);
            });
            // A script that follows the encoder runs on every step.
            if followed {
                return;
            }
        }
        // The beams, load cells and decks of a rig that still moves are not in
        // place yet.
        if (part.sensors.reads_cargo() || part.drive.is_some())
            && part.rig.as_ref().is_some_and(|rig| !rig.parked())
            || part.rig.as_ref().is_some_and(|rig| !rig.hands_idle())
            || !part.sensors.scales_empty()
        {
            return;
        }
        let mut pins = std::mem::take(&mut self.sleep.kept[row]);
        // Text is written every step. So is a signal with another writer, if a controller reads it.
        let alone = device.physical_pins(&part.frame, self).all(|pin| {
            let Some(pin) = pin else {
                return false;
            };
            if self.leaves(pin) {
                return true;
            }
            if !self.sole_writer(pin) {
                return false;
            }
            if pin != OPEN && !pins.contains(&pin) {
                pins.push(pin);
            }
            true
        });
        if !alone {
            pins.clear();
        }
        self.sleep.kept[row] = pins;
        if !alone {
            return;
        }
        self.sleep.sleep(row, step, steps);
        if device.asks_occupied()
            && let Some(zones) = part.sensors.occupied_zones()
        {
            self.sleep.places_held.add(row, zones);
        }
        self.sleep.watch.add(row, part.sensors.areas(), part.sensors.weighs(), cargo);
        if let Some(drive) = part.drive.as_ref().filter(|_| counts) {
            self.sleep.counters.retain(|&p| p != row);
            self.sleep.counters.push(row);
            self.sleep.counted.retain(|&[p, ..]| p != row);
            drive.counts(&mut |name| {
                if let Some((field, _, value)) = part.frame.tags.get_full(name)
                    && let Some(pin) = self.numeric_pin(self.physical(name), value)
                    && pin != OPEN
                {
                    self.sleep.counted.push([row, field, pin]);
                }
            });
        }
        if device.rate_falls() {
            self.sleep.outlets.push(row);
        }
    }
}

impl World {
    /// Advance what changes with time alone on the sleeping parts.
    pub(crate) fn pass_time(&mut self) {
        let dt = 1. / self.hz as f64;
        for i in 0..self.bus.sleep.outlets.len() {
            let part = &mut self.parts[self.bus.sleep.outlets[i]];
            if let Behavior::Device(device) = &mut part.behavior {
                device.refresh_rate(&mut part.frame, self.steps, self.hz);
            }
        }
        let step = self.steps;
        let sleep = &mut self.bus.sleep;
        let since = &sleep.since;
        sleep.counters.retain(|&row| since[row] != AWAKE);
        sleep.counted.retain(|&[row, ..]| since[row] != AWAKE);
        for i in 0..self.bus.sleep.counters.len() {
            let row = self.bus.sleep.counters[i];
            let part = &mut self.parts[row];
            // Its own visit counted the step it fell asleep on.
            if self.bus.sleep.since[row] != step
                && let Some(drive) = &mut part.drive
            {
                drive.publish_encoder(&mut part.frame, dt);
            }
        }
        for i in 0..self.bus.sleep.counted.len() {
            let [row, field, pin] = self.bus.sleep.counted[i];
            if self.bus.sleep.since[row] != step {
                self.bus.count(&self.parts[row].frame, field, pin);
            }
        }
    }

    /// Bring every sleeping part up to date before an edit reads or replaces it.
    pub(crate) fn rouse(&mut self) {
        let dt = 1. / self.hz as f64;
        for row in 0..self.parts.len().min(self.bus.sleep.since.len()) {
            self.bus.sleep.wake(row);
            let missed = self.bus.sleep.missed(row, self.steps);
            if missed != 0
                && let Behavior::Device(device) = &mut self.parts[row].behavior
            {
                device.catch_up(missed, dt);
            }
        }
    }

    /// Visit every part on every step. The result is the same and slower, which
    /// is what a comparison with sleeping parts needs.
    pub fn keep_awake(&mut self) {
        self.rouse();
        self.bus.sleep.off = true;
        self.bus.sleep.able.fill(false);
    }

    /// Parts left out of the last step.
    pub fn sleeping_parts(&self) -> usize {
        self.bus.sleep.count()
    }
}

#[cfg(test)]
mod tests;
