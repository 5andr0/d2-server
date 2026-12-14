use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::RoomIdentity;
use crate::multi_peer::{Peer, PeerReply};

#[derive(Default)]
pub(super) struct RoomDelta {
    pub(super) entered: Vec<RoomIdentity>,
    pub(super) exited: Vec<RoomIdentity>,
}

impl RoomDelta {
    fn into_edges(self) -> impl Iterator<Item = RoomEdge> {
        self.entered
            .into_iter()
            .map(RoomEdge::Enter)
            .chain(self.exited.into_iter().map(RoomEdge::Exit))
    }

    pub(super) fn into_packets(self) -> impl Iterator<Item = ServerMessage> {
        self.into_edges().map(RoomEdge::map_packet)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RoomEdge {
    Enter(RoomIdentity),
    Exit(RoomIdentity),
}

impl RoomEdge {
    fn map_packet(self) -> ServerMessage {
        match self {
            Self::Enter(room) => room.reveal(),
            Self::Exit(room) => room.hide(),
        }
    }
}

pub(super) struct RoomReply {
    pub(super) reply: PeerReply,
    pub(super) edge: Option<RoomEdge>,
    /// Send dirty updates from the previous neighborhood before changing rooms.
    pub(super) previous_room_update: bool,
}

/// Stage a single ready recipient's observations before queueing its writer batch.
pub(super) struct RoomEgress {
    peer: Peer,
    previous_room_deletes: Vec<s2c::RemoveUnit>,
    previous_room_updates: Vec<ServerMessage>,
    rooms: Vec<(RoomEdge, Vec<ServerMessage>)>,
    ordinary: Vec<ServerMessage>,
}

impl RoomEgress {
    pub(super) fn new(peer: Peer, delta: RoomDelta) -> Self {
        Self {
            peer,
            previous_room_deletes: Vec::new(),
            previous_room_updates: Vec::new(),
            rooms: delta.into_edges().map(|edge| (edge, Vec::new())).collect(),
            ordinary: Vec::new(),
        }
    }

    /// World removal for a unit this recipient previously knew.
    pub(super) fn push_previous_room_delete(&mut self, removal: s2c::RemoveUnit) {
        self.previous_room_deletes.push(removal);
    }

    /// Send dirty units from the previous neighborhood after room deletions and before revealing
    /// or hiding rooms.
    pub(super) fn push_previous_room_update(&mut self, message: ServerMessage) {
        self.previous_room_updates.push(message);
    }

    /// Recover this recipient's previous subscription from the committed room diff.
    pub(super) fn previously_visible(&self, room: RoomIdentity, visible: bool) -> bool {
        let changed = if visible {
            RoomEdge::Enter(room)
        } else {
            RoomEdge::Exit(room)
        };
        visible ^ self.rooms.iter().any(|(edge, _)| *edge == changed)
    }

    pub(super) fn record_count(&self) -> usize {
        self.previous_room_deletes.len()
            + self.previous_room_updates.len()
            + self
                .rooms
                .iter()
                .map(|(_, records)| 1 + records.len())
                .sum::<usize>()
            + self.ordinary.len()
    }

    pub(super) fn push(&mut self, edge: Option<RoomEdge>, message: ServerMessage) {
        if let Some(edge) = edge
            && let Some((_, residents)) = self.rooms.iter_mut().find(|(room, _)| *room == edge)
        {
            residents.push(message);
        } else {
            self.ordinary.push(message);
        }
    }

    pub(super) fn append_to(self, replies: &mut Vec<PeerReply>) {
        let to = self.peer.connection;
        let mut append = |message| replies.push(PeerReply { to, message });
        for removal in self.previous_room_deletes {
            append(ServerMessage::RemoveUnit(removal));
        }
        self.previous_room_updates.into_iter().for_each(&mut append);
        for (edge, residents) in self.rooms {
            let room = edge.map_packet();
            match edge {
                RoomEdge::Enter(_) => {
                    append(room);
                    residents.into_iter().for_each(&mut append);
                }
                RoomEdge::Exit(_) => {
                    residents.into_iter().for_each(&mut append);
                    append(room);
                }
            }
        }
        self.ordinary.into_iter().for_each(append);
    }
}

#[cfg(test)]
mod tests {
    use d2_gs::d2gs_messages::s2c;

    use super::*;
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    fn room(x: u16) -> RoomIdentity {
        RoomIdentity {
            area: 1,
            tile: [x, 23],
        }
    }

    fn remove(unit_type: u8, unit_id: u32) -> ServerMessage {
        ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type, unit_id })
    }

    fn assigned(unit_id: u32) -> ServerMessage {
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id,
            ..Default::default()
        })
    }

    fn peer(connection: u64) -> Peer {
        Peer {
            identity: PeerIdentity(1),
            connection: ConnectionId(connection),
        }
    }

    #[test]
    fn only_matching_residents_bracket_each_room_packet() {
        let [entered_a, entered_b, exited_a, exited_b] = [room(17), room(18), room(20), room(21)];
        let recipient = peer(41);
        let mut egress = RoomEgress::new(
            recipient,
            RoomDelta {
                entered: vec![entered_a, entered_b],
                exited: vec![exited_a, exited_b],
            },
        );
        egress.push(None, remove(0, 7));
        egress.push(Some(RoomEdge::Exit(exited_b)), remove(0, 2));
        egress.push(Some(RoomEdge::Enter(entered_b)), assigned(4));
        egress.push(Some(RoomEdge::Exit(entered_a)), remove(1, 8));
        egress.push(Some(RoomEdge::Enter(entered_a)), assigned(3));
        egress.push(Some(RoomEdge::Exit(exited_b)), remove(1, 9));
        egress.push(Some(RoomEdge::Enter(room(40))), assigned(5));
        egress.push_previous_room_delete(s2c::RemoveUnit {
            unit_type: 1,
            unit_id: 10,
        });
        egress.push_previous_room_update(assigned(6));

        let mut replies = Vec::new();
        egress.append_to(&mut replies);
        assert!(replies.iter().all(|reply| reply.to == recipient.connection));
        assert_eq!(
            replies
                .into_iter()
                .map(|reply| reply.message)
                .collect::<Vec<_>>(),
            [
                remove(1, 10),
                assigned(6),
                entered_a.reveal(),
                assigned(3),
                entered_b.reveal(),
                assigned(4),
                exited_a.hide(),
                remove(0, 2),
                remove(1, 9),
                exited_b.hide(),
                remove(0, 7),
                remove(1, 8),
                assigned(5),
            ]
        );
    }

    #[test]
    fn room_only_and_unchanged_views_keep_their_own_output() {
        let enter = room(17);
        let exit = room(20);
        let delta = || RoomDelta {
            entered: vec![enter],
            exited: vec![exit],
        };
        let expected = [enter.reveal(), exit.hide()];
        assert_eq!(delta().into_packets().collect::<Vec<_>>(), expected);

        let moving = peer(41);
        let unchanged = peer(42);
        let room_only = RoomEgress::new(moving, delta());
        let mut ordinary = RoomEgress::new(unchanged, RoomDelta::default());
        ordinary.push(Some(RoomEdge::Exit(exit)), remove(0, 7));
        ordinary.push(None, assigned(8));
        let mut replies = Vec::new();
        room_only.append_to(&mut replies);
        ordinary.append_to(&mut replies);
        assert_eq!(
            replies
                .into_iter()
                .map(|reply| (reply.to, reply.message))
                .collect::<Vec<_>>(),
            [
                (moving.connection, enter.reveal()),
                (moving.connection, exit.hide()),
                (unchanged.connection, remove(0, 7)),
                (unchanged.connection, assigned(8)),
            ]
        );
    }
}
