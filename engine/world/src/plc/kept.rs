//! Programs a browser engine keeps between runs, and programs the page compiled for it.
//! An image is kept before its ports are bound, so the wiring of one run never reaches the next.
use oip_plc_compiler::Image;
use std::cell::RefCell;

struct Kept {
    source: Vec<u16>,
    image: Image,
    /// The current run compiled this text. A new run starts with it false.
    asked: bool,
}

#[derive(Default)]
struct Programs {
    /// Off on the desktop, where each run has an engine of its own.
    on: bool,
    kept: Vec<Kept>,
    /// Images from the page (`Image::export`), for the next command.
    given: Vec<Vec<u8>>,
    counts: Counts,
}

/// Where the images of a run came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub reused: u32,
    pub read: u32,
    pub compiled: u32,
}

thread_local! {
    static PROGRAMS: RefCell<Programs> = RefCell::default();
}

/// The unbound image of `source`: the one kept from an earlier compile, the page's, or a new one.
pub(super) fn image(
    source: &[u16],
    compile: impl FnOnce() -> Result<Image, String>,
) -> Result<Image, String> {
    let ready = PROGRAMS.with_borrow_mut(|p| {
        if !p.on {
            return None;
        }
        if let Some(kept) = p.kept.iter_mut().find(|k| k.source == source) {
            kept.asked = true;
            p.counts.reused += 1;
            return Some(kept.image.clone());
        }
        // Another text replaces the ones the run has not asked for. They go before the compile, so an
        // edited program does not add to the memory.
        p.kept.retain(|k| k.asked);
        let image = p.given.iter().find_map(|bytes| Image::import(bytes, source).ok())?;
        p.counts.read += 1;
        Some(p.keep(source, image))
    });
    if let Some(image) = ready {
        return Ok(image);
    }
    let image = compile()?;
    Ok(PROGRAMS.with_borrow_mut(|p| {
        if !p.on {
            return image;
        }
        p.counts.compiled += 1;
        p.keep(source, image)
    }))
}

impl Programs {
    fn keep(&mut self, source: &[u16], image: Image) -> Image {
        self.kept.push(Kept { source: source.to_vec(), image: image.clone(), asked: true });
        image
    }
}

/// Compile without keeping the image or using a kept one. Each edit of a running program is another
/// text, and keeping them all would add their memory to the run.
pub(super) fn aside<T>(compile: impl FnOnce() -> T) -> T {
    let on = PROGRAMS.with_borrow_mut(|p| std::mem::take(&mut p.on));
    let result = compile();
    PROGRAMS.with_borrow_mut(|p| p.on = on);
    result
}

/// Take an image the page compiled, for the next command.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn give(bytes: Vec<u8>) {
    PROGRAMS.with_borrow_mut(|p| p.given.push(bytes));
}

/// Forget the images given for the last command.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn take_back() {
    PROGRAMS.with_borrow_mut(|p| p.given.clear());
}

/// A run starts or attaches other programs. It keeps the programs it asks for and drops the others (`settle`).
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn begin() {
    PROGRAMS.with_borrow_mut(|p| {
        p.on = true;
        p.counts = Counts::default();
        for kept in &mut p.kept {
            kept.asked = false;
        }
    });
}

/// The run has compiled what it asked for.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn settle() -> Counts {
    PROGRAMS.with_borrow_mut(|p| {
        p.kept.retain(|k| k.asked);
        p.counts
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plc::compile_controller;
    use oip_plc_compiler::Compiler;
    use serde_json::{Value, json};

    const SOURCE: &str = "PROGRAM Line VAR_INPUT Push : BOOL; END_VAR VAR_OUTPUT Pulses : DINT; END_VAR
        IF Push THEN Pulses := Pulses + 1; END_IF; END_PROGRAM
        CONFIGURATION C RESOURCE R ON PLC TASK T(INTERVAL := T#10ms, PRIORITY := 0);
        PROGRAM Line WITH T : Line; END_RESOURCE END_CONFIGURATION";

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn bound(text: &str, ports: &Value) -> Vec<u8> {
        compile_controller(text, &Value::Null, ports, std::iter::empty()).unwrap().1.export(&units(text))
    }

    fn counts(reused: u32, read: u32, compiled: u32) -> Counts {
        Counts { reused, read, compiled }
    }

    #[test]
    fn a_program_is_compiled_once_until_its_text_changes() {
        let none = json!({});
        let fresh = bound(SOURCE, &none);
        begin();
        assert_eq!(settle(), counts(0, 0, 0));
        // The binding of one run must not reach the image of the next.
        let ports = json!({"inputs":["Push"], "outputs":["Pulses"], "aliases":{"Pulses":"Line.Pulses", "Push":"Line.Push"}});
        bound(SOURCE, &ports);
        assert_eq!(settle(), counts(0, 0, 1));
        for _ in 0..2 {
            begin();
            assert!(bound(SOURCE, &none) == fresh);
            assert_eq!(settle(), counts(1, 0, 0));
        }
        // Another text replaces it.
        let edited = SOURCE.replace("Pulses + 1", "Pulses + 2");
        begin();
        assert!(bound(&edited, &none) != fresh);
        assert_eq!(settle(), counts(0, 0, 1));
        begin();
        bound(SOURCE, &none);
        // The programs of one run stay together.
        bound(&edited, &none);
        assert_eq!(settle(), counts(0, 0, 2));
        begin();
        bound(&edited, &none);
        bound(SOURCE, &none);
        assert_eq!(settle(), counts(2, 0, 0));
        // A run that asks for one of them drops the other.
        begin();
        bound(SOURCE, &none);
        settle();
        begin();
        bound(SOURCE, &none);
        bound(&edited, &none);
        assert_eq!(settle(), counts(1, 0, 1));
        // An edit of the running program is not kept.
        begin();
        bound(SOURCE, &none);
        aside(|| bound(&edited, &none));
        assert_eq!(settle(), counts(1, 0, 0));
        assert_eq!(PROGRAMS.with_borrow(|p| p.kept.len()), 1);
    }

    #[test]
    fn a_program_the_page_compiled_runs_as_one_compiled_here() {
        let none = json!({});
        let fresh = bound(SOURCE, &none);
        let source = units(SOURCE);
        let page = Compiler::default().compile(&source).unwrap().export(&source);
        let edited = SOURCE.replace("Pulses + 1", "Pulses + 2");
        let clear = || {
            take_back();
            begin();
            settle();
            begin();
        };
        clear();
        // The page sends one image for each program of the run, in any order.
        let other = units(&edited);
        give(Compiler::default().compile(&other).unwrap().export(&other));
        give(page.clone());
        assert!(bound(SOURCE, &none) == fresh);
        assert_eq!(settle(), counts(0, 1, 0));
        take_back();
        begin();
        assert!(bound(SOURCE, &none) == fresh);
        assert_eq!(settle(), counts(1, 0, 0));
        // An image of another text, or a damaged one, is compiled here instead.
        let mut damaged = page.clone();
        *damaged.last_mut().unwrap() ^= 1;
        for (text, bytes) in [
            (edited.as_str(), page.clone()),
            (SOURCE, page[..page.len() - 1].to_vec()),
            (SOURCE, damaged),
            (SOURCE, Vec::new()),
        ] {
            clear();
            give(bytes);
            let image = bound(text, &none);
            assert_eq!(settle(), counts(0, 0, 1));
            assert_eq!(image == fresh, text == SOURCE);
        }
        clear();
    }
}
