//! Standard MIDI Format 1 chunk writer (`MThd`, `MTrk`, Meta events).

use serde::{Deserialize, Serialize};

use crate::codecs::smf::vlq::push_vlq;

/// A raw MIDI event queued for Format 1 `MTrk` writing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SmfWriteEvent {
    pub tick: u32,
    pub prio: i32,
    pub bytes: Vec<u8>,
}

/// Encodes a MIDI Meta event (`0xFF <mtype> <vlq(len)> <payload>`).
pub fn meta_event(mtype: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + 4 + payload.len());
    out.push(0xFF);
    out.push(mtype & 0x7F);
    push_vlq(&mut out, payload.len() as u32);
    out.extend_from_slice(payload);
    out
}

/// Writes an `MThd` Format 1 header directly into `out`.
pub(crate) fn write_mthd_into(out: &mut Vec<u8>, ppqn: u16, num_tracks: u16) {
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // Format 1
    out.extend_from_slice(&num_tracks.to_be_bytes());
    out.extend_from_slice(&ppqn.clamp(1, 0x7FFF).to_be_bytes());
}

/// Writes a single `MTrk` chunk directly into `out` and back-patches the 4-byte chunk length,
/// sorting an index buffer instead of cloning events.
pub(crate) fn write_mtrk_slices_into<T, FKey, FBytes>(
    out: &mut Vec<u8>,
    events: &[T],
    key_fn: FKey,
    bytes_fn: FBytes,
) where
    FKey: Fn(&T) -> (u32, i32),
    FBytes: Fn(&T) -> &[u8],
{
    let mut indices: Vec<usize> = (0..events.len()).collect();
    indices.sort_by_key(|&i| key_fn(&events[i]));

    out.extend_from_slice(b"MTrk");
    let len_pos = out.len();
    out.extend_from_slice(&[0u8; 4]);
    let body_start = out.len();

    const MAX_VLQ: u32 = 0x0FFF_FFFF;
    let mut last_t = 0u32;
    for idx in indices {
        let ev = &events[idx];
        let tick = key_fn(ev).0;
        let mut dt = tick.saturating_sub(last_t);
        last_t = tick;
        while dt > MAX_VLQ {
            push_vlq(out, MAX_VLQ);
            // Emit a zero-length Text Meta no-op to carry excess delta ticks without clamping.
            out.extend_from_slice(&[0xFF, 0x01, 0x00]);
            dt -= MAX_VLQ;
        }
        push_vlq(out, dt);
        out.extend_from_slice(bytes_fn(ev));
    }
    push_vlq(out, 0);
    out.extend_from_slice(&[0xFF, 0x2F, 0x00]);

    let body_len = (out.len() - body_start) as u32;
    out[len_pos..len_pos + 4].copy_from_slice(&body_len.to_be_bytes());
}

/// Builds a single `MTrk` chunk from `(tick, prio, bytes)` events, appending `00 FF 2F 00`.
pub fn build_mtrk(events: &[SmfWriteEvent]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(8 + events.len() * 6 + 4);
    write_mtrk_slices_into(
        &mut chunk,
        events,
        |e| (e.tick, e.prio),
        |e| e.bytes.as_slice(),
    );
    chunk
}

/// Basic Standard MIDI Format 1 writer: wraps `MTrk` track event lists with an `MThd` header.
pub fn write_smf_bytes(ppqn: u16, tracks: &[Vec<SmfWriteEvent>]) -> Vec<u8> {
    let est_events: usize = tracks.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(14 + tracks.len() * 12 + est_events * 6);
    write_mthd_into(&mut out, ppqn, tracks.len() as u16);
    for evs in tracks {
        write_mtrk_slices_into(&mut out, evs, |e| (e.tick, e.prio), |e| e.bytes.as_slice());
    }
    out
}
