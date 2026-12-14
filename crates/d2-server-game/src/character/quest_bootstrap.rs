use d2_save::save_header::SAVED_ACT_BANK_OFFSET;

use super::{
    CharacterAdmission, CharacterSave, CharacterSlot, CharacterValidation, NORMAL_DIFFICULTY,
    PairedCharacterAdmission, PreparedOwnerRoom, ServerMessage, ValidatedCharacter, io,
    read_waypoint_history, s2c,
};

const RADAMENT_WORD: usize = 9;
const RADAMENT_PICK: usize = 9;
const COMPLETED: u16 = 1;
const FINISHED_IN_PREVIOUS_GAME: u16 = 1 << 15;
const JUST_COMPLETED: u16 = 1 << 13;

/// This game owns the first accepted owner's picks and game flags through detach.
#[derive(Clone, Copy, Default)]
pub(super) enum QuestGame {
    #[default]
    Off,
    Unpicked,
    Picked {
        picks: [u8; 37],
        flags: [u16; 48],
    },
    // An ordinary admission outside this projection may run other startup callbacks.
    OutsideDomain,
}

impl QuestGame {
    pub(super) fn stage(
        self,
        save: &CharacterSave,
        validated: &ValidatedCharacter<'_>,
        difficulty: u8,
    ) -> Self {
        if matches!(self, Self::Off | Self::OutsideDomain) {
            return self;
        }
        let bank = usize::from(difficulty);
        let words = &validated.quest_records[bank];
        let authored = !save.is_expansion()
            && matches!(save.bytes[SAVED_ACT_BANK_OFFSET + bank], 0 | 0x80)
            && save.bytes[0xaf..0xbf].iter().all(|&byte| byte == 0)
            && save.bytes.get(validated.sections.items_offset..) == Some(b"JM\0\0JM\0\0")
            && validated.npc_introductions.primary[bank] == [0; 8]
            && validated.npc_introductions.secondary[bank] == [0; 8]
            && read_waypoint_history(&save.bytes, bank) == Some([0x0102, 0, 0, 0, 0, 0, 0, 0])
            && words.iter().enumerate().all(|(index, &word)| {
                word == 0 || (index == RADAMENT_WORD && matches!(word, COMPLETED | 0x6001))
            });
        if !authored {
            return Self::OutsideDomain;
        }

        if matches!(self, Self::Picked { .. }) {
            return self;
        }
        let mut picks = [1; 37];
        let mut flags = [0; 48];
        if words[RADAMENT_WORD] & COMPLETED != 0 {
            // Default first-entry carryover followed by Radament event 13 with step 5 clear.
            picks[RADAMENT_PICK] = 0;
            flags[RADAMENT_WORD] = FINISHED_IN_PREVIOUS_GAME | JUST_COMPLETED;
        }
        Self::Picked { picks, flags }
    }

    pub(super) fn append_messages(&self, owner: &[u16; 48], packets: &mut Vec<ServerMessage>) {
        let Self::Picked { picks, flags } = self else {
            return;
        };
        let bytes = |words: &[u16; 48]| words.iter().flat_map(|word| word.to_le_bytes()).collect();
        packets.extend([
            ServerMessage::QuestIntroFlags(s2c::QuestIntroFlags {
                flags: picks.to_vec(),
            }),
            ServerMessage::QuestInfo(s2c::QuestInfo {
                unit_type: 6,
                unit_id: 0,
                terminate_type: 0,
                data: bytes(owner),
            }),
            ServerMessage::GameQuestInfo(s2c::GameQuestInfo { data: bytes(flags) }),
        ]);
    }

    pub(super) fn publishes(&self) -> bool {
        matches!(self, Self::Picked { .. })
    }

    /// The authored Act I resident recognizes a returning player who completed
    /// Radament in this difficulty. The picked game and the owner's restored
    /// flags are independent inputs to this authored active filter.
    pub(super) fn recognizes_returning_owner(&self, player: &super::UnplacedPlayer) -> bool {
        self.publishes()
            && player.quest_records[usize::from(NORMAL_DIFFICULTY)][RADAMENT_WORD] & COMPLETED != 0
    }
}

impl CharacterAdmission {
    pub(crate) fn enable_authored_quest_bootstrap(&mut self) -> io::Result<()> {
        self.slot.check_authored_quest_room(
            &self.validation,
            self.owner_room.as_ref(),
            self.difficulty,
            self.realm_ladder,
        )?;
        if matches!(self.quest_game, QuestGame::Off) {
            self.quest_game = QuestGame::Unpicked;
        }
        Ok(())
    }
}

impl PairedCharacterAdmission {
    pub(crate) fn enable_authored_quest_bootstrap(&mut self) -> io::Result<()> {
        for (seat, slot) in self.slots.iter().enumerate() {
            slot.check_authored_quest_room(
                &self.validation,
                self.owner_rooms.as_ref().map(|rooms| &rooms[seat]),
                NORMAL_DIFFICULTY,
                None,
            )?;
        }
        if matches!(self.quest_game, QuestGame::Off) {
            self.quest_game = QuestGame::Unpicked;
        }
        Ok(())
    }
}

impl CharacterSlot {
    fn check_authored_quest_room(
        &self,
        validation: &CharacterValidation,
        room: Option<&PreparedOwnerRoom>,
        difficulty: u8,
        realm_ladder: Option<bool>,
    ) -> io::Result<()> {
        if let Some(room) = room {
            let town = validation
                .levels
                .starting_town(&self.save.bytes, difficulty)?;
            self.check_prepared_bootstrap(
                validation,
                room,
                &town,
                room.resolve(&town)?,
                difficulty,
                realm_ladder,
                QuestGame::Unpicked,
            )?;
        }
        Ok(())
    }
}
