//! Standard MIDI Variable-Length Quantity (VLQ) codec.

use crate::error::CodecError;

/// Reads a Standard MIDI Variable-Length Quantity (capped at 4 bytes).
/// Returns `(value, bytes_consumed)`.
pub fn read_vlq(data: &[u8], offset: usize) -> (u32, usize) {
    if offset >= data.len() {
        return (0, 0);
    }
    let mut val = 0u32;
    let mut length = 0usize;
    while offset + length < data.len() {
        let b = data[offset + length];
        val = (val << 7) | (b & 0x7F) as u32;
        length += 1;
        if (b & 0x80) == 0 || length >= 4 {
            break;
        }
    }
    if length == 0 {
        (0, 0)
    } else {
        (val, length)
    }
}

pub(crate) fn read_vlq_checked(data: &[u8], offset: usize) -> Result<(u32, usize), CodecError> {
    if offset >= data.len() {
        return Err(CodecError::Truncated(
            "Unexpected EOF reading MIDI VLQ.".to_string(),
        ));
    }
    let mut val = 0u32;
    let mut length = 0usize;
    let mut terminated = false;
    while let Some(&b) = offset.checked_add(length).and_then(|idx| data.get(idx)) {
        val = (val << 7) | (b & 0x7F) as u32;
        length += 1;
        if (b & 0x80) == 0 {
            terminated = true;
            break;
        }
        if length >= 4 {
            return Err(CodecError::InvalidData(
                "Non-standard MIDI VLQ exceeds 4 bytes.".to_string(),
            ));
        }
    }
    if length == 0 || !terminated {
        return Err(CodecError::Truncated(
            "Truncated MIDI VLQ in track stream.".to_string(),
        ));
    }
    Ok((val, length))
}

/// Appends a 1..4 byte MIDI Variable-Length Quantity directly to `out` using a stack buffer.
#[inline]
pub fn push_vlq(out: &mut Vec<u8>, val: u32) {
    let mut v = val.min(0x0FFF_FFFF);
    let mut buf = [0u8; 4];
    let mut i = 3usize;
    buf[i] = (v & 0x7F) as u8;
    v >>= 7;
    while v > 0 {
        i -= 1;
        buf[i] = ((v & 0x7F) as u8) | 0x80;
        v >>= 7;
    }
    out.extend_from_slice(&buf[i..]);
}

/// Encodes an integer into a 1..4 byte MIDI Variable-Length Quantity.
pub fn write_vlq(val: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    push_vlq(&mut out, val);
    out
}
