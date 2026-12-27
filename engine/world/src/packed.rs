//! A long list of numbers kept in a plan as one string. In a JSON array each number is a whole `Value` (about 40 bytes
//! in the Wasm build, 72 natively), and every placement of a part type carries a copy of its logic's code. Packed, a
//! code word takes 4 bytes of base64 text in one allocation, and a copy is one memcpy.
//!
//! "u32:" then the little-endian bytes of whole numbers from 0 to u32::MAX, or "f64:" then those of any other list.
//! Unpacking gives the numbers the array held, bit for bit.
use serde_json::Value;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

// Each byte's digit, or 64 for a byte that is not one. A table keeps unpacking a large part type fast.
const DIGITS: [u8; 256] = {
    let mut table = [64u8; 256];
    let mut i = 0;
    while i < 64 {
        table[ALPHABET[i] as usize] = i as u8;
        i += 1;
    }
    table
};

/// The packed form of an array of numbers, or None for anything else.
pub(crate) fn pack(values: &[Value]) -> Option<Value> {
    let numbers = values.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>()?;
    let words = numbers
        .iter()
        .all(|&v| v.fract() == 0. && (0. ..=f64::from(u32::MAX)).contains(&v) && !(v == 0. && v.is_sign_negative()));
    let mut bytes = Vec::with_capacity(numbers.len() * if words { 4 } else { 8 });
    for &v in &numbers {
        if words {
            bytes.extend_from_slice(&(v as u32).to_le_bytes());
        } else {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    let mut text = String::with_capacity(4 + bytes.len().div_ceil(3) * 4);
    text.push_str(if words { "u32:" } else { "f64:" });
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (u32::from(b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            text.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    Some(text.into())
}

/// The numbers of a packed list, or None when the text is not one.
pub(crate) fn unpack(text: &str) -> Option<Vec<f64>> {
    let (kind, body) = text.split_at_checked(4)?;
    let width = match kind {
        "u32:" => 4,
        "f64:" => 8,
        _ => return None,
    };
    let mut bytes = Vec::with_capacity(body.len() / 4 * 3 + 2);
    for chunk in body.as_bytes().chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            let digit = DIGITS[usize::from(c)];
            if digit == 64 {
                return None;
            }
            n |= u32::from(digit) << (18 - 6 * i);
        }
        bytes.extend((0..chunk.len() - 1).map(|i| (n >> (16 - 8 * i)) as u8));
    }
    if bytes.len() % width != 0 {
        return None;
    }
    Some(if width == 4 {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f64::from(u32::from_le_bytes(*b)))
            .collect()
    } else {
        bytes.as_chunks::<8>().0.iter().map(|b| f64::from_le_bytes(*b)).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_packed_list_unpacks_to_the_same_numbers() {
        for list in [
            json!([]),
            json!([0]),
            json!([1, 2]),
            json!([0, 7, 4294967295_u64, 21, 3, 0]),
            json!([0.5, -1, 1e300, -0.0, 3]),
            json!([4294967296_u64]),
        ] {
            let values = list.as_array().unwrap();
            let packed = pack(values).unwrap();
            let numbers = unpack(packed.as_str().unwrap()).unwrap();
            let expected: Vec<f64> = values.iter().map(|v| v.as_f64().unwrap()).collect();
            assert_eq!(numbers.len(), expected.len());
            for (a, b) in numbers.iter().zip(&expected) {
                assert_eq!(a.to_bits(), b.to_bits(), "{list}");
            }
        }
        assert!(pack(json!([1, "x"]).as_array().unwrap()).is_none());
        assert!(pack(json!([1, 2, 3]).as_array().unwrap()).unwrap().as_str().unwrap().starts_with("u32:"));
        assert!(pack(json!([-0.0]).as_array().unwrap()).unwrap().as_str().unwrap().starts_with("f64:"));
        assert_eq!(unpack("u32:"), Some(Vec::new()));
        for bad in ["", "u32", "u16:AAAA", "u32:A", "u32:AA==", "u32:AAA", "u32:****"] {
            assert!(unpack(bad).is_none(), "{bad}");
        }
    }
}
