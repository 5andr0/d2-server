use std::{io, ops::RangeInclusive};

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{
    DEAD_STATUS, PLAYER_UNIT_TYPE, PairedCharacterAdmission, PairedEncounter, PeerSnapshot,
    PreparedOwnerRoom,
};
use crate::multi_peer::{Peer, PeerReply};

// Validate the numeric event sound independently of installed audio assets.
const CHARACTER_PHRASES: RangeInclusive<u16> = 0x19..=0x20;

impl PairedCharacterAdmission {
    pub(crate) fn configure_player_emotes(&mut self) -> io::Result<()> {
        let rooms = self
            .owner_rooms
            .as_mut()
            .filter(|rooms| {
                rooms
                    .iter()
                    .all(|room| room.complete_neighborhood && room.prepared.act.is_some())
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "player emotes require a complete prepared pair and act",
                )
            })?;
        if rooms.iter().any(|room| room.player_emotes_enabled)
            || self.slots.iter().any(|slot| slot.player.is_some())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "player emotes must be configured once before admission",
            ));
        }
        for room in rooms {
            room.player_emotes_enabled = true;
        }
        Ok(())
    }

    pub(super) fn stage_player_emote(&mut self, peer: Peer, sound: u16) {
        if !CHARACTER_PHRASES.contains(&sound) {
            return;
        }
        let Some(seat) = self.ready_seat(peer) else {
            return;
        };
        // Qualify the save at entry and use the generation-bound encounter's
        // committed owner life when that producer is active.
        if self.slots[seat].save.status & DEAD_STATUS != 0
            || matches!(&self.shared_encounter, Some(PairedEncounter::OwnerBound(encounter))
                if encounter.owner_has_zero_life(peer))
        {
            return;
        }
        let room = &mut self.owner_rooms.as_mut().expect("ready seat has a room")[seat];
        if room.player_emotes_enabled {
            let owner = room.occupant.as_mut().expect("ready room has an owner");
            // Suppress a second phrase until the room update delivers the pending sound.
            owner.pending_player_emote.get_or_insert(sound);
        }
    }

    pub(super) fn is_player_emote_reply(&self, message: &ServerMessage) -> bool {
        matches!(message, ServerMessage::PlaySound(sound)
            if sound.unit_type == PLAYER_UNIT_TYPE && CHARACTER_PHRASES.contains(&sound.sound))
            && self
                .owner_rooms
                .as_ref()
                .is_some_and(|rooms| rooms[0].player_emotes_enabled)
    }
}

pub(super) fn observe(
    rooms: &mut [PreparedOwnerRoom; 2],
    snapshots: [Option<PeerSnapshot<'_>>; 2],
    sibling_visible: bool,
    mut spare: [usize; 2],
    replies: &mut Vec<PeerReply>,
) {
    for (speaker, room) in rooms.iter_mut().enumerate() {
        let Some(sound) = room
            .occupant
            .as_mut()
            .and_then(|owner| owner.pending_player_emote.take())
        else {
            continue;
        };
        // The ready snapshot belongs to this exact occupant. Taking the cue
        // even on a missed observation prevents delivery to a later generation.
        let Some(subject) = snapshots[speaker] else {
            continue;
        };
        for (seat, viewer) in snapshots.iter().enumerate() {
            let Some(viewer) = viewer else { continue };
            if (seat == speaker || sibling_visible) && spare[seat] > 0 {
                replies.push(PeerReply {
                    to: viewer.peer.connection,
                    message: ServerMessage::PlaySound(s2c::PlaySound {
                        unit_type: PLAYER_UNIT_TYPE,
                        unit_id: subject.unit_id.get(),
                        sound,
                    }),
                });
                spare[seat] -= 1;
            }
        }
    }
}
