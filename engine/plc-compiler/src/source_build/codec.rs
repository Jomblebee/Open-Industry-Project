//! A compiled image as bytes. The page's compiler hands a program it compiled to the simulation
//! engine, which holds the same compiler in another module and runs it without compiling it again.
//!
//! The bytes are read as untrusted. The header is checked first: a different format, compiler
//! source or program text is refused by name, and a checksum covers the rest. Every count
//! is checked against the bytes left before anything is read or allocated, and a bad byte is an
//! error, never a panic. Sets and maps are written sorted, so writing an image that was read gives
//! the same bytes.
use super::connections::paths::{Port, Shape};
use super::{
    ARENA_BYTES, Connection, Endpoint, Field, Image, Instance, Record, Schedule, ScheduledBlock,
    Span, Task,
};
use crate::lower_source::Expansion;
use crate::rules::{Scalar, TYPES};
use std::collections::HashMap;
use std::sync::Arc;

const MAGIC: &[u8; 4] = b"OIPI";
/// Raise it whenever what is written changes.
pub const FORMAT: u8 = 1;
/// The compiler's source, as build.rs names it. An image is read only by the source that wrote it.
const SOURCE: &str = env!("OIP_PLC_COMPILER_SOURCE");
/// A port's shape nests no deeper than this when read.
const DEPTH: u32 = 64;
/// A list read from the bytes reserves at most this many items before they are read.
const RESERVE: usize = 1024;

#[derive(Default)]
pub(crate) struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, n: u8) {
        self.0.push(n);
    }
    pub fn bool(&mut self, b: bool) {
        self.0.push(u8::from(b));
    }
    pub fn u16(&mut self, n: u16) {
        self.0.extend(n.to_le_bytes());
    }
    pub fn u32(&mut self, n: u32) {
        self.0.extend(n.to_le_bytes());
    }
    pub fn u64(&mut self, n: u64) {
        self.0.extend(n.to_le_bytes());
    }
    pub fn usize(&mut self, n: usize) {
        self.u64(n as u64);
    }
    pub fn i32(&mut self, n: i32) {
        self.0.extend(n.to_le_bytes());
    }
    pub fn i128(&mut self, n: i128) {
        self.0.extend(n.to_le_bytes());
    }
    /// By its bits, so a NaN keeps its payload.
    pub fn f64(&mut self, n: f64) {
        self.u64(n.to_bits());
    }
    /// A count. No list in an image reaches 2^32 items: the arena is 64 MiB.
    pub fn len(&mut self, n: usize) {
        self.u32(n as u32);
    }
    pub fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.len(b.len());
        self.0.extend_from_slice(b);
    }
    pub fn units(&mut self, units: &[u16]) {
        self.len(units.len());
        for u in units {
            self.u16(*u);
        }
    }
    pub fn opt<T>(&mut self, value: Option<T>, f: impl FnOnce(&mut Self, T)) {
        match value {
            None => self.u8(0),
            Some(v) => {
                self.u8(1);
                f(self, v);
            }
        }
    }
    pub fn list<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Self, &T)) {
        self.len(items.len());
        for item in items {
            f(self, item);
        }
    }
    /// Strings in sorted order, for a set.
    pub fn sorted<'a>(&mut self, items: impl Iterator<Item = &'a String>) {
        let mut items: Vec<&String> = items.collect();
        items.sort_unstable();
        self.list(&items, |w, s| w.str(s));
    }
}

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    pub fn at(&self) -> usize {
        self.at
    }
    pub fn left(&self) -> usize {
        self.bytes.len().saturating_sub(self.at)
    }
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let taken = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(taken)
    }
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|[b]| b)
    }
    pub fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }
    pub fn usize(&mut self) -> Option<usize> {
        usize::try_from(self.u64()?).ok()
    }
    pub fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }
    pub fn i128(&mut self) -> Option<i128> {
        self.array().map(i128::from_le_bytes)
    }
    pub fn f64(&mut self) -> Option<f64> {
        self.u64().map(f64::from_bits)
    }
    /// A count of items at least `min` bytes long each, refused when the bytes left cannot hold
    /// them.
    pub fn len(&mut self, min: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        (n.checked_mul(min.max(1))? <= self.left()).then_some(n)
    }
    pub fn str(&mut self) -> Option<String> {
        let n = self.len(1)?;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    pub fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = self.len(1)?;
        Some(self.take(n)?.to_vec())
    }
    pub fn units(&mut self) -> Option<Vec<u16>> {
        let n = self.len(2)?;
        let raw = self.take(n.checked_mul(2)?)?;
        Some(
            raw.chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect(),
        )
    }
    pub fn opt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<Option<T>> {
        match self.u8()? {
            0 => Some(None),
            1 => f(self).map(Some),
            _ => None,
        }
    }
    /// `min` is the fewest bytes one item is written in.
    pub fn list<T>(
        &mut self,
        min: usize,
        mut f: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<Vec<T>> {
        let n = self.len(min)?;
        let mut items = Vec::with_capacity(n.min(RESERVE));
        for _ in 0..n {
            items.push(f(self)?);
        }
        Some(items)
    }
}

/// FNV-1a. Each step maps one byte onto the hash one to one, so any one changed byte changes it.
fn fnv(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The header names the program text, so an image is never run for another text.
fn text_hash(source: &[u16]) -> u64 {
    fnv(source.iter().flat_map(|u| u.to_le_bytes()))
}

fn scalar(w: &mut Writer, s: Scalar) {
    w.u8(s as u8);
}

fn read_scalar(r: &mut Reader) -> Option<Scalar> {
    let b = r.u8()?;
    TYPES.into_iter().find(|t| *t as u8 == b)
}

fn span(w: &mut Writer, s: Span) {
    for n in [s.from, s.to, s.line, s.column] {
        w.u32(n);
    }
}

fn read_span(r: &mut Reader) -> Option<Span> {
    Some(Span {
        from: r.u32()?,
        to: r.u32()?,
        line: r.u32()?,
        column: r.u32()?,
    })
}

fn endpoint(w: &mut Writer, e: &Endpoint) {
    w.str(&e.path);
    w.u32(e.offset);
}

fn read_endpoint(r: &mut Reader) -> Option<Endpoint> {
    Some(Endpoint {
        path: r.str()?,
        offset: r.u32()?,
    })
}

fn field(w: &mut Writer, f: &Field) {
    w.opt(f.defaults.as_deref(), |w, d| {
        w.list(d, |w, &(i, v)| {
            w.usize(i);
            w.f64(v);
        })
    });
    w.bool(f.indirect);
    w.u16(f.capacity);
    w.opt(f.text.as_deref(), Writer::units);
    w.str(&f.name);
    w.u32(f.offset);
    w.opt(f.scalar, scalar);
    w.opt(f.block, Writer::usize);
    w.opt(f.standard, Writer::usize);
    w.u8(f.section);
    w.opt(f.retain, Writer::bool);
    w.opt(f.init, Writer::f64);
    w.opt(f.wide, Writer::u64);
    w.opt(f.location.as_deref(), Writer::str);
    for b in [f.hidden, f.private_member, f.constant, f.is_enum, f.compiled_name] {
        w.bool(b);
    }
    w.u8(f.compiled_block_mode);
    w.opt(f.bulk, |w, (a, b)| {
        w.u32(a);
        w.u32(b);
    });
    span(w, f.span);
}

fn read_field(r: &mut Reader) -> Option<Field> {
    Some(Field {
        defaults: r.opt(|r| {
            r.list(16, |r| Some((r.usize()?, r.f64()?)))
                .map(Vec::into_boxed_slice)
        })?,
        indirect: r.bool()?,
        capacity: r.u16()?,
        text: r.opt(|r| r.units().map(Arc::from))?,
        name: r.str()?,
        offset: r.u32()?,
        scalar: r.opt(read_scalar)?,
        block: r.opt(Reader::usize)?,
        standard: r.opt(Reader::usize)?,
        section: r.u8()?,
        retain: r.opt(Reader::bool)?,
        init: r.opt(Reader::f64)?,
        wide: r.opt(Reader::u64)?,
        location: r.opt(Reader::str)?,
        hidden: r.bool()?,
        private_member: r.bool()?,
        constant: r.bool()?,
        is_enum: r.bool()?,
        compiled_name: r.bool()?,
        compiled_block_mode: r.u8()?,
        bulk: r.opt(|r| Some((r.u32()?, r.u32()?)))?,
        span: read_span(r)?,
    })
}

fn record(w: &mut Writer, rec: &Record, modules: &HashMap<&[u8], u32>) {
    w.str(&rec.name);
    w.list(&rec.fields, field);
    w.u32(modules[&*rec.module]);
    w.u32(rec.size);
    w.u32(rec.align);
    span(w, rec.span);
    w.usize(rec.depth);
    w.u32(rec.instances);
}

fn read_record(r: &mut Reader, modules: &[Arc<[u8]>]) -> Option<Record> {
    Some(Record {
        name: r.str()?,
        fields: r.list(1, read_field)?,
        module: modules.get(r.u32()? as usize)?.clone(),
        size: r.u32()?,
        align: r.u32()?,
        span: read_span(r)?,
        depth: r.usize()?,
        instances: r.u32()?,
    })
}

fn connection(w: &mut Writer, c: &Connection) {
    w.opt(c.range.as_ref(), |w, (ty, lo, hi, name)| {
        scalar(w, *ty);
        w.i128(*lo);
        w.i128(*hi);
        w.str(name);
    });
    w.bool(c.alias);
    w.str(&c.name);
    w.bool(c.output);
    w.u32(c.pin);
    w.usize(c.size);
    w.opt(c.endpoint.as_ref(), endpoint);
    w.opt(c.literal, Writer::f64);
    w.bool(c.boolean);
    w.0.extend_from_slice(&c.bytes);
    span(w, c.span);
}

fn read_connection(r: &mut Reader) -> Option<Connection> {
    Some(Connection {
        range: r.opt(|r| Some((read_scalar(r)?, r.i128()?, r.i128()?, r.str()?)))?,
        alias: r.bool()?,
        name: r.str()?,
        output: r.bool()?,
        pin: r.u32()?,
        size: r.usize()?,
        endpoint: r.opt(read_endpoint)?,
        literal: r.opt(Reader::f64)?,
        boolean: r.bool()?,
        bytes: r.array()?,
        span: read_span(r)?,
    })
}

fn shape(w: &mut Writer, s: &Shape) {
    match s {
        Shape::Scalar(ty, cap) => {
            w.u8(0);
            scalar(w, *ty);
            w.u16(*cap);
        }
        Shape::Array(dims, inner) => {
            w.u8(1);
            w.list(dims, |w, &(lo, hi)| {
                w.i32(lo);
                w.i32(hi);
            });
            shape(w, inner);
        }
        Shape::Record(name, members) => {
            w.u8(2);
            w.str(name);
            w.list(members, |w, (name, s)| {
                w.str(name);
                shape(w, s);
            });
        }
    }
}

fn read_shape(r: &mut Reader, depth: u32) -> Option<Shape> {
    let depth = depth.checked_sub(1)?;
    Some(match r.u8()? {
        0 => Shape::Scalar(read_scalar(r)?, r.u16()?),
        1 => {
            let dims = r.list(8, |r| Some((r.i32()?, r.i32()?)))?;
            Shape::Array(dims, Box::new(read_shape(r, depth)?))
        }
        2 => {
            let name = r.str()?;
            let members = r.list(5, |r| Some((r.str()?, read_shape(r, depth)?)))?;
            Shape::Record(name, members)
        }
        _ => return None,
    })
}

fn port(w: &mut Writer, p: &Port) {
    w.str(&p.path);
    w.str(&p.alias);
    w.str(&p.location);
    w.bool(p.write);
    shape(w, &p.shape);
    w.opt(p.range.as_ref(), |w, (name, lo, hi)| {
        w.str(name);
        w.i128(*lo);
        w.i128(*hi);
    });
    span(w, p.pos);
    w.opt(p.value.as_deref(), Writer::str);
}

fn read_port(r: &mut Reader) -> Option<Port> {
    Some(Port {
        path: r.str()?,
        alias: r.str()?,
        location: r.str()?,
        write: r.bool()?,
        shape: read_shape(r, DEPTH)?,
        range: r.opt(|r| Some((r.str()?, r.i128()?, r.i128()?)))?,
        pos: read_span(r)?,
        value: r.opt(Reader::str)?,
    })
}

fn task(w: &mut Writer, t: &Task) {
    w.opt(t.resource, Writer::usize);
    w.opt(t.trigger.as_ref(), endpoint);
    w.str(&t.name);
    w.f64(t.interval_ms);
    w.u32(t.priority);
    span(w, t.span);
}

fn read_task(r: &mut Reader) -> Option<Task> {
    Some(Task {
        resource: r.opt(Reader::usize)?,
        trigger: r.opt(read_endpoint)?,
        name: r.str()?,
        interval_ms: r.f64()?,
        priority: r.u32()?,
        span: read_span(r)?,
    })
}

fn instance(w: &mut Writer, i: &Instance) {
    w.list(&i.blocks, |w, b| {
        w.str(&b.name);
        w.usize(b.task);
        w.usize(b.entry);
        b.spans.iter().for_each(|&s| span(w, s));
    });
    w.opt(i.resource, Writer::usize);
    w.list(&i.connections, connection);
    w.str(&i.name);
    w.bool(i.retain);
    w.usize(i.program);
    w.usize(i.entry);
    w.opt(i.task, Writer::usize);
    w.u32(i.base);
    i.spans.iter().for_each(|&s| span(w, s));
}

fn read_instance(r: &mut Reader) -> Option<Instance> {
    Some(Instance {
        blocks: r.list(52, |r| {
            Some(ScheduledBlock {
                name: r.str()?,
                task: r.usize()?,
                entry: r.usize()?,
                spans: [read_span(r)?, read_span(r)?],
            })
        })?,
        resource: r.opt(Reader::usize)?,
        connections: r.list(1, read_connection)?,
        name: r.str()?,
        retain: r.bool()?,
        program: r.usize()?,
        entry: r.usize()?,
        task: r.opt(Reader::usize)?,
        base: r.u32()?,
        spans: [read_span(r)?, read_span(r)?, read_span(r)?],
    })
}

fn schedule(w: &mut Writer, s: &Schedule) {
    w.list(&s.paths, port);
    w.str(&s.resource);
    w.list(&s.resource_names, |w, n| w.str(n));
    w.list(&s.resources, |w, &(a, b)| {
        span(w, a);
        span(w, b);
    });
    w.list(&s.tasks, task);
    w.list(&s.instances, instance);
    span(w, s.name);
}

fn read_schedule(r: &mut Reader) -> Option<Schedule> {
    Some(Schedule {
        paths: r.list(1, read_port)?,
        resource: r.str()?,
        resource_names: r.list(4, Reader::str)?,
        resources: r.list(32, |r| Some((read_span(r)?, read_span(r)?)))?,
        tasks: r.list(1, read_task)?,
        instances: r.list(1, read_instance)?,
        name: read_span(r)?,
    })
}

/// Runs of zero bytes are written as their length, since most of an arena is zero. Each step is a
/// run of zeros, then the bytes up to the next run of at least eight zeros or the end.
fn memory(w: &mut Writer, bytes: &[u8]) {
    w.len(bytes.len());
    let zeros = |from: usize| bytes[from..].iter().take_while(|&&b| b == 0).count();
    let mut at = 0;
    while at < bytes.len() {
        let start = at + zeros(at);
        let mut end = start;
        while end < bytes.len() {
            if bytes[end] != 0 {
                end += 1;
                continue;
            }
            let run = zeros(end);
            if run >= 8 || end + run == bytes.len() {
                break;
            }
            end += run;
        }
        w.len(start - at);
        w.bytes(&bytes[start..end]);
        at = end;
    }
}

fn read_memory(r: &mut Reader) -> Option<Vec<u8>> {
    let total = r.u32()? as usize;
    if total > ARENA_BYTES as usize {
        return None;
    }
    let mut bytes = Vec::with_capacity(total);
    while bytes.len() < total {
        let zeros = r.u32()? as usize;
        let literal = r.len(1)?;
        if zeros == 0 && literal == 0 {
            return None;
        }
        let end = bytes.len().checked_add(zeros)?.checked_add(literal)?;
        if end > total {
            return None;
        }
        bytes.resize(bytes.len() + zeros, 0);
        bytes.extend_from_slice(r.take(literal)?);
    }
    Some(bytes)
}

/// The records in the order they are written: the globals, the blocks, the main program, the
/// others.
fn records(image: &Image) -> impl Iterator<Item = &Record> {
    std::iter::once(&image.globals)
        .chain(&image.blocks)
        .chain(std::iter::once(&image.main))
        .chain(&image.others)
}

/// What the scan host indexes by: every block, program, task and resource an image names is in it,
/// and every program's region is inside the arena.
fn consistent(image: &Image) -> bool {
    let blocks = image.blocks.len();
    let fields = records(image)
        .all(|r| r.fields.iter().all(|f| f.block.is_none_or(|b| b < blocks)));
    let arena = image.initial.len() as u64;
    let inside = |base: u32, size: u32| u64::from(base) + u64::from(size) <= arena;
    let Some(s) = &image.schedule else {
        return fields && inside(image.base, image.main.size);
    };
    let tasks = s.tasks.len();
    let resources = s.resource_names.len();
    fields
        && s.tasks.iter().all(|t| t.resource.is_none_or(|n| n < resources))
        && s.instances.iter().all(|i| {
            let program = match i.program {
                0 => Some(&image.main),
                n => image.others.get(n - 1),
            };
            program.is_some_and(|p| inside(i.base, p.size))
                && i.task.is_none_or(|t| t < tasks)
                && i.resource.is_none_or(|n| n < resources)
                && i.blocks.iter().all(|b| b.task < tasks)
        })
}

impl Image {
    /// The image as bytes that `Image::import` reads back in any module of the same compiler source,
    /// for the program text `source` it was compiled from.
    pub fn export(&self, source: &[u16]) -> Vec<u8> {
        let mut w = Writer::default();
        w.0.extend_from_slice(MAGIC);
        w.u8(FORMAT);
        w.str(SOURCE);
        w.len(source.len());
        w.u64(text_hash(source));
        // The sum of what follows it, written last.
        let sum = w.0.len();
        w.u64(0);
        w.opt(self.schedule.as_ref(), schedule);
        w.u32(self.scratch_start);
        w.opt(self.expansion.as_ref(), |w, e| e.write_to(w));
        w.u32(self.base);
        memory(&mut w, &self.initial);
        // Records can share a module, and one written once is shared again when read.
        let mut modules: HashMap<&[u8], u32> = HashMap::new();
        let mut table: Vec<&[u8]> = Vec::new();
        for r in records(self) {
            modules.entry(&r.module[..]).or_insert_with(|| {
                table.push(&r.module[..]);
                table.len() as u32 - 1
            });
        }
        w.list(&table, |w, m| w.bytes(m));
        record(&mut w, &self.globals, &modules);
        w.list(&self.blocks, |w, r| record(w, r, &modules));
        record(&mut w, &self.main, &modules);
        w.list(&self.others, |w, r| record(w, r, &modules));
        w.u32(self.reused);
        w.u32(self.moved);
        let total = fnv(w.0[sum + 8..].iter().copied());
        w.0[sum..sum + 8].copy_from_slice(&total.to_le_bytes());
        w.0
    }

    /// Read an image `export` wrote for the program text `source`. Anything else is refused with
    /// the reason.
    pub fn import(bytes: &[u8], source: &[u16]) -> Result<Self, String> {
        let mut r = Reader::new(bytes);
        if r.take(MAGIC.len()) != Some(MAGIC) {
            return Err("the bytes are not a program image".into());
        }
        let format = r.u8().ok_or("the program image ends in its header")?;
        if format != FORMAT {
            return Err(format!(
                "the program image is format {format}, and this build reads format {FORMAT}"
            ));
        }
        let compiler = r.str().ok_or("the program image ends in its header")?;
        if compiler != SOURCE {
            return Err(format!(
                "the program image was made by compiler source {compiler}, and this is {SOURCE}"
            ));
        }
        let length = r.u32().ok_or("the program image ends in its header")?;
        let hash = r.u64().ok_or("the program image ends in its header")?;
        if length as usize != source.len() || hash != text_hash(source) {
            return Err("the program image was compiled from another program text".into());
        }
        let sum = r.u64().ok_or("the program image ends in its header")?;
        let rest = r.take(r.left()).unwrap_or_default();
        if fnv(rest.iter().copied()) != sum {
            return Err("the program image is damaged: its checksum does not match".into());
        }
        let mut r = Reader::new(rest);
        let image = read_body(&mut r)
            .ok_or_else(|| format!("the program image is damaged near byte {}", r.at()))?;
        if r.left() != 0 {
            return Err(format!("the program image has {} bytes past its end", r.left()));
        }
        if !consistent(&image) {
            return Err("the program image names parts of a program it does not hold".into());
        }
        Ok(image)
    }
}

fn read_body(r: &mut Reader) -> Option<Image> {
    let schedule = r.opt(read_schedule)?;
    let scratch_start = r.u32()?;
    let expansion = r.opt(Expansion::read_from)?;
    let base = r.u32()?;
    let initial = read_memory(r)?;
    let modules: Vec<Arc<[u8]>> = r.list(4, |r| r.bytes().map(Arc::from))?;
    let globals = read_record(r, &modules)?;
    let blocks = r.list(1, |r| read_record(r, &modules))?;
    let main = read_record(r, &modules)?;
    let others = r.list(1, |r| read_record(r, &modules))?;
    Some(Image {
        schedule,
        scratch_start,
        expansion,
        base,
        initial,
        main,
        others,
        blocks,
        globals,
        reused: r.u32()?,
        moved: r.u32()?,
    })
}

#[cfg(test)]
#[path = "codec_tests.rs"]
mod tests;
