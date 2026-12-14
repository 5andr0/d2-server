use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
};

use crate::multi_peer::{Peer, PeerReply};
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket, world_objects::UNIT_OBJECT};

use super::{
    RoomIdentity,
    room_egress::{RoomEdge, RoomReply},
    shared_frame::SharedFrame,
};

#[derive(Clone, Copy)]
pub(super) struct LatchViewer {
    pub(super) peer: Peer,
    pub(super) sees_room: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Neutral,
    Operating,
    Opened { at: u64 },
    Closed,
}

impl Mode {
    fn wire(self) -> u8 {
        match self {
            Self::Neutral | Self::Closed => 0,
            Self::Operating => 1,
            Self::Opened { .. } => 2,
        }
    }
}

#[derive(Clone, Copy)]
struct Advertisement {
    peer: Peer,
    closed_queued: bool,
}

struct SoundCue {
    after: NonZeroU64,
    sound: u16,
    consumed: bool,
}

#[derive(Clone, Copy)]
struct StagedFrame {
    now: u64,
    opening_started: bool,
}

/// One authored object that changes cell blocking before movement and reports to ready viewers.
pub(super) struct RoomLatch {
    room: RoomIdentity,
    position: [u16; 2],
    unit_id: NonZeroU32,
    class_id: u16,
    open_after: NonZeroU64,
    complete_after: u64,
    close_after: Option<NonZeroU64>,
    mode: Mode,
    origin: Option<u64>,
    advertised: [Option<Advertisement>; 2],
    sound_cue: Option<SoundCue>,
    clock: SharedFrame,
    pending: Option<StagedFrame>,
}

impl RoomLatch {
    pub(super) fn new(
        room: RoomIdentity,
        position: [u16; 2],
        unit_id: NonZeroU32,
        class_id: u16,
        open_after: NonZeroU64,
        animation_frames: u64,
    ) -> io::Result<Self> {
        let complete_after = open_after
            .get()
            .checked_add(animation_frames)
            .and_then(|duration| duration.checked_add(1))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "latch frame duration overflow")
            })?;
        Ok(Self {
            room,
            position,
            unit_id,
            class_id,
            open_after,
            complete_after,
            close_after: None,
            mode: Mode::Neutral,
            origin: None,
            advertised: [None; 2],
            sound_cue: None,
            clock: SharedFrame::default(),
            pending: None,
        })
    }

    pub(super) fn configure_close(&mut self, delay: NonZeroU64) -> io::Result<()> {
        if self.close_after.is_some() || self.origin.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared latch close must be configured once before arming",
            ));
        }
        self.complete_after
            .checked_add(delay.get())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "latch frame duration overflow")
            })?;
        self.close_after = Some(delay);
        Ok(())
    }

    pub(super) fn configure_sound(&mut self, after: NonZeroU64, sound: u16) -> io::Result<()> {
        if self.sound_cue.is_some() || self.origin.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared latch sound must be configured once before arming",
            ));
        }
        self.sound_cue = Some(SoundCue {
            after,
            sound,
            consumed: false,
        });
        Ok(())
    }

    pub(super) fn is_sound_cue(&self, message: &ServerMessage) -> bool {
        matches!(message, ServerMessage::PlaySound(sound)
            if sound.unit_type == UNIT_OBJECT
                && sound.unit_id == self.unit_id.get()
                && self.sound_cue.as_ref().is_some_and(|cue| sound.sound == cue.sound))
    }

    pub(super) fn room(&self) -> RoomIdentity {
        self.room
    }

    pub(super) fn blocked_point(&self) -> Option<[u16; 2]> {
        matches!(self.mode, Mode::Neutral | Mode::Closed).then_some(self.position)
    }

    /// Stage the frame before movement and report whether its label was accepted.
    pub(super) fn begin_frame(&mut self, frame: u32) -> io::Result<bool> {
        let Some(now) = self.clock.observe(frame)? else {
            return Ok(false);
        };
        let previous = self.mode;
        if let Some(origin) = self.origin {
            let elapsed = now - origin;
            // If labels skip both edges, publish current state without replaying Operating.
            self.mode = match previous {
                Mode::Neutral | Mode::Operating if elapsed >= self.complete_after => {
                    Mode::Opened { at: now }
                }
                Mode::Neutral if elapsed >= self.open_after.get() => Mode::Operating,
                _ => previous,
            };
        }
        self.pending = Some(StagedFrame {
            now,
            opening_started: previous == Mode::Neutral && self.mode == Mode::Operating,
        });
        Ok(true)
    }

    /// Check the authoritative placements before movement on the new frame.
    pub(super) fn close_if_due(&mut self, occupied: impl FnOnce(RoomIdentity, [u16; 2]) -> bool) {
        if let (Mode::Opened { at }, Some(delay), Some(staged)) =
            (self.mode, self.close_after, self.pending)
            && staged.now - at >= delay.get()
            && !occupied(self.room, self.position)
        {
            self.mode = Mode::Closed;
        }
    }

    /// Consume the cue on its first due frame, before replacing the advertised viewers.
    pub(super) fn take_sound_cue(
        &mut self,
        frame: u32,
        viewers: [Option<LatchViewer>; 2],
    ) -> [Option<PeerReply>; 2] {
        let (Some(staged), Some(origin), Some(cue)) =
            (self.pending, self.origin, self.sound_cue.as_mut())
        else {
            return [None, None];
        };
        if staged.now as u32 != frame || cue.consumed || staged.now - origin < cue.after.get() {
            return [None, None];
        }
        cue.consumed = true;
        let sound = cue.sound;
        std::array::from_fn(|seat| {
            let viewer = viewers[seat]?;
            let known =
                self.advertised[seat].is_some_and(|advertised| advertised.peer == viewer.peer);
            (viewer.sees_room && known).then_some(PeerReply {
                to: viewer.peer.connection,
                message: ServerMessage::PlaySound(s2c::PlaySound {
                    unit_type: UNIT_OBJECT,
                    unit_id: self.unit_id.get(),
                    sound,
                }),
            })
        })
    }

    /// Confirm the audience after movement. Arm on the first frame with any ready viewer.
    pub(super) fn observe(
        &mut self,
        frame: u32,
        viewers: [Option<LatchViewer>; 2],
    ) -> [Option<RoomReply>; 2] {
        let Some(staged) = self.pending.filter(|pending| pending.now as u32 == frame) else {
            return [None, None];
        };
        self.pending = None;
        if viewers.iter().flatten().any(|viewer| viewer.sees_room) {
            self.origin.get_or_insert(staged.now);
        }

        std::array::from_fn(|seat| {
            let previous = self.advertised[seat].take();
            let viewer = viewers[seat]?;
            let known = previous.filter(|previous| previous.peer == viewer.peer);
            self.advertised[seat] = viewer.sees_room.then(|| {
                known.unwrap_or(Advertisement {
                    peer: viewer.peer,
                    closed_queued: self.mode == Mode::Closed,
                })
            });
            let unit_id = self.unit_id.get();
            let (message, edge) = match (known.is_some(), viewer.sees_room) {
                (false, true) => (
                    ServerMessage::WorldObject(s2c::WorldObject {
                        unit_type: UNIT_OBJECT,
                        unit_id,
                        object: self.class_id,
                        x: self.position[0],
                        y: self.position[1],
                        object_param: self.mode.wire(),
                        interact_type: 0,
                    }),
                    Some(RoomEdge::Enter(self.room)),
                ),
                (true, false) => (
                    ServerMessage::RemoveUnit(s2c::RemoveUnit {
                        unit_type: UNIT_OBJECT,
                        unit_id,
                    }),
                    Some(RoomEdge::Exit(self.room)),
                ),
                (true, true) if staged.opening_started => (self.state_update(), None),
                _ => return None,
            };
            Some(RoomReply {
                reply: PeerReply {
                    to: viewer.peer.connection,
                    message,
                },
                edge,
                previous_room_update: false,
            })
        })
    }

    /// Admit the close update once the host has space for this exact viewer.
    pub(super) fn take_close_update(&mut self, seat: usize, peer: Peer) -> Option<PeerReply> {
        let advertised = self.advertised[seat].as_mut()?;
        if advertised.peer != peer || advertised.closed_queued || self.mode != Mode::Closed {
            return None;
        }
        advertised.closed_queued = true;
        Some(PeerReply {
            to: peer.connection,
            message: self.state_update(),
        })
    }

    fn state_update(&self) -> ServerMessage {
        ServerMessage::Cast(CastPacket::ObjectState {
            unit_type: UNIT_OBJECT,
            unit_id: self.unit_id.get(),
            message: 3,
            targetable: false,
            anim_mode: u32::from(self.mode.wire()),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    use super::*;

    const ROOM: RoomIdentity = RoomIdentity {
        area: 1,
        tile: [17, 23],
    };
    const POSITION: [u16; 2] = [88, 117];
    const UNIT_ID: NonZeroU32 = NonZeroU32::new(0x1122_3344).unwrap();
    const NEUTRAL: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 0, 0,
    ];
    const OPERATING: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 1, 0,
    ];
    const OPENED: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 2, 0,
    ];
    const OPENING_UPDATE: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
    const WITHDRAWAL: [u8; 6] = [0x0a, 2, 0x44, 0x33, 0x22, 0x11];

    fn latch(animation_frames: u64) -> io::Result<RoomLatch> {
        RoomLatch::new(
            ROOM,
            POSITION,
            UNIT_ID,
            0x1234,
            NonZeroU64::MIN,
            animation_frames,
        )
    }

    fn viewer(seat: u16, connection: u64, sees_room: bool) -> Option<LatchViewer> {
        Some(LatchViewer {
            peer: Peer {
                identity: PeerIdentity(seat),
                connection: ConnectionId(connection),
            },
            sees_room,
        })
    }

    fn expect(reply: Option<RoomReply>, connection: u64, edge: Option<RoomEdge>, bytes: &[u8]) {
        let reply = reply.unwrap();
        assert_eq!(reply.reply.to, ConnectionId(connection));
        assert_eq!(reply.edge, edge);
        assert_eq!(reply.reply.message.encode().as_slice(), bytes);
    }

    #[test]
    fn latch_releases_before_movement_and_completes_quietly_across_frame_wrap() {
        let mut latch = latch(1).unwrap();
        let a = viewer(1, 41, true);
        let b = viewer(2, 42, true);
        let replacement = viewer(2, 43, true);
        let replacement_hidden = viewer(2, 43, false);
        let enter = Some(RoomEdge::Enter(latch.room()));
        let exit = Some(RoomEdge::Exit(latch.room()));

        latch.begin_frame(u32::MAX - 2).unwrap();
        assert!(
            latch
                .observe(u32::MAX - 2, [None; 2])
                .iter()
                .all(Option::is_none)
        );
        latch.begin_frame(u32::MAX - 1).unwrap();
        assert_eq!(latch.blocked_point(), Some(POSITION));
        let [first, second] = latch.observe(u32::MAX - 1, [a, b]);
        expect(first, 41, enter, &NEUTRAL);
        expect(second, 42, enter, &NEUTRAL);

        latch.begin_frame(u32::MAX).unwrap();
        assert_eq!(latch.blocked_point(), None);
        assert!(latch.observe(0, [a, b]).iter().all(Option::is_none));
        let [first, second] = latch.observe(u32::MAX, [a, replacement]);
        expect(first, 41, None, &OPENING_UPDATE);
        expect(second, 43, enter, &OPERATING);
        latch.begin_frame(u32::MAX).unwrap();
        assert!(
            latch
                .observe(u32::MAX, [a, replacement])
                .iter()
                .all(Option::is_none)
        );

        latch.begin_frame(0).unwrap();
        let [first, second] = latch.observe(0, [a, replacement_hidden]);
        assert!(first.is_none());
        expect(second, 43, exit, &WITHDRAWAL);

        let late = viewer(2, 44, true);
        latch.begin_frame(1).unwrap();
        let [first, second] = latch.observe(1, [a, late]);
        assert!(first.is_none());
        expect(second, 44, enter, &OPENED);
        latch.begin_frame(2).unwrap();
        assert!(latch.observe(2, [a, late]).iter().all(Option::is_none));
    }

    #[test]
    fn latch_coalesces_skipped_edges_and_rejects_an_overflowing_duration() {
        assert_eq!(
            latch(u64::MAX).err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        let mut latch = latch(1).unwrap();
        let a = viewer(1, 41, true);
        latch.begin_frame(10).unwrap();
        let [first, _] = latch.observe(10, [a, None]);
        expect(first, 41, Some(RoomEdge::Enter(ROOM)), &NEUTRAL);

        latch.begin_frame(13).unwrap();
        assert_eq!(latch.blocked_point(), None);
        let [first, second] = latch.observe(13, [a, viewer(2, 42, true)]);
        assert!(first.is_none());
        expect(second, 42, Some(RoomEdge::Enter(ROOM)), &OPENED);
    }
}
