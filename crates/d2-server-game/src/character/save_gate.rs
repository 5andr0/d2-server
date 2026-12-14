//! Decide whether a realm save needs a database write. For versions 92 and later, ignore the
//! checksum, both time words and the initial seed when hashing and comparing bytes.
//!
//! A matching hash and normalized snapshot relock the character without a write. Otherwise update
//! the hash before invoking the callback. Only an invoked callback replaces the cached snapshot.

use std::ops::Range;

/// Header words cleared by the normalized comparison of a version > 0x5b save.
const NORMALIZED: [Range<usize>; 4] = [0x0c..0x10, 0x30..0x34, 0x34..0x38, 0xab..0xaf];
const VERSION: Range<usize> = 0x04..0x08;
const NORMALIZED_AFTER_VERSION: u32 = 0x5b;
const NORMALIZED_HEADER_END: usize = 0xaf;

/// CRC-32 uses reflected polynomial 0xEDB88320, an all-ones seed and a final complement.
fn crc32(chunks: impl IntoIterator<Item = u8>) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0_u32; 256];
        let mut index = 0;
        while index < 256 {
            let mut value = index as u32;
            let mut bit = 0;
            while bit < 8 {
                value = if value & 1 != 0 {
                    0xedb8_8320 ^ (value >> 1)
                } else {
                    value >> 1
                };
                bit += 1;
            }
            table[index] = value;
            index += 1;
        }
        table
    };
    let mut crc = u32::MAX;
    for byte in chunks {
        crc = (crc >> 8) ^ TABLE[usize::from(byte ^ crc as u8)];
    }
    !crc
}

fn is_normalized(bytes: &[u8]) -> bool {
    // Normalization needs a complete header. The v96 writer always supplies one.
    bytes.len() >= NORMALIZED_HEADER_END
        && bytes
            .get(VERSION)
            .and_then(|word| word.try_into().ok())
            .map(u32::from_le_bytes)
            .is_some_and(|version| version > NORMALIZED_AFTER_VERSION)
}

fn normalized(bytes: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let clear = is_normalized(bytes);
    bytes.iter().enumerate().map(move |(offset, &byte)| {
        if clear && NORMALIZED.iter().any(|range| range.contains(&offset)) {
            0
        } else {
            byte
        }
    })
}

/// Hash the entire save with version-dependent header normalization.
pub(crate) fn normalized_crc(bytes: &[u8]) -> u32 {
    crc32(normalized(bytes))
}

/// Compare a candidate with the cached hash and snapshot.
pub(crate) fn decide(cached_checksum: u32, cached: &[u8], candidate: &[u8]) -> GateDecision {
    let checksum = normalized_crc(candidate);
    // A matching hash still requires the same length and normalized bytes.
    if checksum == cached_checksum
        && cached.len() == candidate.len()
        && normalized(cached).eq(normalized(candidate))
    {
        return GateDecision::Unchanged;
    }
    GateDecision::Deliver { checksum }
}

/// Per-client save hash and snapshot. The realm host calls [`decide`] with its committed bytes.
/// This model also covers a missing save callback.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RealmSaveGate {
    checksum: u32,
    cached: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GateDecision {
    /// Relock without the save callback.
    Unchanged,
    /// Store this normalized hash, then invoke the save callback.
    Deliver { checksum: u32 },
}

#[cfg(test)]
impl RealmSaveGate {
    /// Initialize the hash when save delivery completes.
    pub(crate) fn loaded(bytes: Vec<u8>) -> Self {
        Self {
            checksum: normalized_crc(&bytes),
            cached: bytes,
        }
    }

    pub(crate) fn checksum(&self) -> u32 {
        self.checksum
    }

    pub(crate) fn cached(&self) -> &[u8] {
        &self.cached
    }

    /// Decide whether the save needs a write without changing cached state.
    pub(crate) fn offer(&self, candidate: &[u8]) -> GateDecision {
        decide(self.checksum, &self.cached, candidate)
    }

    /// Update the hash before checking for a callback.
    pub(crate) fn note_attempt(&mut self, checksum: u32) {
        self.checksum = checksum;
    }

    /// Replace the snapshot only after invoking the callback.
    pub(crate) fn note_delivered(&mut self, candidate: &[u8]) {
        self.cached.clear();
        self.cached.extend_from_slice(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(len: usize) -> Vec<u8> {
        let mut bytes = vec![0_u8; len];
        bytes[..4].copy_from_slice(&0xaa55_aa55_u32.to_le_bytes());
        bytes[VERSION].copy_from_slice(&96_u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        for (offset, byte) in bytes.iter_mut().enumerate().skip(0x10) {
            *byte = (offset as u8).wrapping_mul(29);
        }
        bytes
    }

    #[test]
    fn crc_matches_the_pinned_lookup_table_and_check_value() {
        // Check the standard CRC-32 test vector and the first nonzero lookup entry.
        assert_eq!(crc32(*b"123456789"), 0xcbf4_3926);
        // 0xfe ^ 0xff selects table entry 1 from the all-ones seed.
        assert_eq!(crc32([0xfe]), !(0x7707_3096 ^ (u32::MAX >> 8)));
    }

    #[test]
    fn normalized_hash_ignores_checksum_time_and_seed_from_version_92() {
        let base = save(0x200);
        let mut header_only = base.clone();
        for range in NORMALIZED {
            header_only[range].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        }
        assert_eq!(normalized_crc(&base), normalized_crc(&header_only));
        // Creation time (0x2c) and the byte following the seed (0xaf) affect the hash.
        for offset in [0x2c, 0x38, 0xaa, 0xaf] {
            let mut edited = base.clone();
            edited[offset] ^= 1;
            assert_ne!(
                normalized_crc(&base),
                normalized_crc(&edited),
                "{offset:#x}"
            );
        }
        // Version 0x5b and earlier hash the raw bytes.
        let mut legacy = base.clone();
        legacy[VERSION].copy_from_slice(&0x5b_u32.to_le_bytes());
        let mut legacy_time = legacy.clone();
        legacy_time[0x30] ^= 1;
        assert_ne!(normalized_crc(&legacy), normalized_crc(&legacy_time));
        assert_eq!(normalized_crc(&legacy), crc32(legacy.iter().copied()));
    }

    #[test]
    fn unchanged_time_only_candidate_skips_the_callback() {
        let loaded = save(0x180);
        let gate = RealmSaveGate::loaded(loaded.clone());
        let mut candidate = loaded.clone();
        candidate[0x30..0x34].copy_from_slice(&0x6000_0000_u32.to_le_bytes());
        candidate[0x34..0x38].fill(0xff);
        candidate[0xab..0xaf].copy_from_slice(&7_u32.to_le_bytes());
        candidate[0x0c..0x10].copy_from_slice(&0x1234_5678_u32.to_le_bytes());
        assert_eq!(gate.offer(&candidate), GateDecision::Unchanged);
        assert_eq!(gate.cached(), loaded);
    }

    #[test]
    fn durable_body_or_length_change_delivers_and_updates_the_cache() {
        let loaded = save(0x180);
        let mut gate = RealmSaveGate::loaded(loaded.clone());
        let mut body = loaded.clone();
        body[0x100] ^= 0x40;
        let GateDecision::Deliver { checksum } = gate.offer(&body) else {
            panic!("body change must deliver");
        };
        assert_eq!(checksum, normalized_crc(&body));
        gate.note_attempt(checksum);
        gate.note_delivered(&body);
        assert_eq!(gate.offer(&body), GateDecision::Unchanged);
        let mut longer = body.clone();
        longer.push(0);
        assert!(matches!(gate.offer(&longer), GateDecision::Deliver { .. }));
    }

    #[test]
    fn hash_without_callback_leaves_a_stale_snapshot_that_redelivers() {
        // Without a callback, only the hash changes. The next identical candidate still differs
        // from the cached bytes and needs a write.
        let loaded = save(0x180);
        let mut gate = RealmSaveGate::loaded(loaded.clone());
        let mut body = loaded.clone();
        body[0x120] ^= 1;
        let GateDecision::Deliver { checksum } = gate.offer(&body) else {
            panic!("body change must deliver");
        };
        gate.note_attempt(checksum);
        assert_eq!(gate.checksum(), checksum);
        assert_eq!(gate.offer(&body), GateDecision::Deliver { checksum });
        // Returning to the cached bytes now differs from the stored hash.
        assert!(matches!(gate.offer(&loaded), GateDecision::Deliver { .. }));
    }

    #[test]
    fn equal_hash_with_different_bytes_still_delivers() {
        let loaded = save(0x180);
        let mut gate = RealmSaveGate::loaded(loaded.clone());
        let mut other = loaded.clone();
        other[0x150] ^= 2;
        // Force the cached hash to the candidate's value without a copy.
        gate.note_attempt(normalized_crc(&other));
        assert_eq!(
            gate.offer(&other),
            GateDecision::Deliver {
                checksum: normalized_crc(&other)
            }
        );
    }
}
