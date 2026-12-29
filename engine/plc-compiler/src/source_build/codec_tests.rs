use super::FORMAT;
use crate::{Compiler, Image};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn compiled(text: &str) -> Image {
    Compiler::default().compile(&units(text)).expect("the program compiles")
}

/// Write the image, read it and write it again. The two writes are the same bytes.
fn round_trip(text: &str) -> (Image, Image, Vec<u8>) {
    let source = units(text);
    let image = compiled(text);
    let bytes = image.export(&source);
    let read = Image::import(&bytes, &source).expect("the image reads");
    assert!(read.export(&source) == bytes, "a second write differs");
    assert!(read.initial == image.initial, "the initial memory differs");
    (image, read, bytes)
}

/// A schedule of two tasks, a block, records with arrays and strings, and a standard timer.
const SCHEDULED: &str = "TYPE Cell : STRUCT n : DINT; label : STRING[16]; marks : ARRAY[0..3] OF INT; END_STRUCT; END_TYPE
FUNCTION_BLOCK Counter VAR_INPUT go : BOOL; END_VAR VAR_OUTPUT n : DINT; END_VAR VAR was : BOOL; END_VAR
  IF go AND NOT was THEN n := n + 1; END_IF; was := go; END_FUNCTION_BLOCK
PROGRAM Watch VAR_EXTERNAL count : INT; END_VAR VAR_OUTPUT seen : INT; END_VAR
  VAR c : Counter; cells : ARRAY[0..4] OF Cell; END_VAR
  c(go := count MOD 2 = 0); seen := count; cells[1].n := c.n; cells[2].label := 'seen';
  cells[3].marks[2] := 7; END_PROGRAM
VAR count : INT; pulse : TON; END_VAR pulse(IN := TRUE, PT := T#1s); count := count + 1;
CONFIGURATION Line RESOURCE Res0 ON PLC
TASK Fast(INTERVAL := T#10ms, PRIORITY := 0); TASK Slow(INTERVAL := T#20ms, PRIORITY := 1);
PROGRAM Main WITH Fast; PROGRAM Watcher WITH Slow : Watch;
END_RESOURCE END_CONFIGURATION";

/// A generic function, which the compiler expands before it compiles the program.
const EXPANDED: &str = "FUNCTION Twice : ANY_NUM VAR_INPUT x : ANY_NUM; END_VAR Twice := x + x; END_FUNCTION
PROGRAM Main VAR a : INT := 3; b : REAL := 1.5; c : INT; d : REAL; END_VAR
  c := Twice(a); d := Twice(b); END_PROGRAM";

#[test]
fn a_scheduled_program_reads_back_as_written() {
    let (image, read, _) = round_trip(SCHEDULED);
    let (a, b) = (image.schedule.unwrap(), read.schedule.unwrap());
    assert_eq!(b.tasks.len(), 2);
    assert_eq!(
        a.instances.iter().map(|i| (i.program, i.base)).collect::<Vec<_>>(),
        b.instances.iter().map(|i| (i.program, i.base)).collect::<Vec<_>>()
    );
    assert!(read.blocks.iter().any(|r| r.fields.iter().any(|f| f.text.is_some())) || {
        read.others.iter().chain([&read.main]).any(|r| r.fields.iter().any(|f| f.capacity > 0))
    });
}

#[test]
fn an_expanded_program_keeps_its_expansion() {
    let (image, read, _) = round_trip(EXPANDED);
    assert!(image.expansion.is_some());
    let (a, b) = (image.expansion.unwrap(), read.expansion.unwrap());
    assert!(a.text == b.text && a.names == b.names && a.edges == b.edges);
    assert_eq!(a.original_offset(40), b.original_offset(40));
}

#[test]
fn a_large_arena_is_written_short_and_read_whole() {
    // 40 MB of memory, mostly zero, with values at both ends
    let text = "VAR big : ARRAY[0..9999999] OF DINT; head : ARRAY[0..7] OF DINT := [1, 2, 3, 4, 5, 6, 7, 8];
        name : STRING[80] := 'a long run of zeros follows'; END_VAR
        big[9999999] := big[0] + head[3];";
    let (image, _, bytes) = round_trip(text);
    assert!(image.initial.len() >= 40_000_000, "{}", image.initial.len());
    assert!(bytes.len() < 1_000_000, "{} bytes", bytes.len());
}

#[test]
fn an_image_for_anything_else_is_refused_by_name() {
    let source = units(SCHEDULED);
    let image = compiled(SCHEDULED);
    let bytes = image.export(&source);
    let refused = |bytes: &[u8], source: &[u16]| Image::import(bytes, source).err().expect("refused");
    assert!(refused(b"not an image", &source).contains("not a program image"));
    let mut later = bytes.clone();
    later[4] = FORMAT + 1;
    assert!(refused(&later, &source).contains("format"));
    let mut other = bytes.clone();
    other[4 + 1 + 4] ^= 1;
    assert!(refused(&other, &source).contains("compiler source"));
    let edited = units(&SCHEDULED.replace("T#1s", "T#2s"));
    assert!(refused(&bytes, &edited).contains("another program text"));
}

#[test]
fn cut_or_changed_bytes_are_refused_without_a_panic() {
    for text in [SCHEDULED, EXPANDED] {
        let source = units(text);
        let mut bytes = compiled(text).export(&source);
        let stride = (bytes.len() / 4000).max(1);
        for len in (0..bytes.len()).filter(|n| *n < 256 || n % stride == 0) {
            assert!(Image::import(&bytes[..len], &source).is_err(), "cut at {len}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(Image::import(&longer, &source).is_err());
        for at in (0..bytes.len()).filter(|n| *n < 256 || n % stride == 0) {
            for flip in [0x01, 0x80, 0xff] {
                bytes[at] ^= flip;
                let read = Image::import(&bytes, &source);
                assert!(read.is_err(), "byte {at} changed by {flip:#x} was read");
                bytes[at] ^= flip;
            }
        }
        assert!(Image::import(&bytes, &source).is_ok());
    }
}

/// With the checksum set right, damage inside the body still reads as an error and never a panic.
#[test]
fn a_damaged_body_under_a_good_checksum_is_still_read_safely() {
    let source = units(SCHEDULED);
    let mut bytes = compiled(SCHEDULED).export(&source);
    let body = 4 + 1 + 4 + super::SOURCE.len() + 4 + 8 + 8;
    let resum = |bytes: &mut Vec<u8>| {
        let total = super::fnv(bytes[body..].iter().copied());
        bytes[body - 8..body].copy_from_slice(&total.to_le_bytes());
    };
    let mut state = 0x2545_f491_u32;
    for _ in 0..3000 {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let at = body + state as usize % (bytes.len() - body);
        let old = bytes[at];
        bytes[at] = (state >> 8) as u8;
        resum(&mut bytes);
        let _ = Image::import(&bytes, &source);
        bytes[at] = old;
    }
    resum(&mut bytes);
    assert!(Image::import(&bytes, &source).is_ok());
}

