use std::borrow::Cow;
use std::io::{Cursor, Read};

use gms_core_public::registry::{
    default_base_midi_for_key, note_id_to_instrument_key, GT_REGISTRY, STAFF_ROWS,
};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::error::AudioError;
use crate::riff::{
    decode_riff_wav_bytes, linear_resample_interp, MAX_SAMPLE_FRAMES, SAMPLE_PREFIX_BY_KEY,
};
pub use crate::synth::{fallback_base_midi_by_key, synthesize_fallback};

/// Maximum number of entries allowed in a sample bank ZIP archive.
pub const MAX_ZIP_ENTRIES: usize = 2048;
/// Maximum decompressed size of a single sample bank ZIP entry (16 MiB).
pub const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum cumulative decompressed bytes read across a sample bank ZIP archive (128 MiB).
pub const MAX_ZIP_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum raw byte size of an input sample bank ZIP archive (128 MiB).
pub const MAX_ZIP_RAW_BYTES: usize = MAX_ZIP_TOTAL_BYTES as usize;
/// Maximum cumulative decoded mono `f32` frames across a loaded sample bank (~128 MiB).
pub const MAX_BANK_DECODED_FRAMES: usize = 32_000_000;
/// Maximum valid semitone index accepted in sample bank filenames (`0..=25`).
pub const MAX_SAMPLE_SEMI_INDEX: i32 = 25;

/// Minimum length of a ZIP End of Central Directory (EOCD) record.
const ZIP_EOCD_MIN_LEN: usize = 22;
/// Fixed length of a ZIP Central Directory File Header (CDFH) record.
const ZIP_CDFH_FIXED_LEN: usize = 46;
/// Fixed length of a ZIP64 End of Central Directory Locator record.
const ZIP64_EOCD_LOCATOR_LEN: usize = 20;
/// Maximum tail window to search for a ZIP EOCD record (`22 + u16::MAX`).
const ZIP_EOCD_MAX_SEARCH: usize = ZIP_EOCD_MIN_LEN + u16::MAX as usize;

/// Computes standard IEEE 802.3 CRC-32 (used for ZIP Unicode Path/Comment extra fields).
fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Validates CDFH `extra_field` TLV records to match `zip` 2.6.1's `parse_extra_field`
/// semantics while rejecting ZIP64 (`0x0001`) and AES (`0x9901`) records outright.
fn validate_cdfh_extra_field(
    extra: &[u8],
    raw_fname: &[u8],
    raw_comment: &[u8],
) -> Result<(), AudioError> {
    let mut current_fname = raw_fname;
    let mut current_comment = raw_comment;
    let mut offset = 0usize;

    // `zip` 2.6.1 swallows `ZipError::Io` when fewer than 4 trailing bytes remain.
    while offset + 4 <= extra.len() {
        let tag = u16::from_le_bytes([extra[offset], extra[offset + 1]]);
        let field_len = u16::from_le_bytes([extra[offset + 2], extra[offset + 3]]) as usize;
        let data_start = offset + 4;

        match tag {
            0x0001 => {
                return Err(AudioError::ZipError(
                    "ZIP64 extra fields in sample bank archives are not supported".to_string(),
                ));
            }
            0x9901 => {
                return Err(AudioError::ZipError(
                    "AES extra fields in sample bank archives are not supported".to_string(),
                ));
            }
            _ => {}
        }

        let Some(data_end) = data_start.checked_add(field_len) else {
            return Err(AudioError::ZipError(
                "ZIP extra field length overflow".to_string(),
            ));
        };
        if data_end > extra.len() {
            return Err(AudioError::ZipError(
                "ZIP extra field record is truncated".to_string(),
            ));
        }
        let data = &extra[data_start..data_end];

        match tag {
            0x000a => {
                // NTFS extra field
                if field_len != 32
                    || u16::from_le_bytes([data[4], data[5]]) != 0x0001
                    || u16::from_le_bytes([data[6], data[7]]) != 24
                {
                    return Err(AudioError::ZipError(
                        "Malformed NTFS extra field in ZIP central directory".to_string(),
                    ));
                }
            }
            0x5455 => {
                // Extended Timestamp extra field
                if field_len < 1 {
                    return Err(AudioError::ZipError(
                        "Malformed Extended Timestamp extra field in ZIP central directory"
                            .to_string(),
                    ));
                }
                let flags = data[0];
                if (flags & 0b1111_1000) != 0
                    || (field_len != 5 && field_len as u32 != 1 + 4 * flags.count_ones())
                {
                    return Err(AudioError::ZipError(
                        "Malformed Extended Timestamp extra field in ZIP central directory"
                            .to_string(),
                    ));
                }
            }
            0x7075 => {
                // Info-ZIP Unicode Path extra field
                if field_len < 5
                    || data[0] != 1
                    || std::str::from_utf8(&data[5..]).is_err()
                    || u32::from_le_bytes([data[1], data[2], data[3], data[4]])
                        != crc32_ieee(current_fname)
                {
                    return Err(AudioError::ZipError(
                        "Malformed Unicode Path extra field in ZIP central directory".to_string(),
                    ));
                }
                current_fname = &data[5..];
            }
            0x6375 => {
                // Info-ZIP Unicode Comment extra field.
                // Reject non-ASCII raw comments because `zip` 2.6.1 checks CRC-32 against
                // the decoded UTF-8 `file.file_comment.as_bytes()`, whereas for ASCII raw,
                // CP437, and UTF-8 bytes are identical.
                if !raw_comment.is_ascii() {
                    return Err(AudioError::ZipError(
                        "Non-ASCII comment with Unicode Comment extra field in ZIP central directory"
                            .to_string(),
                    ));
                }
                if field_len < 5
                    || data[0] != 1
                    || std::str::from_utf8(&data[5..]).is_err()
                    || u32::from_le_bytes([data[1], data[2], data[3], data[4]])
                        != crc32_ieee(current_comment)
                {
                    return Err(AudioError::ZipError(
                        "Malformed Unicode Comment extra field in ZIP central directory"
                            .to_string(),
                    ));
                }
                current_comment = &data[5..];
            }
            _ => {}
        }

        offset = data_end;
    }

    Ok(())
}

/// Pre-validates that `zip_bytes` contains a well-formed trailing EOCD record
/// (`PK\x05\x06`) within the final 65,557 bytes and a complete, valid central directory,
/// preventing `zip` EOCD backtracking DoS and parser-differential bypasses without
/// false-rejecting archives whose compressed data contains raw `PK\x05\x06` bytes.
fn validate_zip_eocd(zip_bytes: &[u8]) -> Result<(), AudioError> {
    let len = zip_bytes.len();
    if len < ZIP_EOCD_MIN_LEN {
        return Err(AudioError::ZipError(
            "ZIP archive is too short to contain an EOCD record".to_string(),
        ));
    }

    let search_start = len.saturating_sub(ZIP_EOCD_MAX_SEARCH);
    let last_possible = len - ZIP_EOCD_MIN_LEN;

    let mut last_err: Option<AudioError> = None;
    for pos in (search_start..=last_possible).rev() {
        if &zip_bytes[pos..pos + 4] != b"PK\x05\x06" {
            continue;
        }

        let comment_len = u16::from_le_bytes([zip_bytes[pos + 20], zip_bytes[pos + 21]]) as usize;
        let remaining = len - (pos + ZIP_EOCD_MIN_LEN);
        if comment_len != remaining {
            last_err.get_or_insert_with(|| {
                AudioError::ZipError(format!(
                    "ZIP EOCD comment length {comment_len} does not match trailing bytes {remaining}"
                ))
            });
            continue;
        }

        if zip_bytes[pos + 4..].windows(4).any(|w| w == b"PK\x05\x06") {
            return Err(AudioError::ZipError(
                "ZIP EOCD comment must not contain an embedded EOCD signature".to_string(),
            ));
        }

        let disk_num = u16::from_le_bytes([zip_bytes[pos + 4], zip_bytes[pos + 5]]);
        let cd_disk = u16::from_le_bytes([zip_bytes[pos + 6], zip_bytes[pos + 7]]);
        let disk_entries = u16::from_le_bytes([zip_bytes[pos + 8], zip_bytes[pos + 9]]);
        let total_entries = u16::from_le_bytes([zip_bytes[pos + 10], zip_bytes[pos + 11]]);
        let cd_size = u32::from_le_bytes([
            zip_bytes[pos + 12],
            zip_bytes[pos + 13],
            zip_bytes[pos + 14],
            zip_bytes[pos + 15],
        ]);
        let cd_offset = u32::from_le_bytes([
            zip_bytes[pos + 16],
            zip_bytes[pos + 17],
            zip_bytes[pos + 18],
            zip_bytes[pos + 19],
        ]);

        if disk_num != 0 || cd_disk != 0 || disk_entries != total_entries {
            return Err(AudioError::ZipError(
                "Multi-disk ZIP archives are not supported".to_string(),
            ));
        }
        if total_entries == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
            return Err(AudioError::ZipError(
                "ZIP64 sample bank archives are not supported".to_string(),
            ));
        }
        if (total_entries as usize) > MAX_ZIP_ENTRIES {
            return Err(AudioError::ZipError(format!(
                "ZIP archive declares {total_entries} entries, exceeding maximum {MAX_ZIP_ENTRIES}"
            )));
        }

        let cd_start = cd_offset as usize;
        let cd_len = cd_size as usize;
        let Some(cd_end) = cd_start.checked_add(cd_len) else {
            return Err(AudioError::ZipError(
                "ZIP central directory offset + size overflow".to_string(),
            ));
        };
        if cd_end > pos {
            return Err(AudioError::ZipError(
                "ZIP central directory extends past EOCD record".to_string(),
            ));
        }

        if pos.saturating_sub(cd_end) >= ZIP64_EOCD_LOCATOR_LEN
            && &zip_bytes[pos - ZIP64_EOCD_LOCATOR_LEN..pos - ZIP64_EOCD_LOCATOR_LEN + 4]
                == b"PK\x06\x07"
        {
            return Err(AudioError::ZipError(
                "ZIP64 sample bank archives are not supported".to_string(),
            ));
        }

        let mut cursor = cd_start;
        for _ in 0..total_entries {
            if !cursor
                .checked_add(ZIP_CDFH_FIXED_LEN)
                .is_some_and(|end| end <= cd_end)
            {
                return Err(AudioError::ZipError(
                    "ZIP central directory header is truncated".to_string(),
                ));
            }
            if &zip_bytes[cursor..cursor + 4] != b"PK\x01\x02" {
                return Err(AudioError::ZipError(
                    "ZIP central directory does not start with a valid header signature"
                        .to_string(),
                ));
            }

            let compression_method =
                u16::from_le_bytes([zip_bytes[cursor + 10], zip_bytes[cursor + 11]]);
            if compression_method == 99 {
                return Err(AudioError::ZipError(
                    "AES-encrypted sample bank archives are not supported".to_string(),
                ));
            }

            let comp_size = u32::from_le_bytes([
                zip_bytes[cursor + 20],
                zip_bytes[cursor + 21],
                zip_bytes[cursor + 22],
                zip_bytes[cursor + 23],
            ]);
            let uncomp_size = u32::from_le_bytes([
                zip_bytes[cursor + 24],
                zip_bytes[cursor + 25],
                zip_bytes[cursor + 26],
                zip_bytes[cursor + 27],
            ]);
            let fname_len =
                u16::from_le_bytes([zip_bytes[cursor + 28], zip_bytes[cursor + 29]]) as usize;
            let extra_len =
                u16::from_le_bytes([zip_bytes[cursor + 30], zip_bytes[cursor + 31]]) as usize;
            let entry_comment_len =
                u16::from_le_bytes([zip_bytes[cursor + 32], zip_bytes[cursor + 33]]) as usize;
            let disk_start = u16::from_le_bytes([zip_bytes[cursor + 34], zip_bytes[cursor + 35]]);
            let local_header_offset = u32::from_le_bytes([
                zip_bytes[cursor + 42],
                zip_bytes[cursor + 43],
                zip_bytes[cursor + 44],
                zip_bytes[cursor + 45],
            ]);

            if comp_size == u32::MAX
                || uncomp_size == u32::MAX
                || local_header_offset == u32::MAX
                || disk_start == u16::MAX
            {
                return Err(AudioError::ZipError(
                    "ZIP64 sample bank archives are not supported".to_string(),
                ));
            }
            if disk_start != 0 {
                return Err(AudioError::ZipError(
                    "Multi-disk ZIP archives are not supported".to_string(),
                ));
            }
            if (local_header_offset as usize) >= cd_start {
                return Err(AudioError::ZipError(
                    "ZIP local file entry offset must precede central directory".to_string(),
                ));
            }

            let Some(fname_start) = cursor.checked_add(ZIP_CDFH_FIXED_LEN) else {
                return Err(AudioError::ZipError(
                    "ZIP central directory entry length overflow".to_string(),
                ));
            };
            let Some(extra_start) = fname_start.checked_add(fname_len) else {
                return Err(AudioError::ZipError(
                    "ZIP central directory entry length overflow".to_string(),
                ));
            };
            let Some(extra_end) = extra_start.checked_add(extra_len) else {
                return Err(AudioError::ZipError(
                    "ZIP central directory entry length overflow".to_string(),
                ));
            };
            let Some(next_cursor) = extra_end.checked_add(entry_comment_len) else {
                return Err(AudioError::ZipError(
                    "ZIP central directory entry length overflow".to_string(),
                ));
            };
            if next_cursor > cd_end {
                return Err(AudioError::ZipError(
                    "ZIP central directory entry extends past central directory".to_string(),
                ));
            }

            validate_cdfh_extra_field(
                &zip_bytes[extra_start..extra_end],
                &zip_bytes[fname_start..extra_start],
                &zip_bytes[extra_end..next_cursor],
            )?;
            cursor = next_cursor;
        }

        if cursor != cd_end {
            return Err(AudioError::ZipError(
                "ZIP central directory size does not match parsed entries".to_string(),
            ));
        }

        return Ok(());
    }

    Err(last_err.unwrap_or_else(|| {
        AudioError::ZipError("ZIP archive missing trailing EOCD record".to_string())
    }))
}

/// Computes lowercase hex SHA-256 of arbitrary bytes (e.g. `notes.zip` for IndexedDB cache keying).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Builds a deterministic cache key `(zip_sha256, target_sr)` for IndexedDB / persistent sample caches.
pub fn format_bank_cache_key(zip_sha256: &str, target_sr: u32) -> String {
    format!("{zip_sha256}:{target_sr}")
}

/// Computes SHA-256 + sample-rate cache key directly from raw `notes.zip` bytes.
pub fn zip_cache_key(zip_bytes: &[u8], target_sr: u32) -> String {
    format_bank_cache_key(&sha256_hex(zip_bytes), target_sr)
}

/// Parses a ZIP member name like `"notes/spanish_guitar_12.wav"` into `("guitar", 12)`.
pub fn parse_sample_filename(member_name: &str) -> Option<(&'static str, i32)> {
    let base = member_name.rsplit(['/', '\\']).next()?;
    let stem = base.strip_suffix(".wav")?;
    let (lhs, idx_str) = stem.rsplit_once('_')?;
    if idx_str.is_empty() || idx_str.len() > 2 || !idx_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let semi_idx: i32 = idx_str.parse().ok()?;
    if !(0..=MAX_SAMPLE_SEMI_INDEX).contains(&semi_idx) {
        return None;
    }
    SAMPLE_PREFIX_BY_KEY
        .iter()
        .filter(|&&(ikey, prefix)| ikey != "other" && (lhs == prefix || lhs.ends_with(prefix)))
        .max_by_key(|&&(_, prefix)| prefix.len())
        .map(|&(ikey, _)| (ikey, semi_idx))
}

/// Normalizes an instrument key to a static `&'static str` (`"other"` or unknown -> `"piano"`).
pub fn normalize_sample_key(inst_key: &str) -> &'static str {
    match inst_key {
        "piano" => "piano",
        "bass" => "bass",
        "drum" => "drum",
        "sax" => "sax",
        "flute" => "flute",
        "guitar" => "guitar",
        "violin" => "violin",
        "lyre" => "lyre",
        "eguitar" => "eguitar",
        "trumpet" => "trumpet",
        "spooky" => "spooky",
        "festive" => "festive",
        _ => "piano",
    }
}

/// Default BaseMIDI per instrument key matching `gms_studio.common.registry.DEFAULT_BASE_MIDI_BY_KEY`.
pub fn default_base_midi_by_key(ikey: &str) -> i32 {
    default_base_midi_for_key(ikey)
}

const NUM_SAMPLE_INSTRUMENTS: usize = 12;
const FAST_SEMI_SLOTS: usize = 26;

const SAMPLE_INSTRUMENT_KEYS: [&str; NUM_SAMPLE_INSTRUMENTS] = [
    "piano", "bass", "drum", "sax", "flute", "guitar", "violin", "lyre", "eguitar", "trumpet",
    "spooky", "festive",
];

#[inline]
fn sample_key_index(inst_key: &str) -> usize {
    match inst_key {
        "piano" => 0,
        "bass" => 1,
        "drum" => 2,
        "sax" => 3,
        "flute" => 4,
        "guitar" => 5,
        "violin" => 6,
        "lyre" => 7,
        "eguitar" => 8,
        "trumpet" => 9,
        "spooky" => 10,
        "festive" => 11,
        _ => 0,
    }
}

fn insert_indexed_sample(
    by_inst: &mut [Vec<(i32, Vec<f32>)>; NUM_SAMPLE_INSTRUMENTS],
    fast_idx: &mut [[Option<u16>; FAST_SEMI_SLOTS]; NUM_SAMPLE_INSTRUMENTS],
    sample_count: &mut usize,
    inst_idx: usize,
    semi: i32,
    waveform: Vec<f32>,
) {
    let bucket = &mut by_inst[inst_idx];
    if (0..FAST_SEMI_SLOTS as i32).contains(&semi) {
        let s_idx = semi as usize;
        if let Some(pos) = fast_idx[inst_idx][s_idx] {
            bucket[pos as usize].1 = waveform;
            return;
        }
        let pos = bucket.len();
        bucket.push((semi, waveform));
        if pos <= u16::MAX as usize {
            fast_idx[inst_idx][s_idx] = Some(pos as u16);
        }
        *sample_count += 1;
    } else if let Some((_, existing)) = bucket.iter_mut().find(|(s, _)| *s == semi) {
        *existing = waveform;
    } else {
        bucket.push((semi, waveform));
        *sample_count += 1;
    }
}

/// Sample bank storing decoded mono `f32` instrument waveforms keyed by `(inst_key, semi_idx)`.
///
/// Mirrors `GrowtopiaAudioEngine`'s sample loading, nearest-semitone pitch-shifting, and
/// procedural fallback synthesis (`_synthesize_fallback`).
#[derive(Debug, Clone)]
pub struct SampleBank {
    sample_rate: u32,
    by_inst: [Vec<(i32, Vec<f32>)>; NUM_SAMPLE_INSTRUMENTS],
    fast_idx: [[Option<u16>; FAST_SEMI_SLOTS]; NUM_SAMPLE_INSTRUMENTS],
    sample_count: usize,
    loaded_source: String,
    zip_sha256: Option<String>,
}

impl SampleBank {
    /// Creates an empty `SampleBank` that uses procedural fallback synthesis at `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            by_inst: std::array::from_fn(|_| Vec::new()),
            fast_idx: [[None; FAST_SEMI_SLOTS]; NUM_SAMPLE_INSTRUMENTS],
            sample_count: 0,
            loaded_source: "Procedural Synth Fallback (No sample bank loaded)".to_string(),
            zip_sha256: None,
        }
    }

    /// Loads and decodes all matching `<prefix>_<0..25>.wav` entries from in-memory `notes.zip` bytes.
    pub fn from_zip_bytes(zip_bytes: &[u8], target_sr: u32) -> Result<Self, AudioError> {
        let mut bank = Self::new(target_sr);
        bank.load_zip_bytes(zip_bytes)?;
        Ok(bank)
    }

    /// Replaces this bank's samples with decoded WAVs from in-memory `notes.zip` bytes.
    /// Returns the number of decoded samples loaded.
    pub fn load_zip_bytes(&mut self, zip_bytes: &[u8]) -> Result<usize, AudioError> {
        if zip_bytes.len() > MAX_ZIP_RAW_BYTES {
            return Err(AudioError::ZipError(format!(
                "ZIP archive size {} bytes exceeds maximum {MAX_ZIP_RAW_BYTES} bytes",
                zip_bytes.len()
            )));
        }
        validate_zip_eocd(zip_bytes)?;

        let sha = sha256_hex(zip_bytes);
        let reader = Cursor::new(zip_bytes);
        let config = zip::read::Config {
            archive_offset: zip::read::ArchiveOffset::Known(0),
        };
        let mut archive = ZipArchive::with_config(config, reader)
            .map_err(|e| AudioError::ZipError(e.to_string()))?;

        if archive.len() > MAX_ZIP_ENTRIES {
            return Err(AudioError::ZipError(format!(
                "ZIP archive contains {} entries, exceeding maximum {MAX_ZIP_ENTRIES}",
                archive.len()
            )));
        }

        let per_inst_cap = (archive.len() / NUM_SAMPLE_INSTRUMENTS).max(4);
        let mut new_by_inst: [Vec<(i32, Vec<f32>)>; NUM_SAMPLE_INSTRUMENTS] =
            std::array::from_fn(|_| Vec::with_capacity(per_inst_cap));
        let mut new_fast_idx = [[None; FAST_SEMI_SLOTS]; NUM_SAMPLE_INSTRUMENTS];
        let mut loaded = 0usize;
        let mut raw_buf = Vec::new();
        let mut total_bytes_read: u64 = 0;
        let mut total_decoded_frames: usize = 0;

        for idx in 0..archive.len() {
            let file = archive
                .by_index(idx)
                .map_err(|e| AudioError::ZipError(e.to_string()))?;
            if file.is_dir() {
                continue;
            }
            let Some((ikey, semi_idx)) = parse_sample_filename(file.name()) else {
                continue;
            };

            if file.size() > MAX_ZIP_ENTRY_BYTES {
                return Err(AudioError::ZipError(format!(
                    "ZIP entry '{}' declared size {} exceeds limit {MAX_ZIP_ENTRY_BYTES} bytes",
                    file.name(),
                    file.size()
                )));
            }
            let remaining = MAX_ZIP_TOTAL_BYTES.saturating_sub(total_bytes_read);
            if remaining == 0 {
                return Err(AudioError::ZipError(format!(
                    "ZIP cumulative decompressed size exceeds limit {MAX_ZIP_TOTAL_BYTES} bytes"
                )));
            }
            let entry_cap = MAX_ZIP_ENTRY_BYTES.min(remaining);

            raw_buf.clear();
            let mut limited = file.take(entry_cap.saturating_add(1));
            let read_res = limited.read_to_end(&mut raw_buf);
            total_bytes_read = total_bytes_read.saturating_add(raw_buf.len() as u64);
            if (raw_buf.len() as u64) > entry_cap || total_bytes_read > MAX_ZIP_TOTAL_BYTES {
                return Err(AudioError::ZipError(format!(
                    "ZIP decompressed size exceeds per-entry ({MAX_ZIP_ENTRY_BYTES}B) or cumulative ({MAX_ZIP_TOTAL_BYTES}B) limit"
                )));
            }
            if read_res.is_err() {
                continue;
            }

            if let Ok(decoded) = decode_riff_wav_bytes(&raw_buf, self.sample_rate) {
                if decoded.len() > 4 {
                    let next_decoded_frames = total_decoded_frames.saturating_add(decoded.len());
                    if next_decoded_frames > MAX_BANK_DECODED_FRAMES {
                        return Err(AudioError::ZipError(format!(
                            "ZIP decoded audio exceeds maximum {MAX_BANK_DECODED_FRAMES} frames"
                        )));
                    }
                    total_decoded_frames = next_decoded_frames;
                    let inst_idx = sample_key_index(ikey);
                    insert_indexed_sample(
                        &mut new_by_inst,
                        &mut new_fast_idx,
                        &mut loaded,
                        inst_idx,
                        semi_idx,
                        decoded,
                    );
                }
            }
        }

        if loaded == 0 {
            return Err(AudioError::ZipError(
                "No valid WAV samples found in ZIP archive".to_string(),
            ));
        }
        self.zip_sha256 = Some(sha);
        self.by_inst = new_by_inst;
        self.fast_idx = new_fast_idx;
        self.sample_count = loaded;
        self.loaded_source = format!("ZIP ({loaded} WAVs)");
        Ok(loaded)
    }

    /// Inserts or replaces a pre-decoded mono `f32` waveform (e.g. when restoring from IndexedDB).
    pub fn insert_sample(&mut self, inst_key: &str, semi: i32, waveform: Vec<f32>) {
        let inst_idx = sample_key_index(inst_key);
        insert_indexed_sample(
            &mut self.by_inst,
            &mut self.fast_idx,
            &mut self.sample_count,
            inst_idx,
            semi,
            waveform,
        );
        self.loaded_source = format!("Cache ({} WAVs)", self.sample_count);
    }

    /// Target sample rate of all waveforms in this bank.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Number of decoded WAV samples currently loaded.
    pub fn sample_count(&self) -> usize {
        self.sample_count
    }

    /// Human-readable description of the active sample source.
    pub fn loaded_source(&self) -> &str {
        &self.loaded_source
    }

    /// SHA-256 hex digest of the loaded `notes.zip` bytes, if loaded from ZIP.
    pub fn zip_sha256(&self) -> Option<&str> {
        self.zip_sha256.as_deref()
    }

    /// Cache key (`"<sha256>:<sample_rate>"`) if a ZIP was loaded.
    pub fn cache_key(&self) -> Option<String> {
        self.zip_sha256
            .as_deref()
            .map(|sha| format_bank_cache_key(sha, self.sample_rate))
    }

    #[inline]
    fn get_exact_by_idx(&self, inst_idx: usize, semi: i32) -> Option<&[f32]> {
        if (0..FAST_SEMI_SLOTS as i32).contains(&semi) {
            let pos = self.fast_idx[inst_idx][semi as usize]? as usize;
            return Some(self.by_inst[inst_idx][pos].1.as_slice());
        }
        self.by_inst[inst_idx]
            .iter()
            .find(|&&(s, _)| s == semi)
            .map(|(_, v)| v.as_slice())
    }

    /// Direct lookup of an exact loaded sample without pitch-shifting or fallback.
    pub fn get_exact(&self, inst_key: &str, semi: i32) -> Option<&[f32]> {
        let inst_idx = sample_key_index(inst_key);
        self.get_exact_by_idx(inst_idx, semi)
    }

    /// Iterates over all loaded `(inst_key, semi, pcm_f32)` entries (useful for cache serialization).
    pub fn samples_iter(&self) -> impl Iterator<Item = (&'static str, i32, &[f32])> {
        self.by_inst
            .iter()
            .enumerate()
            .flat_map(|(inst_idx, list)| {
                let key = SAMPLE_INSTRUMENT_KEYS[inst_idx];
                list.iter()
                    .map(move |(semi, wav)| (key, *semi, wav.as_slice()))
            })
    }

    /// Resolves a mono `f32` waveform for `(inst_key, semi)`:
    /// 1. Exact sample hit from loaded bank,
    /// 2. Nearest-semitone linear pitch-shift (`ratio = 2^((semi - nearest)/12)`) for non-drums,
    /// 3. Procedural fallback synthesizer (`synthesize_fallback`).
    pub fn get_waveform_for_key_semi(&self, inst_key: &str, semi: i32) -> Cow<'_, [f32]> {
        let inst_idx = sample_key_index(inst_key);
        if let Some(wav) = self.get_exact_by_idx(inst_idx, semi) {
            return Cow::Borrowed(wav);
        }

        let sample_key = SAMPLE_INSTRUMENT_KEYS[inst_idx];
        if sample_key != "drum" {
            let nearest = self.by_inst[inst_idx]
                .iter()
                .min_by_key(|&&(idx, _)| (idx.abs_diff(semi), idx));

            if let Some(&(nearest_idx, ref base_wav)) = nearest {
                if base_wav.len() <= 1 {
                    return Cow::Borrowed(base_wav.as_slice());
                }
                let delta = (semi as i64) - (nearest_idx as i64);
                let ratio = 2.0_f64.powf((delta.clamp(-120, 120) as f64) / 12.0);
                let new_len = (((base_wav.len() as f64) / ratio).round_ties_even().max(1.0)
                    as usize)
                    .min(MAX_SAMPLE_FRAMES);
                return Cow::Owned(linear_resample_interp(base_wav, new_len, ratio));
            }
        }

        Cow::Owned(synthesize_fallback(sample_key, semi, self.sample_rate))
    }

    /// Resolves a mono `f32` waveform for a Growtopia `(note_id, row_y)` pair,
    /// matching `GrowtopiaAudioEngine.get_note_waveform()`.
    pub fn get_note_waveform(&self, note_id: u8, row_y: u8) -> Cow<'_, [f32]> {
        let r = (row_y as usize).min(STAFF_ROWS - 1);
        let ikey = note_id_to_instrument_key(note_id).unwrap_or("piano");
        let Some(pitches) = GT_REGISTRY
            .notes
            .get(note_id as usize)
            .and_then(|n| n.pitches)
        else {
            return Cow::Owned(vec![0.0]);
        };
        let semi = pitches[r] as i32;
        self.get_waveform_for_key_semi(ikey, semi)
    }
}

#[cfg(test)]
mod tests {
    use super::crc32_ieee;

    #[test]
    fn crc32_ieee_matches_standard_check_value() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_ieee(b""), 0x0000_0000);
    }
}
