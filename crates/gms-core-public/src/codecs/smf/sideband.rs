//! `GMSFside` Sequencer-Specific Meta (`0xFF 0x7F`) sideband encoder and decoder.

use crate::codecs::gmsf_io::{parse_gmsf_bytes, serialize_gmsf_bytes, GMSFProject};
use crate::codecs::smf::parser::{parse_smf_bytes_with_limits, SmfEventKind};
use crate::codecs::smf::writer::meta_event;
use crate::error::CodecError;
use crate::registry::GMSF_SIDEBAND_SIG;

/// Encodes a `GMSFside` Sequencer-Specific Meta event (`0xFF 0x7F <vlq> "GMSFside" <gmsf_bytes>`).
pub fn write_gmsf_sideband_meta(gmsf_bytes: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(GMSF_SIDEBAND_SIG.len() + gmsf_bytes.len());
    payload.extend_from_slice(&GMSF_SIDEBAND_SIG);
    payload.extend_from_slice(gmsf_bytes);
    meta_event(0x7F, &payload)
}

/// Encodes a `GMSFProject` into a `GMSFside` Meta event (`0xFF 0x7F ...`).
pub fn encode_gmsf_sideband_meta(gmsf: &GMSFProject) -> Result<Vec<u8>, CodecError> {
    let raw_gmsf = serialize_gmsf_bytes(
        gmsf.bpm,
        gmsf.columns,
        &gmsf.grid,
        gmsf.audio_gear_id,
        &gmsf.metadata,
    )?;
    Ok(write_gmsf_sideband_meta(&raw_gmsf))
}

/// Searches a parsed SMF byte stream for a `GMSFside` (`0xFF 0x7F` `"GMSFside"`) sideband payload
/// and decodes it as a `GMSFProject`.
pub fn read_gmsf_sideband_from_smf(smf_bytes: &[u8]) -> Result<Option<GMSFProject>, CodecError> {
    const SIDEBAND_MAX_TRACKS: usize = 256;
    const SIDEBAND_MAX_EVENTS: usize = 500_000;
    let smf = parse_smf_bytes_with_limits(smf_bytes, SIDEBAND_MAX_TRACKS, SIDEBAND_MAX_EVENTS)?;
    for trk in &smf.tracks {
        for ev in &trk.events {
            if let SmfEventKind::GmsfSideband { data } = &ev.kind {
                let parsed = parse_gmsf_bytes(data)?;
                return Ok(Some(parsed));
            }
        }
    }
    Ok(None)
}
