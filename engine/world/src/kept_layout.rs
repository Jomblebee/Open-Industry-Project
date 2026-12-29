//! The layout of the last run's scene. The next run of the same scene reads it again instead of
//! building it.
use flate2::{Compression, bufread::DeflateDecoder, write::DeflateEncoder};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::io::{self, BufReader, BufWriter, Read, Write};

/// Held compressed, since the plain JSON of a large site takes over 100 MB. It is written and read in
/// pieces of JSON, so the whole text is never in memory, which a wasm memory would keep reserved.
/// A piece is read from a slice, which serde_json does about ten times as fast as from a stream.
/// It reads back to an equal value: `float_roundtrip` and `preserve_order` are on.
#[derive(Default)]
pub(crate) struct KeptLayout {
    kept: Option<(String, Vec<u8>)>,
}

impl KeptLayout {
    /// Keeps `layout` in place of the last one. `key` names everything the layout was built from.
    pub(crate) fn keep(&mut self, key: &str, layout: &Value) -> Result<(), String> {
        self.clear();
        self.kept = Some((key.to_owned(), pack(layout).map_err(|e| e.to_string())?));
        Ok(())
    }

    /// The layout kept for `key`. One kept for another key is dropped, since a new layout is built
    /// next.
    pub(crate) fn read(&mut self, key: &str) -> Result<Option<Value>, String> {
        match &self.kept {
            Some((kept, packed)) if kept == key => {
                unpack(packed).map(Some).map_err(|e| e.to_string())
            }
            _ => {
                self.clear();
                Ok(None)
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.kept = None;
    }
}

/// Names what a layout is built from: the request's scene and rate, and the signals a controller or
/// an external driver writes. A guided layout depends on those.
pub(crate) fn key<'a>(request: &Value, outputs: impl Iterator<Item = &'a String>) -> Result<String, String> {
    let mut outputs: Vec<_> = outputs.collect();
    outputs.sort_unstable();
    let mut hash = BufWriter::with_capacity(BUFFER, Sha256::new());
    let built_from = (&request["scene"], &request["hz"], &request["standalone"], outputs);
    serde_json::to_writer(&mut hash, &built_from).map_err(|e| e.to_string())?;
    let hash = hash.into_inner().map_err(|e| e.to_string())?;
    Ok(format!("{:x}", hash.finalize()))
}

/// Objects are split into their members down to this depth. What is below is one piece.
const DEPTH: usize = 3;
/// The most array items in one piece.
const ITEMS: usize = 64;
const BUFFER: usize = 64 << 10;

const OBJECT: u8 = 0;
const ARRAY: u8 = 1;
const PIECE: u8 = 2;

fn pack(value: &Value) -> io::Result<Vec<u8>> {
    let packed = DeflateEncoder::new(Vec::new(), Compression::fast());
    let mut out = BufWriter::with_capacity(BUFFER, packed);
    write(&mut out, value, 0, &mut Vec::new())?;
    out.into_inner()?.finish()
}

fn write(out: &mut impl Write, value: &Value, depth: usize, text: &mut Vec<u8>) -> io::Result<()> {
    match value {
        Value::Object(members) if depth < DEPTH => {
            out.write_all(&[OBJECT])?;
            write_size(out, members.len())?;
            for (name, member) in members {
                write_size(out, name.len())?;
                out.write_all(name.as_bytes())?;
                write(out, member, depth + 1, text)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            out.write_all(&[ARRAY])?;
            write_size(out, items.len())?;
            for piece in items.chunks(ITEMS) {
                write_piece(out, piece, text)?;
            }
            Ok(())
        }
        _ => {
            out.write_all(&[PIECE])?;
            write_piece(out, value, text)
        }
    }
}

fn write_piece<T: serde::Serialize + ?Sized>(
    out: &mut impl Write,
    piece: &T,
    text: &mut Vec<u8>,
) -> io::Result<()> {
    text.clear();
    serde_json::to_writer(&mut *text, piece)?;
    write_size(out, text.len())?;
    out.write_all(text)
}

fn write_size(out: &mut impl Write, size: usize) -> io::Result<()> {
    let size = u32::try_from(size).map_err(io::Error::other)?;
    out.write_all(&size.to_le_bytes())
}

fn unpack(packed: &[u8]) -> io::Result<Value> {
    let mut input = BufReader::with_capacity(BUFFER, DeflateDecoder::new(packed));
    read(&mut input, &mut Vec::new())
}

fn read(input: &mut impl Read, text: &mut Vec<u8>) -> io::Result<Value> {
    let mut kind = [0];
    input.read_exact(&mut kind)?;
    match kind[0] {
        OBJECT => {
            let size = read_size(input)?;
            let mut members = Map::with_capacity(size);
            for _ in 0..size {
                read_text(input, text)?;
                let name = std::str::from_utf8(text)
                    .map_err(io::Error::other)?
                    .to_owned();
                members.insert(name, read(input, text)?);
            }
            Ok(Value::Object(members))
        }
        ARRAY => {
            let size = read_size(input)?;
            let mut items = Vec::with_capacity(size);
            while items.len() < size {
                read_text(input, text)?;
                items.append(&mut serde_json::from_slice::<Vec<Value>>(text)?);
            }
            Ok(Value::Array(items))
        }
        _ => {
            read_text(input, text)?;
            Ok(serde_json::from_slice(text)?)
        }
    }
}

fn read_text(input: &mut impl Read, text: &mut Vec<u8>) -> io::Result<()> {
    text.resize(read_size(input)?, 0);
    input.read_exact(text)
}

fn read_size(input: &mut impl Read) -> io::Result<usize> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    Ok(u32::from_le_bytes(size) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_kept_layout_reads_back_equal_for_its_own_key_only() {
        // Values whose text is easy to get wrong: a negative zero, a whole float, the ends of the
        // float range, a large integer, and keys out of alphabetical order.
        let layout = json!({"z": [-0.0, 1.0, 0.1 + 0.2, f64::MIN_POSITIVE, f64::MAX, 5e-324],
            "empty": [[], {}, ""], "long": (0..200).map(|i| json!({"i": i, "at": [i, 0.5]})).collect::<Vec<_>>(),
            "deep": {"b": {"a": {"z": {"y": [1, {"x": 2.0}]}, "c": {}}, "edge": vec![7; ITEMS]}},
            "a": {"n": u64::MAX, "i": i64::MIN, "one": 1, "text": "é\"\\\n", "none": null}});
        let mut kept = KeptLayout::default();
        assert_eq!(kept.read("scene 1").unwrap(), None);
        kept.keep("scene 1", &layout).unwrap();
        for _ in 0..2 {
            let read = kept.read("scene 1").unwrap().unwrap();
            assert_eq!(read, layout);
            assert_eq!(read.to_string(), layout.to_string());
            assert!(read["z"][0].as_f64().unwrap().is_sign_negative());
            assert!(read["z"][1].is_f64() && read["a"]["one"].is_u64());
        }
        assert_eq!(kept.read("scene 2").unwrap(), None);
        assert_eq!(kept.read("scene 1").unwrap(), None);
        kept.keep("scene 1", &layout).unwrap();
        kept.keep("scene 2", &json!({"b": 2})).unwrap();
        assert_eq!(kept.read("scene 2").unwrap(), Some(json!({"b": 2})));
        kept.clear();
        assert_eq!(kept.read("scene 2").unwrap(), None);
    }

    #[test]
    fn a_key_names_all_a_layout_is_built_from_and_nothing_else() {
        let request = json!({"type":"compile", "scene":{"parts":[1, 2]}, "hz":100, "commands":[1], "ports":{"a":1}});
        let of = |request: &Value, outputs: &[&str]| {
            let outputs: Vec<String> = outputs.iter().map(|&s| s.to_owned()).collect();
            key(request, outputs.iter()).unwrap()
        };
        let base = of(&request, &["A", "B"]);
        assert_eq!(of(&request, &["B", "A"]), base);
        assert_ne!(of(&request, &["A"]), base);
        let with = |name: &str, value: Value| {
            let mut other = request.clone();
            other[name] = value;
            of(&other, &["A", "B"])
        };
        // The program is attached to the layout after it is read.
        assert_eq!(with("commands", json!([])), base);
        assert_eq!(with("ports", json!(null)), base);
        assert_ne!(with("scene", json!({"parts":[2, 1]})), base);
        assert_ne!(with("hz", json!(60)), base);
        assert_ne!(with("standalone", json!(true)), base);
    }
}
