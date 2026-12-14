//! Type-specific attack and damage bonuses apply to the monster's own type and every type reachable
//! through its three equivalence links.

use std::io;

use crate::preset_resources::table_records;

/// The compiled montype table.
pub(crate) const MONTYPE_MEMBER: &str = r"data\global\excel\montype.bin";
/// montype.bin record size.
pub(crate) const MONTYPE_STRIDE: usize = 0xC;
/// The most pending types the chain walk holds before it gives up.
const WALK_LIMIT: usize = 0x7C;

/// The equivalence bit matrix of the montype rows: bit `of` of row `monster` is set when type
/// `monster` counts as type `of`.
#[derive(Clone, Debug, Default)]
pub(crate) struct MonTypes {
    count: i32,
    row_words: usize,
    bits: Vec<u32>,
}

impl MonTypes {
    /// The matrix of montype.bin (`equiv1`..`equiv3` at 2, 4 and 6).
    pub(crate) fn parse(bytes: &[u8]) -> io::Result<Self> {
        let (_, rows) = table_records(bytes, "montype.bin", MONTYPE_STRIDE)?;
        let at = |r: &[u8], off: usize| i16::from_le_bytes([r[off], r[off + 1]]);
        let equiv: Vec<[i16; 3]> = rows.chunks_exact(MONTYPE_STRIDE).map(|r| [at(r, 2), at(r, 4), at(r, 6)]).collect();
        Ok(Self::from_equiv(&equiv))
    }

    /// The matrix of the rows' `equiv1`..`equiv3` columns.
    pub(crate) fn from_equiv(equiv: &[[i16; 3]]) -> Self {
        let count = equiv.len() as i32;
        let row_words = equiv.len().div_ceil(32);
        let mut bits = vec![0; row_words * equiv.len()];
        for row in 0..count {
            for bit in 0..count {
                if chain_reaches(equiv, row, bit) {
                    bits[row as usize * row_words + (bit >> 5) as usize] |= 1 << (bit & 31);
                }
            }
        }
        Self { count, row_words, bits }
    }

    /// The number of montype rows.
    pub(crate) fn len(&self) -> i32 {
        self.count
    }

    /// Whether a monster of type `monster` counts as type `of`; false unless both lie in
    /// `1..len`.
    pub(crate) fn counts_as(&self, of: i32, monster: i32) -> bool {
        if of <= 0 || of >= self.count || monster <= 0 || monster >= self.count {
            return false;
        }
        self.bits[monster as usize * self.row_words + (of >> 5) as usize] & (1 << (of & 31)) != 0
    }
}

/// Walk equivalences depth first. Push a positive first link, then nonzero second and third links.
/// Stop on invalid types or more than [`WALK_LIMIT`] pending types.
fn chain_reaches(equiv: &[[i16; 3]], start: i32, check: i32) -> bool {
    let count = equiv.len() as i32;
    if check <= 0 || start <= 0 || start >= count {
        return false;
    }
    let mut pending = vec![start];
    while let Some(ty) = pending.pop() {
        if ty == check {
            return true;
        }
        if ty >= count || pending.len() > WALK_LIMIT {
            return false;
        }
        let Some(&[e1, e2, e3]) = usize::try_from(ty).ok().and_then(|t| equiv.get(t)) else { return false };
        if e1 > 0 {
            pending.push(i32::from(e1));
            if e2 != 0 {
                pending.push(i32::from(e2));
                if e3 != 0 {
                    pending.push(i32::from(e3));
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Type 1 <- 2 <- 3 (3 also counts as 4), 5 lists only `equiv2` (ignored without `equiv1`).
    #[test]
    fn chains_follow_equiv1_then_equiv2_and_equiv3() {
        let t = MonTypes::from_equiv(&[[0; 3], [0, 0, 0], [1, 0, 0], [2, 4, 0], [0, 0, 0], [0, 1, 0]]);
        assert_eq!(t.len(), 6);
        for ty in 1..6 {
            assert!(t.counts_as(ty, ty), "{ty} counts as itself");
        }
        assert!(t.counts_as(1, 2) && t.counts_as(1, 3) && t.counts_as(2, 3) && t.counts_as(4, 3));
        assert!(!t.counts_as(2, 1) && !t.counts_as(3, 2) && !t.counts_as(3, 4));
        assert!(!t.counts_as(1, 5), "equiv2 without equiv1 is not walked");
        assert!(!t.counts_as(0, 0) && !t.counts_as(0, 2) && !t.counts_as(6, 6) && !t.counts_as(1, -1));
    }

    /// A wide chain gives up once more than 0x7C types are pending: type 1 lists 2, 2 and 2, and
    /// each 2 lists 2, 2 and 2 again, so the pending list grows by two per step.
    #[test]
    fn a_growing_walk_gives_up_at_the_limit() {
        let t = MonTypes::from_equiv(&[[0; 3], [2, 2, 2], [2, 2, 2], [0, 0, 0]]);
        assert!(t.counts_as(2, 1));
        assert!(!t.counts_as(3, 1));
    }

    /// The installed montype table: every type counts as itself and as its `equiv1`, and no
    /// `equiv` column names a type outside the table.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn installed_montype_counts_each_type_as_its_parents() {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let bytes = archives.read(MONTYPE_MEMBER).unwrap().expect("montype.bin").bytes;
        let (count, rows) = table_records(&bytes, "montype.bin", MONTYPE_STRIDE).unwrap();
        let t = MonTypes::parse(&bytes).unwrap();
        assert_eq!(t.len(), count);
        assert!(count > 1);
        let mut parents = 0;
        for (ty, r) in rows.chunks_exact(MONTYPE_STRIDE).enumerate().skip(1) {
            let ty = ty as i32;
            let equiv = [2, 4, 6].map(|off| i32::from(i16::from_le_bytes([r[off], r[off + 1]])));
            assert!(equiv.iter().all(|&e| (0..count).contains(&e)), "type {ty}: {equiv:?}");
            assert!(t.counts_as(ty, ty), "{ty}");
            if equiv[0] > 0 {
                parents += 1;
                assert!(t.counts_as(equiv[0], ty), "{ty} counts as {}", equiv[0]);
            }
        }
        assert!(parents > 0);
    }
}
