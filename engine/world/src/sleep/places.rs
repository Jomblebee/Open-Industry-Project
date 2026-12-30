//! Parts that sleep beside cargo. All such a part reads is whether its zones hold any, so cargo that moves in or
//! past a zone wakes it only when that answer changes. Parts with the same zone share one check.
use crate::cargo::Cargo;
use crate::sensors::{Grid, Place};
use std::collections::HashMap;

#[derive(Clone)]
struct Spot {
    place: Place,
    parts: usize,
    /// The comparison `full` was found in.
    checked: u64,
    full: bool,
}

#[derive(Clone, Default)]
pub(super) struct Places {
    spots: HashMap<[u64; 13], Spot>,
    /// The zones of each sleeping part, with what it last read there.
    parts: HashMap<usize, Vec<([u64; 13], bool)>>,
    comparison: u64,
}

impl Places {
    pub fn add(&mut self, part: usize, zones: Vec<(Place, bool)>) {
        let zones = zones.into_iter().map(|(place, full)| {
            let key = place.key();
            let spot = self.spots.entry(key).or_insert(Spot { place, parts: 0, checked: 0, full });
            spot.parts += 1;
            (key, full)
        });
        let zones = zones.collect();
        self.parts.insert(part, zones);
    }

    pub fn remove(&mut self, part: usize) {
        for (key, _) in self.parts.remove(&part).into_iter().flatten() {
            if let Some(spot) = self.spots.get_mut(&key) {
                spot.parts -= 1;
                if spot.parts == 0 {
                    self.spots.remove(&key);
                }
            }
        }
    }

    /// The cargo changed, so every zone is looked at again when a part asks.
    pub fn refresh(&mut self) {
        self.comparison += 1;
    }

    /// Whether the part would read the same as when it fell asleep. False for a part that reads more.
    pub fn same(&mut self, part: usize, world: usize, cargo: &Cargo, grid: &mut Grid) -> bool {
        let Some(zones) = self.parts.get(&part) else {
            return false;
        };
        zones.iter().all(|(key, was)| {
            let Some(spot) = self.spots.get_mut(key) else {
                return false;
            };
            if spot.checked != self.comparison {
                spot.checked = self.comparison;
                spot.full = spot.place.occupied(world, cargo, grid);
            }
            spot.full == *was
        })
    }
}
