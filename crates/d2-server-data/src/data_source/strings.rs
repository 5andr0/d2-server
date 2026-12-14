//! The string tables: string keys resolved to the 16-bit string ids the compiled tables and
//! messages carry.
//!
//! Native D2R keys use the IDs in the JSON string files. Classic layouts search three tables:
//! the patch table first (its index plus 10000), then the expansion
//! table (its index plus 20000), then the base table. An empty or unknown key resolves to 0.

mod native;

use std::cell::OnceCell;

use super::{ArchiveError, DataSource};

/// String keys for a single data source, shared by table and live record readers.
pub struct StringIds(Ids);

enum Ids {
    Classic([Option<Vec<u8>>; 3]),
    Native(native::Keys),
}

impl StringIds {
    pub(super) fn classic(mut read: impl FnMut(&str) -> Result<Option<Vec<u8>>, ArchiveError>) -> Result<Self, ArchiveError> {
        let [base, expansion, patch] = STRING_MEMBERS;
        Ok(Self(Ids::Classic([read(base)?, read(expansion)?, read(patch)?])))
    }

    /// Live readers historically treat an unreadable classic string table as absent.
    pub fn for_game(source: &mut DataSource) -> Result<Self, ArchiveError> {
        if source.is_native_d2r() {
            return source.load_strings();
        }
        Self::classic(|member| Ok(source.read(member).ok().flatten().map(|found| found.bytes)))
    }

    /// Resolve a key for a 16-bit record or message field.
    pub fn resolve(&self, key: &[u8]) -> Result<u16, ArchiveError> {
        if key.is_empty() {
            return Ok(0);
        }
        match &self.0 {
            Ids::Classic(files) => {
                let tables = files.each_ref().map(|file| file.as_deref().and_then(StringTable::new));
                Ok(lookup_string(&tables, key))
            }
            Ids::Native(keys) => keys.resolve(key),
        }
    }

    /// The compiler accepts an infallible callback. Discard its output if any referenced ID
    /// was too wide, preserving the first offending key and its full ID.
    pub fn with_lookup<T>(&self, compile: impl FnOnce(&dyn Fn(&[u8]) -> u16) -> T) -> Result<T, ArchiveError> {
        let failure = OnceCell::new();
        let result = compile(&|key| {
            self.resolve(key).unwrap_or_else(|error| {
                failure.get_or_init(|| error);
                0
            })
        });
        match failure.into_inner() {
            Some(error) => Err(error),
            None => Ok(result),
        }
    }
}

/// The English string tables: base, expansion and patch.
pub const STRING_MEMBERS: [&str; 3] = [
    r"data\local\lng\eng\string.tbl",
    r"data\local\lng\eng\expansionstring.tbl",
    r"data\local\lng\eng\patchstring.tbl",
];

/// One string table, searched by key through its hash nodes.
pub struct StringTable<'a>(&'a [u8]);

impl<'a> StringTable<'a> {
    /// `None` when the 21-byte header does not fit.
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        (bytes.len() >= 21).then_some(Self(bytes))
    }

    fn u16_at(&self, at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.0.get(at..at + 2)?.try_into().ok()?))
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.0.get(at..at + 4)?.try_into().ok()?))
    }

    /// The index of `key` in this table, or 0xFFFF.
    pub fn find(&self, key: &[u8]) -> u16 {
        let (Some(index_count), Some(nodes), Some(tries)) = (self.u16_at(2), self.u32_at(4), self.u32_at(0x0D)) else {
            return 0xFFFF;
        };
        if nodes == 0 {
            return 0xFFFF;
        }
        let slots = 21 + usize::from(index_count) * 2;
        let mut slot = hash_string(key, nodes);
        for _ in 0..tries {
            let at = slots + slot as usize * 17;
            if self.0.get(at) == Some(&1) {
                let key_at = self.u32_at(at + 7).unwrap_or(u32::MAX) as usize;
                if self.0.get(key_at..).is_some_and(|k| k.split(|&b| b == 0).next() == Some(key)) {
                    return self.u16_at(at + 1).unwrap_or(0xFFFF);
                }
            }
            slot = (slot + 1) % nodes;
        }
        0xFFFF
    }
}

/// The hash slot of `key`: a running shift-and-add over its signed bytes, folded to 28 bits.
pub fn hash_string(key: &[u8], buckets: u32) -> u32 {
    let mut hash: u32 = 0;
    for &b in key {
        hash = (hash << 4).wrapping_add(b as i8 as i32 as u32);
        let high = hash & 0xF000_0000;
        if high != 0 {
            hash = ((high >> 0x18) ^ hash) & 0x0FFF_FFFF;
        }
    }
    hash % buckets
}

/// The string id of `key` in the `[base, expansion, patch]` tables.
pub fn lookup_string(tables: &[Option<StringTable<'_>>; 3], key: &[u8]) -> u16 {
    if key.is_empty() {
        return 0;
    }
    if let Some(patch) = &tables[2] {
        let id = patch.find(key);
        if id != 0xFFFF {
            return id.wrapping_add(10000);
        }
    }
    if let Some(expansion) = &tables[1] {
        let id = expansion.find(key);
        if id != 0xFFFF {
            return id.wrapping_add(20000);
        }
    }
    match &tables[0] {
        Some(base) => match base.find(key) {
            0xFFFF => 0,
            id => id,
        },
        None => 0,
    }
}
