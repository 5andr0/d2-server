//! Native rules use the same type ordinals as the compiled items, skills and recipes.

use std::collections::BTreeMap;
use std::io;

use super::{ItemTables, i32_at, item_type};
use crate::preset_resources::table_records;
use crate::properties::PROPERTY_GROUP_STRIDE;

#[derive(Clone, Debug)]
pub(super) struct NativeItems {
    types: BTreeMap<[u8; 4], i32>,
    groups: Vec<PropertyGroup>,
    stash_stackable: Vec<bool>,
}

#[derive(Clone, Debug)]
pub(crate) struct PropertyGroup {
    pub(crate) mode: i32,
    pub(crate) choices: Vec<Choice>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Choice {
    pub(crate) code: i32,
    pub(crate) param: (i32, i32),
    pub(crate) value: (i32, i32),
    pub(crate) weight: i32,
}

impl ItemTables {
    pub(crate) fn load_native_items(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut types = BTreeMap::new();
        for (index, row) in self.types.iter().enumerate() {
            types.entry(row.code()).or_insert(index as i32);
        }
        let records = if bytes == [0u8; 4] {
            &[][..]
        } else {
            table_records(bytes, "propertygroups.bin", PROPERTY_GROUP_STRIDE)?.1
        };
        let mut groups = Vec::new();
        for (index, row) in records.chunks_exact(PROPERTY_GROUP_STRIDE).enumerate() {
            if i32_at(row, 0) as usize != self.affix.properties.len() + index {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "property group ID does not follow properties"));
            }
            let mode = i32_at(row, 4);
            let mut choices = Vec::new();
            for slot in row[8..].chunks_exact(24) {
                let code = i32_at(slot, 0);
                // Only ordinary property rows may be drawn, so a group cannot recurse.
                if code < 0 || code as usize >= self.affix.properties.len() {
                    continue;
                }
                choices.push(Choice {
                    code,
                    param: (i32_at(slot, 4), i32_at(slot, 8)),
                    value: (i32_at(slot, 12), i32_at(slot, 16)),
                    weight: i32_at(slot, 20).max(0),
                });
            }
            groups.push(PropertyGroup { mode, choices });
        }
        self.native = Some(NativeItems { types, groups, stash_stackable: Vec::new() });
        Ok(())
    }

    pub(crate) fn load_native_stash_flags(&mut self, read: &mut impl FnMut(&str) -> io::Result<Vec<u8>>) -> io::Result<()> {
        const STRIDE: usize = 0x210;
        let native = self.native.as_mut().ok_or_else(|| io::Error::other("missing native item tables"))?;
        let mut flags = Vec::with_capacity(self.items.len());
        for (name, expected) in [
            (r"data\global\excel\weapons_ext.bin", self.weapons),
            (r"data\global\excel\armor_ext.bin", self.armor),
            (r"data\global\excel\misc_ext.bin", self.items.len() - self.weapons - self.armor),
        ] {
            let bytes = read(name)?;
            let (count, records) = table_records(&bytes, name, STRIDE)?;
            if count as usize != expected {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{name} has {count} rows for {expected} items")));
            }
            flags.extend(records.chunks_exact(STRIDE).map(|row| row[0x205] != 0));
        }
        native.stash_stackable = flags;
        Ok(())
    }

    /// Materials use a separate count even when the ordinary item cannot stack.
    pub(crate) fn advanced_stash_stackable(&self, class: i32) -> bool {
        self.native.as_ref().and_then(|native| native.stash_stackable.get(class as usize)).copied().unwrap_or(false)
    }

    pub(crate) fn is_native(&self) -> bool {
        self.native.is_some()
    }

    pub(crate) fn property_group(&self, code: i32) -> Option<&PropertyGroup> {
        let index = usize::try_from(code).ok()?.checked_sub(self.affix.properties.len())?;
        self.native.as_ref()?.groups.get(index)
    }

    pub(crate) fn type_from_code(&self, code: &[u8; 4]) -> Option<i32> {
        match &self.native {
            Some(native) => native.types.get(code).copied(),
            None => self.types.iter().position(|row| row.code() == *code).map(|i| i as i32),
        }
    }

    // Legacy rules use fixed ordinals. Missing native codes must never select
    // the unrelated type occupying a legacy slot, or the wildcard at index 0.
    fn rule_type(&self, code: &[u8; 4], legacy: i32) -> Option<i32> {
        if self.is_native() {
            self.type_from_code(code).filter(|&id| id > 0)
        } else {
            Some(legacy)
        }
    }

    pub(crate) fn hand_to_hand_type(&self) -> Option<i32> {
        self.rule_type(b"h2h ", 67)
    }

    pub(crate) fn is_hand_to_hand(&self, class: i32) -> bool {
        self.hand_to_hand_type().is_some_and(|id| self.is_a(class, id))
    }

    pub(crate) fn is_primal_helm(&self, class: i32) -> bool {
        self.rule_type(b"phlm", 71).is_some_and(|id| self.is_a(class, id))
    }

    pub(crate) fn is_rune(&self, class: i32) -> bool {
        self.rule_type(b"rune", 74).is_some_and(|id| self.is_a(class, id))
    }

    pub(crate) fn is_socket_filler(&self, class: i32) -> bool {
        self.rule_type(b"sock", item_type::SOCKET_FILLER).is_some_and(|id| self.is_a(class, id))
    }

    /// Only native item types use this column for socket restrictions.
    pub(crate) fn restricted_filler(&self, item_type: i32) -> bool {
        self.is_native() && self.item_type_row(item_type).is_some_and(|row| row.0[0x20] != 0)
    }

    pub(crate) fn is_charm(&self, class: i32) -> bool {
        self.rule_type(b"char", item_type::CHARM).is_some_and(|id| self.is_a(class, id))
    }

    pub(crate) fn is_hireling_potion(&self, class: i32) -> bool {
        [(b"hpot", 76), (b"wpot", 81), (b"apot", 80)]
            .into_iter()
            .any(|(code, legacy)| self.rule_type(code, legacy).is_some_and(|id| self.is_a(class, id)))
    }
}
