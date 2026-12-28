//! A project's drawn conveyor names its sizes through parameter handles.
//! Read those handles, then build the deck with the stock geometry.
use super::*;
use crate::project::{drawing, oip};
use oip_part_geometry::{
    deck_colliders::{
        CONVEYOR_BODY_THICKNESS, MAX_SEGMENT_DEG, SweepEntrySpec, sweep_deck_subs,
    },
    guard_walls::swept_guard_walls,
    sweep_path::{SWEEP_MAX_TURNS, SweepRow, is_straight, sweep_frames},
};
use serde_json::Map;

const BELT_GRIP: f64 = 0.7;
const ROLLER_GRIP: f64 = 0.35;
const GUARD_HEIGHT: f64 = 0.15;
// Half the depth of a standard belt.
const ARC_END: f64 = 0.085;
const SWEEP_MAX_ROWS: usize = 64;

/// Bind the deck slots of the matching stock conveyor to a project's part.
pub(crate) fn declare(row: &mut Value, bounds: &Value, templates: &[Value]) -> Option<()> {
    let bed = row["conveyor"]["bed"].as_str().unwrap_or("");
    let stock = match bed {
        "path" => BELT,
        "arc" | "sweep" => CURVE,
        _ => SPUR,
    };
    let template = templates.iter().find(|t| t["id"] == stock)?;
    let mut device = template["parts"][0].clone();
    device["packageId"] = row["id"].clone();
    // The declaration installs the drive of this placement.
    device.as_object_mut()?.remove("drive");
    row["drawnBed"] = json!({"kind":bed,"bounds":bounds});
    row["parts"] = json!([device]);
    row["poses"] = template["poses"].clone();
    row["layout"] = template["layout"].clone();
    Some(())
}

/// The stock conveyors are drawn by name. Their guards follow fixed settings.
pub(crate) fn draws(name: &str) -> bool {
    matches!(
        name,
        "beltConveyor" | "curvedConveyor" | "curvedRoller" | "spurConveyor" | "spurRollerConveyor"
    )
}

fn hosts(recipe: &Value) -> bool {
    matches!(kind(recipe), Some("path" | "arc" | "sweep"))
}

fn stock_spur(recipe: &Value) -> bool {
    recipe["draw"]
        .as_str()
        .is_some_and(|name| name.starts_with("spur"))
}

pub(crate) fn conveys(recipe: &Value) -> bool {
    recipe["drawnBed"].is_object()
}

fn kind(recipe: &Value) -> Option<&str> {
    recipe["drawnBed"]["kind"].as_str()
}

/// The host sets the guards of these beds. Other beds draw their own.
pub(super) fn hosted_guards(recipe: &Value) -> bool {
    hosts(recipe) || stock_spur(recipe)
}

pub(super) fn turning(recipe: &Value) -> bool {
    matches!(kind(recipe), Some("arc" | "sweep"))
}

struct Reader<'a> {
    schema: &'a Map<String, Value>,
    params: Value,
    bounds: &'a Value,
}

impl<'a> Reader<'a> {
    fn handle(&self, kind: &str, axis: &str) -> Option<(&'a str, &'a Value)> {
        let found = |(key, spec): (&'a String, &'a Value)| {
            let handle = &spec["handle"];
            (handle["kind"] == kind && (axis.is_empty() || handle["axis"] == axis))
                .then_some((key.as_str(), handle))
        };
        // The last face handle on an axis wins. A path has one handle.
        if axis.is_empty() {
            self.schema.iter().find_map(found)
        } else {
            self.schema.iter().rev().find_map(found)
        }
    }

    fn sibling(&self, handle: &Value, field: &str, name: &str) -> &Value {
        &self.params[handle[field].as_str().unwrap_or(name)]
    }

    fn size(&self, value: &Value, bound: &str, fallback: f64) -> Option<f64> {
        if let Some(v) = value.as_f64().filter(|v| *v > 0.) {
            return (v as f32).is_finite().then_some(v);
        }
        self.bounds[bound].as_f64().or(Some(fallback))
    }

    fn face(&self, axis: &str, bound: &str) -> Option<f64> {
        let (key, _) = self.handle("face", axis)?;
        self.size(&self.params[key], bound, 1.)
    }
}

impl Bed {
    pub(super) fn declared(recipe: &Value, part: &Value) -> Option<Self> {
        Self::shaped(recipe, part, &recipe["drawnBed"]["bounds"])
    }

    pub(super) fn shaped(recipe: &Value, part: &Value, bounds: &Value) -> Option<Self> {
        let schema = &recipe["declaration"]["params"];
        let params = oip::resolve(recipe, schema, part).ok()?;
        let read = Reader {
            schema: schema.as_object()?,
            params,
            bounds,
        };
        let conveyor = &recipe["conveyor"];
        let grip = conveyor["frictionParam"]
            .as_str()
            .and_then(|key| read.params[key].as_f64())
            .filter(|v| *v >= 0.)
            .map(|v| v * v / 0.5);
        let mut bed = Self {
            declared: true,
            friction: grip.unwrap_or(if conveyor["surface"] == "belt" {
                BELT_GRIP
            } else {
                ROLLER_GRIP
            }),
            guard_height: read.params["guardHeight"]
                .as_f64()
                .filter(|v| *v > 0.)
                .or_else(|| {
                    recipe["defaults"]["guardHeight"]
                        .as_f64()
                        .filter(|v| *v > 0.)
                })
                .unwrap_or(GUARD_HEIGHT),
            ..Self::default()
        };
        if !(bed.friction as f32).is_finite() {
            return None;
        }
        let shaped = match conveyor["bed"].as_str().unwrap_or("") {
            "path" => bed.read_path(&read),
            "arc" => bed.read_arc(&read),
            "sweep" => bed.read_sweep(&read),
            "spur" => bed.read_straight(&read, true),
            "straight" => bed.read_straight(&read, false),
            _ => None,
        };
        if shaped.is_none() {
            bed.read_loose(&read)?;
        }
        if stock_spur(recipe) && !hosts(recipe) {
            bed.read_stock_guards(&read)?;
        }
        Some(bed)
    }

    /// The named spur drawing reads its guards from fixed settings.
    fn read_stock_guards(&mut self, read: &Reader) -> Option<()> {
        let Some(Branch::Spur(spur)) = &mut self.branch else {
            return None;
        };
        spur.extend(&read.params["guardExtents"])?;
        self.stock_guards = true;
        self.guards = ["leftGuard", "rightGuard"].map(|key| read.params[key] != false);
        self.gaps(read.params["guardGaps"].as_array()?)
    }

    /// A deck that joins no neighbour: its handles are missing or unusable.
    fn read_loose(&mut self, read: &Reader) -> Option<()> {
        self.loose = true;
        self.branch = None;
        self.segments.clear();
        self.colliders.clear();
        self.frames.clear();
        self.length = read
            .face("x", "length")
            .or_else(|| read.bounds["length"].as_f64())?;
        self.width = read
            .face("z", "width")
            .or_else(|| read.bounds["width"].as_f64())?;
        Some(())
    }

    fn read_path(&mut self, read: &Reader) -> Option<()> {
        let (key, handle) = read.handle("path", "")?;
        let column = |name: &str, i: u64| handle[name].as_u64().unwrap_or(i) as usize;
        let (at, tilt) = (column("lengthCol", 0), column("tiltCol", 1));
        for row in read.params[key].as_array()? {
            self.segments.push(BeltSegment {
                length: positive(&row[at])?,
                tilt_deg: row[tilt].as_f64()?,
            });
        }
        self.width = read.size(read.sibling(handle, "widthParam", "width"), "width", 1.)?;
        self.height = read.size(read.sibling(handle, "heightParam", "height"), "top", 0.28)?;
        self.guards = [("leftGuardParam", "leftGuard"), ("rightGuardParam", "rightGuard")]
            .map(|(field, name)| *read.sibling(handle, field, name) != false);
        self.shape_path()?;
        self.openings(
            read.params["guardOpenings"]
                .as_array()
                .map_or(&[][..], Vec::as_slice),
        )
    }

    fn read_arc(&mut self, read: &Reader) -> Option<()> {
        let (key, handle) = read.handle("arc", "")?;
        let inner = read.sibling(handle, "innerRadiusParam", "innerRadius");
        self.width = read.size(read.sibling(handle, "widthParam", "width"), "width", 1.)?;
        self.guards = [
            ("innerGuardParam", "innerGuard"),
            ("outerGuardParam", "outerGuard"),
        ]
        .map(|(field, name)| *read.sibling(handle, field, name) != false);
        let gap = &handle["endGapParam"];
        let tracked = gap["param"]
            .as_str()
            .and_then(|name| read.params[name].as_f64())
            .map(|v| v * gap["scale"].as_f64().unwrap_or(1.) + gap["add"].as_f64().unwrap_or(0.))
            .filter(|v| *v >= 0.);
        let stub = tracked
            .or_else(|| handle["endGap"].as_f64())
            .unwrap_or(ARC_END);
        let curve = curve::Curve::new(
            inner.as_f64().filter(|v| *v > 0.).unwrap_or(0.5),
            read.params[key].as_f64().unwrap_or(90.),
            stub,
        )?;
        self.ends = curve.ends(self.width);
        self.branch = Some(Branch::Curve(curve));
        Some(())
    }

    fn read_sweep(&mut self, read: &Reader) -> Option<()> {
        let (key, handle) = read.handle("sweep", "")?;
        let rows = read.params[key].as_array()?;
        if rows.is_empty() || rows.len() > SWEEP_MAX_ROWS {
            return None;
        }
        let mut turns = 0.;
        let mut path = Vec::with_capacity(rows.len());
        for row in rows {
            let extent = positive(&row[0])?;
            let radius = row[1].as_f64()?;
            let rise = row.get(2).map_or(Some(0.), Value::as_f64)?;
            if row.get(3).is_some_and(|bank| bank.as_f64() != Some(0.)) {
                return None;
            }
            // A turn is written in degrees, and the path works in arc length.
            let length = if is_straight(radius) {
                extent
            } else {
                turns += extent / 360.;
                radius.abs() * extent * (PI / 180.)
            };
            if turns > SWEEP_MAX_TURNS {
                return None;
            }
            path.push(SweepRow {
                length,
                radius,
                rise,
            });
        }
        self.width = read.size(read.sibling(handle, "widthParam", "width"), "width", 1.)?;
        self.guards = [("leftGuardParam", "leftGuard"), ("rightGuardParam", "rightGuard")]
            .map(|(field, name)| *read.sibling(handle, field, name) == true);
        self.frames = sweep_frames(&path);
        let (first, last) = (self.frames.first()?.start, self.frames.last()?.end);
        let y = if last.y == first.y { 0. } else { last.y };
        self.ends = [
            [last.x, y, last.z, libm::cos(last.heading), -libm::sin(last.heading)],
            [first.x, 0., first.z, -libm::cos(first.heading), libm::sin(first.heading)],
        ];
        // How far the deck reaches from the part's origin, for finding neighbours.
        let reach = self.frames.iter().fold(0f64, |r, f| {
            let ends = f.start.x.hypot(f.start.z).max(f.end.x.hypot(f.end.z));
            let turn = if f.turn == 0. {
                0.
            } else {
                f.cx.hypot(f.cz) + f.row.radius.abs()
            };
            r.max(ends).max(turn)
        });
        self.length = 2. * reach;
        self.branch = Some(Branch::Sweep);
        Some(())
    }

    fn read_straight(&mut self, read: &Reader, splayed: bool) -> Option<()> {
        let (_, handle) = read.handle("face", "x")?;
        self.length = read.face("x", "length")?;
        self.width = read.face("z", "width")?;
        let angle = |field: &str| {
            handle[field]
                .as_str()
                .map(|key| read.params[key].as_f64().unwrap_or(0.))
        };
        let (front, back) = (angle("angleFrontParam"), angle("angleBackParam"));
        if splayed && (front.is_some() || back.is_some()) {
            let spur = spur::Spur::new(
                self.length,
                self.width,
                front.unwrap_or(0.),
                back.unwrap_or(0.),
                &json!([]),
            )?;
            self.ends = spur.ends(self.length);
            self.branch = Some(Branch::Spur(spur));
        } else {
            self.straight_ends();
        }
        Some(())
    }

    /// Draw the part's own solids, with the cuts its neighbours make in its guards.
    pub(super) fn draw_solids(&mut self, recipe: &Value, part: &Value) -> Option<()> {
        let schema = &recipe["declaration"]["params"];
        if recipe["draw"].is_string() {
            return Some(());
        }
        let mut params = oip::resolve(recipe, schema, part).ok()?;
        self.solids = drawing::solids(&recipe["draw"], &params).ok()?;
        let mut cut = false;
        if let Some(Branch::Spur(spur)) = self.branch
            && schema["guardExtents"].is_object()
            && self.bounds.iter().flatten().any(Option::is_some)
        {
            let mut rows = Vec::new();
            for (i, side) in [-1, 1].into_iter().enumerate() {
                let [back, front] = self.bounds[i];
                if back.is_some() || front.is_some() {
                    rows.push(json!([
                        side,
                        back.unwrap_or(spur.faces[2 * i]),
                        front.unwrap_or(spur.faces[2 * i + 1])
                    ]));
                }
            }
            params["guardExtents"] = rows.into();
            cut = true;
        }
        if schema["guardGaps"].is_object() && self.trims.iter().any(|t| !t.is_empty()) {
            let mut rows = Vec::new();
            for (side, trims) in [-1, 1].into_iter().zip(&self.trims) {
                rows.extend(trims.iter().map(|[a, b]| json!([a, b, side])));
            }
            params["guardGaps"] = rows.into();
            cut = true;
        }
        if cut {
            // Only the boxes take the cuts. A hull is a shape, not a guard.
            self.solids.retain(|s| !s.points.is_empty());
            let boxes = drawing::solids(&recipe["draw"], &params).ok()?;
            self.solids
                .extend(boxes.into_iter().filter(|s| s.points.is_empty()));
        }
        Some(())
    }

    /// The drawn guards of a spur, in world space, for merging with a neighbour's.
    pub(super) fn drawn_walls(&self, [x, y, z]: [f64; 3], yaw: f64) -> Vec<GuardWall> {
        let (c, s) = (libm::cos(yaw), libm::sin(yaw));
        let quat = yaw_tilt_quat(yaw, 0.);
        self.solids
            .iter()
            .enumerate()
            .filter_map(|(index, solid)| {
                let [dx, dy, dz] = solid.center;
                Some(GuardWall {
                    side: solid.side?,
                    index,
                    quat,
                    pos: [x + (dx * c + dz * s), y + dy, z + (dz * c - dx * s)],
                    half_len: solid.half[0],
                    hy: solid.half[1],
                    hz: solid.half[2],
                })
            })
            .collect()
    }

    pub(super) fn swept_walls(&self, [x, y, z]: [f64; 3], yaw: f64) -> Vec<GuardWall> {
        swept_guard_walls(
            &self.frames,
            self.width,
            self.guard_height,
            self.guards[0],
            self.guards[1],
            x,
            y,
            z,
            yaw,
        )
    }

    /// Replace the guards of the stock row with the solids the part draws.
    pub(super) fn own_solids(&self, row: &mut Value) -> Option<()> {
        let mut spans = std::collections::HashMap::new();
        for (i, wall) in self.placed.iter().enumerate() {
            if let Some(kept) = self.spans.get(&i) {
                spans.insert(wall.index, kept);
            }
        }
        let mut shapes = Vec::with_capacity(self.solids.len());
        for (i, solid) in self.solids.iter().enumerate() {
            let whole = vec![[-solid.half[0], solid.half[0]]];
            if !solid.points.is_empty() {
                shapes.push(solid.clone());
                continue;
            }
            for [lo, hi] in spans.get(&i).copied().unwrap_or(&whole) {
                if hi - lo > 1e-4 {
                    let mut kept = solid.clone();
                    kept.center[0] += (lo + hi) / 2.;
                    kept.half[0] = (hi - lo) / 2.;
                    shapes.push(kept);
                }
            }
        }
        drawing::place(row, shapes, 2).ok()
    }

    /// One level box, for a bed drawn as a plain rectangle.
    pub(super) fn contact_flat(&self, row: &mut Value) -> Option<()> {
        let mut deck = row["layout"]["bodies"].get(2)?.clone();
        words(&mut deck, 9, &[self.friction])?;
        words(&mut deck, 21, &[self.length / 2., 0.05, self.width / 2.])?;
        row["layout"]["bodies"][1] = deck;
        row["poses"][1] = json!([0, -0.05, 0, 0, 0, 0, 1]);
        self.own_solids(row)
    }

    pub(super) fn contact_sweep(&self, row: &mut Value, part: &Value) -> Option<()> {
        let deck = sweep_deck_subs(
            &self.frames,
            self.width,
            declared_speed(row, part),
            part["position"][0].as_f64()?,
            part["position"][2].as_f64()?,
            part["rotationY"].as_f64()?,
            CONVEYOR_BODY_THICKNESS,
            MAX_SEGMENT_DEG,
        );
        let count = deck.wedges.len();
        let body = &mut row["layout"]["bodies"][1];
        words(body, 9, &[self.friction])?;
        body["pieces"] = count.into();
        let data = body["words"].as_array_mut()?;
        data.truncate(12);
        let mut slots = vec![Vec::new(); deck.entries.len()];
        let mut facets = Vec::with_capacity(count);
        for (i, wedge) in deck.wedges.iter().enumerate() {
            let id = (i + 1) as f64;
            let head = [0., 0., 0., 0., 0., 0., 1., id, 3., 0., 0., 0., 8.];
            for v in head.iter().chain(wedge.points.as_flattened()) {
                let v = *v as f32;
                if !v.is_finite() {
                    return None;
                }
                data.push(v.to_bits().into());
            }
            slots[wedge.row].push(i);
            let mut facet = [0.; 16];
            match deck.entries[wedge.row] {
                SweepEntrySpec::Linear { vx, vy, vz, .. } => {
                    facet[..4].copy_from_slice(&[1., vx, vy, vz]);
                }
                SweepEntrySpec::Arc {
                    cx,
                    cz,
                    omega,
                    rise,
                    ..
                } => {
                    facet[..7].copy_from_slice(&[2., 0., omega * rise, 0., omega, cx, cz]);
                }
            }
            facet[7..10].copy_from_slice(&wedge.normal);
            facet[10..13].copy_from_slice(&wedge.flow);
            facets.push(facet);
        }
        let mut plans = Vec::with_capacity(slots.len());
        for entry in &deck.entries {
            plans.push(match *entry {
                SweepEntrySpec::Linear {
                    dir: [x, y, z], ..
                } => json!([4, x, y, z, null, null, null]),
                SweepEntrySpec::Arc {
                    cx,
                    cz,
                    rise,
                    omega_per_speed,
                    ..
                } => json!([3, cx, cz, omega_per_speed, rise, null, null]),
            });
        }
        row["layout"]["facets"] = json!(facets);
        row["layout"]["decks"] = json!([[2, 0, count]]);
        row["parts"][0]["slots"] = json!(slots);
        row["parts"][0]["deckPlan"] = plans.into();
        row["parts"][0]["placedDecks"] = true.into();
        self.drawn_guards(row)
    }
}

/// The speed setting of a placement, before its program or drive commands one.
pub(super) fn declared_speed(row: &Value, part: &Value) -> f64 {
    let key = row["conveyor"]["speedParam"].as_str().unwrap_or("speed");
    part["params"][key].as_f64().unwrap_or_default()
}
