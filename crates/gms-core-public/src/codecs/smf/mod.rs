//! Standard MIDI File (SMF) VLQ, MThd/MTrk parser, Format 1 writer, `GMSFside` sideband codec,
//! and GMSF/GMSU -> MIDI Format 1 exporters.
//! Exact port of `gms_studio/codecs/smf.py` and SMF/sideband export paths in `converters.py`.

pub mod export;
pub mod parser;
pub mod sideband;
pub mod vlq;
pub mod writer;

pub use export::{gmsf_to_midi_bytes, gmsu_to_midi_bytes, MAX_EXPORT_NOTE_SPANS};
pub use parser::{
    parse_smf_bytes, parse_smf_bytes_with_limits, SmfEvent, SmfEventKind, SmfFile, SmfTrack,
};
pub use sideband::{
    encode_gmsf_sideband_meta, read_gmsf_sideband_from_smf, write_gmsf_sideband_meta,
};
pub use vlq::{push_vlq, read_vlq, write_vlq};
pub use writer::{build_mtrk, meta_event, write_smf_bytes, SmfWriteEvent};
