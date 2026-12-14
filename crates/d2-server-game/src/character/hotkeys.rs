use std::{io, ops::Range};

use d2_gs::{d2gs_messages::{ServerMessage, c2s::BindHotkey, s2c}, skill_hotkeys::HOTKEY_SLOTS};

const RECORD_LEN: usize = 4;
const TABLE_LEN: usize = HOTKEY_SLOTS * RECORD_LEN;
pub(super) const HOTKEYS: Range<usize> = 0x38..0x38 + TABLE_LEN;
pub(super) type HotkeyImage = [u8; TABLE_LEN];
const NO_ITEM_OWNER: u32 = u32::MAX;
const NO_SKILL: u16 = u16::MAX;
const SAVED_SKILL_MASK: u16 = 0x0fff;
const SAVED_LEFT_HAND: u16 = 0x8000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Record {
    skill_and_hand: u16,
    item_index: u16,
}

pub(super) struct Hotkeys {
    current: [Record; HOTKEY_SLOTS],
    skill_mask: u16,
}

impl Hotkeys {
    /// Retain every v96 record, including opaque item indices and unrecognized skill bits.
    pub(super) fn read(bytes: &[u8]) -> io::Result<Self> {
        Ok(Self::from_image(read_image(bytes)?))
    }

    pub(super) fn from_image(bytes: &HotkeyImage) -> Self {
        let (records, _) = bytes.as_chunks::<RECORD_LEN>();
        let current = std::array::from_fn(|index| {
            let [skill_lo, skill_hi, item_lo, item_hi] = records[index];
            Record {
                skill_and_hand: u16::from_le_bytes([skill_lo, skill_hi]),
                item_index: u16::from_le_bytes([item_lo, item_hi]),
            }
        });
        Self { current, skill_mask: SAVED_SKILL_MASK }
    }

    pub(super) fn from_native_image(bytes: &HotkeyImage) -> Self {
        Self { skill_mask: !SAVED_LEFT_HAND, ..Self::from_image(bytes) }
    }

    /// Keep the native skill word intact for writeback even when a skill
    /// cannot be represented in a hotkey message.
    pub(super) fn assignments(&self) -> impl Iterator<Item = (u16, bool, u16)> + '_ {
        self.current.iter().map(|record| {
            let word = record.skill_and_hand;
            if word == NO_SKILL {
                (NO_SKILL, false, 0)
            } else {
                (word & self.skill_mask, word & SAVED_LEFT_HAND != 0, record.item_index)
            }
        })
    }

    pub(super) fn bind(
        &mut self,
        command: &BindHotkey,
        skill_count: usize,
        owns_base_skill: impl FnOnce(u16) -> bool,
    ) -> bool {
        if command.item_id != NO_ITEM_OWNER {
            return false;
        }
        let Some(slot) = self.current.get_mut(usize::from(command.hotkey)) else {
            return false;
        };
        let index = usize::from(command.skill);
        let skill_and_hand = if index > skill_count {
            NO_SKILL
        } else if index == skill_count || !owns_base_skill(command.skill) {
            return false;
        } else {
            command.skill | (u16::from(command.left) << 15)
        };
        let record = Record {
            skill_and_hand,
            // The v96 writer maps the absent live item GUID to saved inventory index zero.
            item_index: 0,
        };
        let changed = *slot != record;
        *slot = record;
        changed
    }

    pub(super) fn bootstrap_messages(
        &self,
        skill_count: usize,
    ) -> impl Iterator<Item = ServerMessage> + '_ {
        // A saved item index needs a live inventory owner before it can be sent.
        self.bootstrap_messages_with(skill_count, |_| None)
    }

    /// Resolve saved item indices for 0x7B hotkeys. Index zero and indices past the end map to
    /// GUID -1. Positive indices count from one. Skip item bindings when `item_guid` has no live
    /// inventory to search.
    pub(super) fn bootstrap_messages_with<'a>(
        &'a self,
        skill_count: usize,
        item_guid: impl Fn(u16) -> Option<u32> + 'a,
    ) -> impl Iterator<Item = ServerMessage> + 'a {
        self.assignments()
            .enumerate()
            .filter_map(move |(slot, (skill, left, index))| {
                if skill > SAVED_SKILL_MASK || usize::from(skill) >= skill_count {
                    return None;
                }
                let item_id = match index {
                    0 => NO_ITEM_OWNER,
                    index => item_guid(index)?,
                };
                Some(ServerMessage::SkillHotkey(s2c::SkillHotkey {
                    slot: slot as u8,
                    skill,
                    hand: if left { 8 } else { 0 },
                    item_id,
                }))
            })
    }

    pub(super) fn image(&self) -> HotkeyImage {
        let mut bytes = [0; TABLE_LEN];
        for (record, output) in self.current.iter().zip(bytes.chunks_exact_mut(RECORD_LEN)) {
            output[..2].copy_from_slice(&record.skill_and_hand.to_le_bytes());
            output[2..].copy_from_slice(&record.item_index.to_le_bytes());
        }
        bytes
    }
}

pub(super) fn read_image(bytes: &[u8]) -> io::Result<&HotkeyImage> {
    bytes
        .get(HOTKEYS)
        .and_then(|bytes| bytes.first_chunk())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated legacy save hotkeys"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(skill: u16, left: bool, hotkey: u16, item_id: u32) -> BindHotkey {
        BindHotkey {
            skill,
            left,
            hotkey,
            item_id,
        }
    }

    #[test]
    fn saved_intrinsic_hotkeys_emit_ordered_exact_wire_rows() {
        let mut baseline = vec![0; HOTKEYS.end];
        for record in baseline[HOTKEYS].chunks_exact_mut(RECORD_LEN) {
            record.copy_from_slice(&[0xff, 0xff, 0, 0]);
        }
        for (slot, record) in [
            (4, [0x24, 0xf0, 0, 0]), // left, with unused high skill bits set
            (5, [0x25, 0, 0, 0]),    // right-hand Warmth
            (6, [0, 0, 0, 0]),       // zero is Attack
            (7, [0x28, 0, 0, 0]),    // exactly at the installed count
            (8, [0x29, 0, 0, 0]),    // above the installed count
            (9, [0x25, 0, 1, 0]),    // opaque saved item index
            (10, [0xff, 0xff, 0xcd, 0xab]),
        ] {
            let start = HOTKEYS.start + slot * RECORD_LEN;
            baseline[start..start + RECORD_LEN].copy_from_slice(&record);
        }
        let hotkeys = Hotkeys::read(&baseline).unwrap();
        let packets: Vec<_> = hotkeys
            .bootstrap_messages(40)
            .map(|packet| packet.encode())
            .collect();
        assert_eq!(
            packets,
            [
                vec![0x7b, 4, 0x24, 0x80, 0xff, 0xff, 0xff, 0xff],
                vec![0x7b, 5, 0x25, 0, 0xff, 0xff, 0xff, 0xff],
                vec![0x7b, 6, 0, 0, 0xff, 0xff, 0xff, 0xff],
            ]
        );
        assert_eq!(&hotkeys.image()[..], &baseline[HOTKEYS]);
    }

    #[test]
    fn base_binds_and_clear_replace_only_their_target_records() {
        let baseline = vec![0xa5; HOTKEYS.end + 11];
        let mut hotkeys = Hotkeys::read(&baseline).unwrap();
        assert!(
            hotkeys.bind(&command(0x0123, true, 0, NO_ITEM_OWNER), 400, |skill| skill
                == 0x0123)
        );
        assert!(!hotkeys.bind(&command(0x0123, true, 0, NO_ITEM_OWNER), 400, |_| true));
        assert!(hotkeys.bind(
            &command(0x0017, false, 3, NO_ITEM_OWNER),
            400,
            |skill| skill == 0x0017
        ));
        assert!(
            hotkeys.bind(&command(401, true, 15, NO_ITEM_OWNER), 400, |_| panic!(
                "clear does not query ownership"
            ))
        );

        let mut expected = baseline;
        expected[0x38..0x3c].copy_from_slice(&[0x23, 0x81, 0, 0]);
        expected[0x44..0x48].copy_from_slice(&[0x17, 0, 0, 0]);
        expected[0x74..0x78].copy_from_slice(&[0xff, 0xff, 0, 0]);
        assert_eq!(&hotkeys.image()[..], &expected[HOTKEYS]);
    }

    #[test]
    fn client_unbind_word_clears_the_last_intrinsic_hotkey() {
        use d2_gs::d2gs_messages::ClientMessage;

        let last_record = HOTKEYS.end - RECORD_LEN..HOTKEYS.end;
        let mut baseline = vec![0; HOTKEYS.end];
        for record in baseline[HOTKEYS].chunks_exact_mut(RECORD_LEN) {
            record.copy_from_slice(&[0xff, 0xff, 0, 0]);
        }
        baseline[HOTKEYS.start..HOTKEYS.start + RECORD_LEN].fill(0);
        let expected = baseline.clone();
        baseline[last_record].copy_from_slice(&[0, 0x80, 0, 0]);
        let mut hotkeys = Hotkeys::read(&baseline).unwrap();
        let right_attack = vec![0x7b, 0, 0, 0, 0xff, 0xff, 0xff, 0xff];
        let encode_hotkeys = |hotkeys: &Hotkeys| {
            hotkeys
                .bootstrap_messages(400)
                .map(|packet| packet.encode())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            encode_hotkeys(&hotkeys),
            [
                right_attack.clone(),
                vec![0x7b, 15, 0, 0x80, 0xff, 0xff, 0xff, 0xff],
            ]
        );

        // Spell selection sends this word to clear the old binding before replacement.
        let frame = [0x51, 0xff, 0xff, 15, 0, 0xff, 0xff, 0xff, 0xff];
        let ClientMessage::BindHotkey(clear) = ClientMessage::decode(&frame).unwrap() else {
            panic!("expected a hotkey command");
        };
        assert_eq!(clear, command(0x7fff, true, 15, NO_ITEM_OWNER));
        assert!(hotkeys.bind(&clear, 400, |_| panic!("clear does not query ownership")));
        assert_eq!(&hotkeys.image()[..], &expected[HOTKEYS]);
        assert_eq!(encode_hotkeys(&hotkeys), [right_attack]);
    }

    #[test]
    fn unowned_skill_count_boundary_and_unsupported_items_preserve_raw_slots() {
        let baseline = vec![0xe7; HOTKEYS.end];
        let mut hotkeys = Hotkeys::read(&baseline).unwrap();
        assert!(!hotkeys.bind(&command(23, true, 3, NO_ITEM_OWNER), 400, |_| false));
        assert!(
            !hotkeys.bind(&command(400, false, 3, NO_ITEM_OWNER), 400, |_| panic!(
                "equal to count is invalid"
            ))
        );
        assert!(
            !hotkeys.bind(&command(23, true, 16, NO_ITEM_OWNER), 400, |_| panic!(
                "invalid slot"
            ))
        );
        assert!(
            !hotkeys.bind(&command(23, true, 0xffff, NO_ITEM_OWNER), 400, |_| panic!(
                "invalid full slot word"
            ))
        );
        for skill in [23, 401] {
            assert!(!hotkeys.bind(&command(skill, false, 3, 1), 400, |_| panic!(
                "item-backed commands are unsupported"
            )));
        }
        assert_eq!(&hotkeys.image()[..], &baseline[HOTKEYS]);
        assert!(Hotkeys::read(&baseline[..HOTKEYS.end - 1]).is_err());
    }
}
