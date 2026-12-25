pub mod gmsf_io;
pub mod gmsu_io;
pub mod lift;
pub mod smf;
pub mod unroll;

pub use gmsf_io::{
    parse_duration, parse_gmsf_bytes, parse_gmsf_bytes_with_max_cols, probe_gms_bytes,
    serialize_gmsf_bytes, serialize_gmsf_project, GMSFData, GMSFProject, ProbeInfo,
};
pub use gmsu_io::{parse_gmsu_bytes, serialize_gmsu_bytes, MAX_EXT1_BYTES};
pub use lift::{extract_base_midi_from_metadata, gmsf_to_gmsu, merge_base_midi_map};
pub use smf::{
    build_mtrk, encode_gmsf_sideband_meta, gmsf_to_midi_bytes, gmsu_to_midi_bytes, meta_event,
    parse_smf_bytes, parse_smf_bytes_with_limits, read_gmsf_sideband_from_smf, read_vlq,
    write_gmsf_sideband_meta, write_smf_bytes, write_vlq, SmfEvent, SmfEventKind, SmfFile,
    SmfTrack, SmfWriteEvent,
};
pub use unroll::{
    build_unrolled_tempo_project, compute_cell_midi_note, compute_unrolled_gmsu_span_sec,
    resolve_project_step_ticks, try_unroll_gmsu_events, unroll_gmsu_events,
    unroll_repeat_grid_columns, unroll_tempo_map, MAX_UNROLL_GRID_COLS, MAX_UNROLL_STEPS,
};
