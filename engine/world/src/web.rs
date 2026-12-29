//! One worker owns a WebAssembly instance. Borrow the input until the next
//! command, and let the host copy a reply before returning from publish.
use crate::{
    Project, ProjectPlan, World, compile_scene,
    kept_layout::{self, KeptLayout},
    plc::kept,
    presentation::{Presentation, ReviewMotion},
    review::Review,
    scene::{compile_with_controller, session_controller},
    session::{Output, Session},
};
use serde_json::{Value, json};
use std::cell::RefCell;
mod instances;

const MAX_BYTES: usize = 256 * 1024 * 1024;

#[repr(C)]
struct Slice {
    ptr: *const u8,
    len: usize,
}

#[link(wasm_import_module = "world")]
unsafe extern "C" {
    fn publish(slices: *const Slice, n: usize, size: usize);
    fn fault(text: *const u8, len: usize);
}

/// A panic aborts, and the host sees only a trap. Hand it the message and the source line first, so the host can
/// say what stopped the engine. Installed on the first call into the module, which is always world_reserve.
fn report_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let text = info.to_string();
            unsafe { fault(text.as_ptr(), text.len()) }
        }))
    });
}

#[derive(Default)]
struct Browser {
    catalog: Vec<u8>,
    presentation: Presentation,
    revision: Option<u64>,
    layout: u32,
}

impl Output for Browser {
    const NATIVE: bool = false;

    fn catalog(&self) -> &[u8] {
        &self.catalog
    }

    fn send(header: &Value, poses: &[f32], arenas: &[&[u8]]) -> Result<(), String> {
        let bytes = serde_json::to_vec(header).map_err(|e| e.to_string())?;
        let data = [bytes.as_slice(), bytemuck::cast_slice(poses)];
        let mut size = 4usize;
        let mut slices = Vec::with_capacity(data.len() + arenas.len());
        for slice in data.iter().chain(arenas) {
            size = size.saturating_add(slice.len());
            if size > MAX_BYTES {
                return Err("World reply exceeds the transport limit".into());
            }
            slices.push(Slice {
                ptr: slice.as_ptr(),
                len: slice.len(),
            });
        }
        // The host copies synchronously. None of the borrowed data escapes.
        unsafe { publish(slices.as_ptr(), slices.len(), size) }
        Ok(())
    }

    fn stop(&mut self) {}

    fn compact_io(&mut self) {
        self.presentation.compact_io();
    }

    fn track_drives(&mut self, world: &World) {
        self.presentation.track(world);
    }

    fn drives(&self) -> ReviewMotion {
        self.presentation.drives()
    }

    fn rewind(&mut self, drives: ReviewMotion) {
        self.presentation.rewind(drives);
        self.revision = None;
    }

    fn sample(&mut self, world: &World, _live: bool) -> Result<u32, String> {
        self.track_drives(world);
        Ok(0)
    }

    fn tick(
        &mut self,
        world: &World,
        _live: bool,
        ui: bool,
    ) -> Result<Option<(Value, Vec<f32>)>, String> {
        self.track_drives(world);
        if !ui {
            return Ok(None);
        }
        if self.revision != Some(world.layout_revision()) {
            self.revision = Some(world.layout_revision());
            self.layout = self.layout.wrapping_add(1).max(1);
        }
        let mut header = json!({ "count": world.products() });
        let poses = self.presentation.emit_records(world, self.layout, &mut header);
        Ok(Some((header, poses)))
    }
}

#[derive(Default)]
struct Worker {
    input: Vec<u8>,
    browser: Browser,
    scene: Value,
    project: Option<ProjectPlan>,
    instances: instances::Instances,
    session: Option<Session<Browser>>,
    review: Option<Review>,
    rest: crate::Rest,
    layout: KeptLayout,
}

impl Worker {
    fn open_project(&mut self) -> Result<(), String> {
        self.instances.ensure_idle()?;
        if self.session.is_some() || self.review.is_some() {
            return Err("Open a project in a fresh world".into());
        }
        self.scene = Value::Null;
        self.project = None;
        let document = Project::from_bytes(
            self.browser.catalog(),
            std::mem::take(&mut self.input),
            MAX_BYTES,
        )?;
        let summary = document.summary();
        self.project = Some(document.bind(None)?);
        Browser::post(json!({"type":"project","summary":summary}))
    }

    fn project_command(&mut self, msg: Value) -> Result<(), String> {
        match msg["type"].as_str() {
            Some("instance") => {
                let plan = self.project.as_ref().ok_or("Missing project plan")?;
                self.instances.command(plan, msg)
            }
            Some("projectExperiment") => {
                let plan = self.project.as_ref().ok_or("Missing project plan")?;
                let result = plan.experiment(&msg["spec"], &msg["observations"])?;
                Browser::post(json!({"type":"projectExperiment","result":result}))
            }
            Some("projectTest") => {
                let index = msg["case"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or("Missing project test number")?;
                let plan = self.project.as_ref().ok_or("Missing project plan")?;
                let test = plan.case(index)?;
                let result = match msg.get("variant") {
                    Some(variant) => {
                        plan.observe(&plan.variant(test, variant)?, &msg["observations"])?
                    }
                    None => plan.observe(test, &msg["observations"])?,
                };
                Browser::post(json!({"type":"projectTest","case":index,"result":result}))
            }
            Some("startProject") => {
                self.instances.ensure_idle()?;
                let plan = self.project.take().ok_or("Missing project plan")?;
                let mut start =
                    json!({"type":"init","recordInputs":msg["recordInputs"]==true,"commands":[]});
                start["plan"] = plan.into_plan();
                if msg["paused"] == true {
                    start["commands"] = json!([{"type":"setPaused","paused":true}]);
                }
                self.start(start, true)
            }
            _ => Err("Expected projectTest, projectExperiment, instance or startProject".into()),
        }
    }

    fn dispatch(&mut self) -> Result<(), String> {
        let mut msg: Value = serde_json::from_slice(&self.input).map_err(|e| e.to_string())?;
        if let Some(session) = &mut self.session {
            if msg["type"] != "runProgram" {
                return session.command(msg);
            }
            kept::begin();
            let done = session.command(msg);
            kept::settle();
            return done;
        }
        if self.project.is_some() {
            return self.project_command(msg);
        }
        if msg["type"] == "rest" {
            return Browser::post(self.rest.command(&msg, self.browser.catalog())?);
        }
        if msg["type"] == "catalog" {
            let packages = msg["packages"].as_array().ok_or("Missing built-in parts")?;
            let binding = crate::project::oip::catalog::Catalog::new(packages)?.binding()?;
            return Browser::post(json!({"type":"catalog","binding":binding}));
        }
        // The desktop build embeds a compiled line. This answers the plan and starts nothing.
        if msg["type"] == "plan" {
            let catalog = serde_json::from_slice(self.browser.catalog())
                .map_err(|_| "missing world catalog".to_string())?;
            return Browser::post(json!({"type":"plan","plan":compile_scene(catalog, &msg)?}));
        }
        if self.review.is_some() || msg["type"] == "review" {
            let review = self.review.get_or_insert_default();
            let (header, poses) = review.command(msg, self.browser.catalog());
            return Browser::send(&header, &poses, &[]);
        }
        if msg["type"] == "componentSequence" {
            let Ok(project) = Project::from_document(self.browser.catalog(), msg["project"].take())
            else {
                return Browser::post(json!({"type":"needsPlan"}));
            };
            return match project.component_sequence(msg["checkpoints"].take())? {
                Some(result) => {
                    let mut reply = json!({"type":"componentSequence"});
                    reply["result"] = result;
                    Browser::post(reply)
                }
                None => Browser::post(json!({"type":"needsPlan"})),
            };
        }
        let compiled = msg["type"] == "compile";
        let report = msg["reportReuse"] == true;
        let mut reused = false;
        kept::begin();
        if compiled {
            match self.compile(&msg) {
                Ok((plan, kept)) => {
                    reused = kept;
                    msg["plan"] = plan;
                    msg["type"] = "init".into();
                }
                Err(reason) => {
                    self.scene = msg["scene"].take();
                    return Browser::post(json!({"type":"needsPlan","reason":reason}));
                }
            }
        } else if !self.scene.is_null() {
            msg["scene"] = self.scene.take();
        }
        self.start(msg, compiled)?;
        let programs = kept::settle();
        if !report {
            return Ok(());
        }
        Browser::post(json!({"type":"reused","layout":reused,"programs":
            {"kept":programs.reused,"fromPage":programs.read,"compiled":programs.compiled}}))
    }

    /// The plan of a scene, and whether its layout was kept from the last run. The controller is
    /// bound first, since a guided layout depends on the signals it writes.
    fn compile(&mut self, msg: &Value) -> Result<(Value, bool), String> {
        let plc = session_controller(msg, msg["commands"].as_array().into_iter().flatten())?;
        let key = kept_layout::key(msg, plc.outputs.iter())?;
        if let Some(mut plan) = self.layout.read(&key)? {
            plan["plc"] = plc.config;
            return Ok((plan, true));
        }
        let catalog = serde_json::from_slice(self.browser.catalog())
            .map_err(|_| "missing world catalog".to_string())?;
        let mut plan = compile_with_controller(catalog, msg, plc)?;
        let config = plan["plc"].take();
        self.layout.keep(&key, &plan)?;
        plan["plc"] = config;
        Ok((plan, false))
    }

    /// Free a stopped run, so this engine builds the next one as a fresh engine would. The part
    /// catalog, the layout and the compiled programs stay.
    fn free_run(&mut self) {
        let catalog = match self.session.take() {
            Some(session) => session.into_output().catalog,
            None => std::mem::take(&mut self.browser.catalog),
        };
        let layout = std::mem::take(&mut self.layout);
        *self = Self::default();
        self.browser.catalog = catalog;
        self.layout = layout;
    }

    fn start(&mut self, msg: Value, compiled: bool) -> Result<(), String> {
        match Session::start(msg, compiled, std::mem::take(&mut self.browser)) {
            Ok(session) => self.session = Some(session),
            Err(reason) => Browser::post(json!({"type":"unsupported","reason":reason}))?,
        }
        Ok(())
    }
}

thread_local! {
    static WORKER: RefCell<Worker> = RefCell::default();
}

#[unsafe(no_mangle)]
pub extern "C" fn world_reserve(len: usize) -> *mut u8 {
    report_panics();
    if !(1..=MAX_BYTES).contains(&len) {
        return std::ptr::null_mut();
    }
    WORKER.with_borrow_mut(|worker| {
        worker.input.resize(len, 0);
        worker.input.as_mut_ptr()
    })
}

/// How many times the engine's memory has grown (allocator.rs). For measurements of a build.
#[unsafe(no_mangle)]
pub extern "C" fn world_memory_grows() -> u32 {
    crate::allocator::grows()
}

/// The most bytes the engine's allocator has handed out at any time (allocator.rs). For measurements.
#[unsafe(no_mangle)]
pub extern "C" fn world_memory_peak() -> usize {
    crate::allocator::peak()
}

#[unsafe(no_mangle)]
pub extern "C" fn world_catalog() {
    WORKER.with_borrow_mut(|worker| worker.browser.catalog = std::mem::take(&mut worker.input));
}

/// The input is a program the page compiled (`Image::export`), for the next command.
#[unsafe(no_mangle)]
pub extern "C" fn world_program_image() {
    WORKER.with_borrow_mut(|worker| kept::give(std::mem::take(&mut worker.input)));
}

/// Free the stopped run before the next one starts in this engine.
#[unsafe(no_mangle)]
pub extern "C" fn world_free_run() {
    WORKER.with_borrow_mut(Worker::free_run);
}

fn execute(f: impl FnOnce(&mut Worker) -> Result<(), String>) -> bool {
    match WORKER.with_borrow_mut(f) {
        Ok(()) => true,
        Err(message) => {
            let _ = Browser::post(json!({"type":"error", "message":message}));
            false
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn world_project() -> bool {
    execute(Worker::open_project)
}

#[unsafe(no_mangle)]
pub extern "C" fn world_command() -> bool {
    let done = execute(Worker::dispatch);
    kept::take_back();
    done
}

#[unsafe(no_mangle)]
pub extern "C" fn world_instance_step(id: u32, steps: f64) -> bool {
    execute(|worker| worker.instances.step(id, steps))
}

#[unsafe(no_mangle)]
pub extern "C" fn world_instance_motion(id: u32) -> *const u32 {
    let mut result = std::ptr::null();
    execute(|worker| {
        result = worker.instances.motion(id)?;
        Ok(())
    });
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn world_refresh(age_ms: f64, interval_ms: f64, coarse: u32) -> u32 {
    WORKER.with_borrow_mut(|w| {
        w.session
            .as_mut()
            .is_some_and(|session| session.refresh(age_ms, interval_ms, coarse != 0)) as u32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn world_pump() -> f64 {
    match WORKER.with_borrow_mut(|w| w.session.as_mut().map(Session::pump)) {
        Some(Ok(delay)) => delay.as_secs_f64() * 1000.,
        Some(Err(message)) => {
            let _ = Browser::post(json!({"type":"error", "message":message}));
            -1.
        }
        None => -1.,
    }
}
