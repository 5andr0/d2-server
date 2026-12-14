use std::io;

use crate::unit_timers::{DelayedUnitTimers, TimerError, TimerFamily, UnitTimer};

use super::{
    CharacterSlot, PairedCharacterAdmission, PairedEncounter, PairedRoomResident, Peer, PeerReply,
    PreparedOwnerRoom, PreparedRoomTopology, QuestGame, RoomIdentity, ServerMessage, UNIT_MONSTER,
    room_in_view,
    room_resident::{ResidentIdentity, RoomResident},
    s2c,
};

const RETURNING_PLAYER_RESIDENT: u16 = 0x1234;
const AI_THINK: u8 = 2;

enum Think {
    AwaitingReveal,
    Scheduled(u64),
    Invalid(TimerError),
    Finished,
}

pub(super) struct QuestPrompt {
    size_x: u8,
    think: Think,
    timers: DelayedUnitTimers<ResidentIdentity, ()>,
    selected: Option<DirectedPrompt>,
}

struct DirectedPrompt {
    frame: u32,
    peer: Peer,
    publication: u64,
    packet: s2c::NpcWantsInteract,
}

fn candidate(
    slot: &CharacterSlot,
    room: &PreparedOwnerRoom,
    game: &QuestGame,
    npc: [u16; 2],
    size_x: u8,
) -> Option<(Peer, RoomIdentity)> {
    let player = slot.player.as_ref()?;
    let owner = room.placed_owner()?;
    if !owner.belongs_to(player) || !game.recognizes_returning_owner(player) {
        return None;
    }
    // Subtract the scanning unit's full size from each axis.
    let [dx, dy] = std::array::from_fn(|axis| {
        u32::from(
            npc[axis]
                .abs_diff(owner.placement.position[axis])
                .saturating_sub(u16::from(size_x)),
        )
    });
    (dx.max(dy) + dx.min(dy) / 2 <= 15).then_some((player.peer?, owner.revealed_center))
}

impl QuestPrompt {
    pub(super) fn first_assignment(&mut self, since: u64, unit: ResidentIdentity) {
        if !matches!(self.think, Think::AwaitingReveal) {
            return;
        }
        // Reveal the room before publishing its neutral monster. Schedule a kind-2 think timer two
        // frames later.
        let frame = since as i32;
        let timer = UnitTimer {
            family: TimerFamily::Monster,
            unit,
            kind: AI_THINK,
            arg1: 0,
            arg2: 0,
            callback: (),
        };
        let result = frame
            .checked_add(2)
            .ok_or(TimerError::FrameOverflow)
            .and_then(|due| self.timers.schedule(frame, due, timer));
        self.think = match result {
            Ok(_) => Think::Scheduled(since),
            Err(error) => Think::Invalid(error),
        };
    }

    pub(super) fn advance(
        &mut self,
        frame: u32,
        resident: &RoomResident,
        position: [u16; 2],
        rooms: &[PreparedOwnerRoom; 2],
        slots: &[CharacterSlot; 2],
        game: &QuestGame,
    ) -> io::Result<()> {
        let timer_error =
            |error| io::Error::other(format!("prepared quest prompt timer: {error:?}"));
        self.selected = None;
        let since = match self.think {
            Think::Scheduled(since) => since,
            Think::Invalid(error) => return Err(timer_error(error)),
            _ => return Ok(()),
        };
        let id = resident.identity();
        if resident.observed_since() != Some(since) || frame.wrapping_sub(since as u32) > 2 {
            self.timers.cancel(TimerFamily::Monster, &id, AI_THINK, 0);
            self.think = Think::Finished;
            return Ok(());
        }
        self.timers
            .dispatch(frame as i32, |_, timer| {
                self.think = Think::Finished;
                let topology = &rooms[0].prepared.topology;
                let Some(neighbors) = topology.visible(timer.unit.room, None) else {
                    return;
                };
                let owners: [_; 2] = std::array::from_fn(|seat| {
                    candidate(&slots[seat], &rooms[seat], game, position, self.size_x)
                });
                for room in neighbors {
                    let mut subscribers = owners
                        .iter()
                        .flatten()
                        .filter(|(_, center)| room_in_view(topology, *center, room));
                    let Some(&(peer, _)) = subscribers.next() else {
                        continue;
                    };
                    // Subscriber order depends on client pointers. With two qualifying owners, the
                    // first recipient is unresolved.
                    if subscribers.next().is_none()
                        && let Some(publication) = resident.walk_publication(peer, frame)
                    {
                        self.selected = Some(DirectedPrompt {
                            frame,
                            peer,
                            publication,
                            packet: s2c::NpcWantsInteract {
                                unit_type: UNIT_MONSTER,
                                unit_id: timer.unit.unit_id.get(),
                            },
                        });
                    }
                    break;
                }
            })
            .map_err(timer_error)
    }
}

impl PairedRoomResident {
    pub(super) fn take_quest_prompt(
        &mut self,
        frame: u32,
        ready: [Option<Peer>; 2],
        rooms: [Option<RoomIdentity>; 2],
        topology: &PreparedRoomTopology,
    ) -> Option<(usize, PeerReply)> {
        let DirectedPrompt {
            frame: staged,
            peer,
            publication,
            packet,
        } = self.quest_prompt.as_mut()?.selected.take()?;
        let seat = ready.iter().position(|&ready| ready == Some(peer))?;
        let id = self.resident.identity();
        if staged != frame
            || self.resident.walk_publication(peer, frame) != Some(publication)
            || !room_in_view(topology, rooms[seat]?, id.room)
        {
            return None;
        }
        Some((
            seat,
            PeerReply {
                to: peer.connection,
                message: ServerMessage::NpcWantsInteract(packet),
            },
        ))
    }

    pub(super) fn is_quest_prompt(&self, message: &ServerMessage) -> bool {
        self.quest_prompt.is_some()
            && matches!(message, ServerMessage::NpcWantsInteract(packet)
            if packet.unit_type == UNIT_MONSTER && packet.unit_id == self.resident.identity().unit_id.get())
    }
}

impl PairedCharacterAdmission {
    pub(crate) fn configure_prepared_quest_prompt(&mut self, size_x: u8) -> io::Result<()> {
        let Some(PairedEncounter::Resident(resident)) = &mut self.shared_encounter else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "quest prompt requires a prepared resident",
            ));
        };
        if !matches!(self.quest_game, QuestGame::Unpicked)
            || self.slots.iter().any(|slot| slot.player.is_some())
            || resident.class_id != RETURNING_PLAYER_RESIDENT
            || resident.resident.identity().room.area != 1
            || resident.prompt_radius.is_some()
            || resident.quest_prompt.is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "quest prompt requires pre-admission quest bootstrap and one Act I town resident of class 4660 without another prompt",
            ));
        }
        resident.quest_prompt = Some(QuestPrompt {
            size_x,
            think: Think::AwaitingReveal,
            timers: DelayedUnitTimers::default(),
            selected: None,
        });
        Ok(())
    }
}
