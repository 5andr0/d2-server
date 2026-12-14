//! Lookups that later tables resolve codes and names through.
//!
//! A lookup holds either four-byte codes (kept sorted, each with the row index that added it) or
//! names (case-folded, each with its index). Every insertion takes the next index, so a duplicate
//! name still uses up an index and a duplicate code is bumped until it is unique.

use std::collections::HashMap;

/// The lookups the table compiler builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LinkId {
    BodyLocs,
    Colors,
    CompCode,
    ElemTypes,
    Events,
    HireDesc,
    HitClass,
    ItemStatCost,
    ItemTypes,
    Items,
    MissCalc,
    Missiles,
    MonAi,
    MonMode,
    MonPlace,
    MonProp,
    MonSeq,
    MonSounds,
    MonStats,
    MonStats2,
    MonType,
    MonUmod,
    Objects,
    Overlay,
    PetType,
    PlayerClass,
    PlrMode,
    Properties,
    Runes,
    SetItems,
    Sets,
    SkillCalc,
    SkillDesc,
    SkillMonStats,
    SkillRange,
    SkillSkillDesc,
    Skills,
    SkillsHeader,
    Sounds,
    States,
    StorePage,
    SuperUniques,
    TreasureClasses,
    UniqueItems,
}

/// The longest name a classic lookup keeps.
pub(crate) const NAME_LEN: usize = 31;

/// A lookup is filled with codes or with names, never both.
#[derive(Debug)]
pub(crate) enum LinkMisuse {
    /// Codes were added to, or looked up in, a name lookup.
    CodesInNameLookup,
    /// Names were added to, or looked up in, a code lookup.
    NamesInCodeLookup,
}

#[derive(Debug, Default)]
pub(crate) struct TxtLink {
    /// `(code, index)` sorted by the code read as a little-endian `u32`.
    codes: Vec<(u32, i32)>,
    names: HashMap<Vec<u8>, i32>,
    native: bool,
    records: i32,
}

/// The case fold names are compared under: ASCII letters fold to lower case and every byte from
/// 0x80 up folds to the index of its lowest set bit. A fold to zero ends the name.
pub(crate) fn fold_name(name: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(name.len().min(NAME_LEN));
    for &byte in name.iter().take_while(|&&b| b != 0).take(NAME_LEN) {
        let folded = if byte < 0x80 { byte.to_ascii_lowercase() } else { byte.trailing_zeros() as u8 };
        if folded == 0 {
            break;
        }
        key.push(folded);
    }
    key
}

impl TxtLink {
    fn name_key(&self, name: &[u8]) -> Vec<u8> {
        if self.native {
            // Native table keys can differ beyond the classic buffer. Preserve
            // non-ASCII bytes, just as the game's native treasure lookup does.
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            name[..end].to_ascii_lowercase()
        } else {
            fold_name(name)
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn records(&self) -> i32 {
        self.records
    }

    /// Adds `code`; a code already present is incremented until it is unique. Returns its index.
    pub(crate) fn add_code(&mut self, mut code: u32) -> Result<i32, LinkMisuse> {
        if !self.names.is_empty() {
            return Err(LinkMisuse::CodesInNameLookup);
        }
        loop {
            match self.codes.binary_search_by_key(&code, |&(c, _)| c) {
                Ok(_) => code = code.wrapping_add(1),
                Err(at) => {
                    let index = self.records;
                    self.codes.insert(at, (code, index));
                    self.records += 1;
                    return Ok(index);
                }
            }
        }
    }

    /// The index of `code`, or -1.
    pub(crate) fn find_code(&self, code: u32) -> Result<i32, LinkMisuse> {
        if self.codes.is_empty() && self.records > 0 {
            return Err(LinkMisuse::CodesInNameLookup);
        }
        Ok(match self.codes.binary_search_by_key(&code, |&(c, _)| c) {
            Ok(at) => self.codes[at].1,
            Err(_) => -1,
        })
    }

    /// The code added with `index`, with its trailing spaces cut.
    pub(crate) fn code_of(&self, index: i32) -> Option<Vec<u8>> {
        if index < 0 || index >= self.records {
            return None;
        }
        let &(code, _) = self.codes.iter().find(|&&(_, i)| i == index)?;
        let bytes = code.to_le_bytes();
        Some(bytes.iter().map(|&b| if b == b' ' { 0 } else { b }).take_while(|&b| b != 0).collect())
    }

    /// Adds `name` with the next index, even when the name is already present.
    pub(crate) fn add_name(&mut self, name: &[u8]) -> Result<i32, LinkMisuse> {
        if !self.codes.is_empty() {
            return Err(LinkMisuse::NamesInCodeLookup);
        }
        let index = self.records;
        let key = self.name_key(name);
        self.names.entry(key).or_insert(index);
        self.records += 1;
        Ok(index)
    }

    /// The index of `name`, adding it when it is missing.
    pub(crate) fn find_or_add_name(&mut self, name: &[u8]) -> Result<i32, LinkMisuse> {
        match self.find_name(name)? {
            -1 => self.add_name(name),
            index => Ok(index),
        }
    }

    /// The index of `name`, or -1.
    pub(crate) fn find_name(&self, name: &[u8]) -> Result<i32, LinkMisuse> {
        if self.names.is_empty() && self.records > 0 {
            return Err(LinkMisuse::NamesInCodeLookup);
        }
        Ok(self.names.get(&self.name_key(name)).copied().unwrap_or(-1))
    }
}

/// The lookups that exist at one point of the load order.
#[derive(Debug, Default)]
pub(crate) struct Links {
    links: HashMap<LinkId, TxtLink>,
    native: bool,
}

impl Links {
    pub(crate) fn native() -> Self {
        Self { native: true, ..Self::default() }
    }

    pub(crate) fn is_native(&self) -> bool {
        self.native
    }

    /// Creates `id` empty, replacing an earlier one.
    pub(crate) fn create(&mut self, id: LinkId) {
        self.links.insert(id, TxtLink { native: self.native, ..TxtLink::default() });
    }

    pub(crate) fn remove(&mut self, id: LinkId) {
        self.links.remove(&id);
    }

    pub(crate) fn get(&self, id: LinkId) -> Option<&TxtLink> {
        self.links.get(&id)
    }

    pub(crate) fn get_mut(&mut self, id: LinkId) -> Option<&mut TxtLink> {
        self.links.get_mut(&id)
    }

    /// The index of `name` in `id`, or -1 when either is missing or `id` holds codes.
    pub(crate) fn name_index(&self, id: LinkId, name: &[u8]) -> i32 {
        self.get(id).and_then(|link| link.find_name(name).ok()).unwrap_or(-1)
    }

    /// The index of `code` in `id`, or -1 when either is missing or `id` holds names.
    pub(crate) fn code_index(&self, id: LinkId, code: u32) -> i32 {
        self.get(id).and_then(|link| link.find_code(code).ok()).unwrap_or(-1)
    }
}

/// The first four bytes of `text` up to its end, padded with spaces, as a little-endian code.
pub(crate) fn pad_code(text: &[u8]) -> u32 {
    let mut code = [b' '; 4];
    for (slot, &byte) in code.iter_mut().zip(text.iter().take_while(|&&b| b != 0)) {
        *slot = byte;
    }
    u32::from_le_bytes(code)
}

#[cfg(test)]
mod tests {
    use super::{LinkId, Links, NAME_LEN};

    #[test]
    fn native_names_distinguish_suffixes_across_insertion_and_lookup() {
        let id = LinkId::TreasureClasses;
        let prefix = "A".repeat(NAME_LEN);
        let first = format!("{prefix} alpha");
        let second = format!("{prefix} bravo");
        for (mut links, expected) in [(Links::default(), 0), (Links::native(), 1)] {
            links.create(id);
            let link = links.get_mut(id).unwrap();
            assert_eq!(link.add_name(first.as_bytes()).unwrap(), 0);
            assert_eq!(link.find_or_add_name(second.as_bytes()).unwrap(), expected);
            assert_eq!(link.find_or_add_name(first.as_bytes()).unwrap(), 0);
            assert_eq!(link.add_name(second.as_bytes()).unwrap(), expected + 1);
            assert_eq!(links.name_index(id, second.to_ascii_lowercase().as_bytes()), expected);
            assert_eq!(links.name_index(id, first.as_bytes()), 0);
        }
    }
}
