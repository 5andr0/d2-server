//! A class-77 Health Shrine in an authored Act I room. The caller supplies viewer adjacencies, the
//! object GUID counter and the region's object-control seed. This world tracks the shrine and
//! queues room and object packets for two disjoint neighborhoods.

mod object;
mod prepared;
mod visibility;

pub use prepared::PreparedHealthShrine;

use std::collections::BTreeMap;

use d2_gs::d2gs_messages::ServerMessage;

use super::{ObjectRecord, ObjectState, ObjectTimer, RestoreWorld, restore_object};
use crate::{
    accepted_frame::{FrameEffect, MixedAcceptedFrameWorld, run_mixed_accepted_frame},
    multi_peer::{ConnectionId, Peer},
    room_population::{ActiveRoom, LoadedAct, PopulationStep},
    room_retirement::IdleRoomWorld,
    room_untile::{ActSide, DungeonMode, LevelClass, UntileLevel, UntileRoom, can_untile},
    seed::Seed,
    unit_timers::{
        TimerError, UnitTimer,
        mixed::{UnitTimerEdits, UnitTimerQueue},
    },
};
use object::{LINKED_UPDATE, Objects};
use visibility::Viewer;

const ACT: u8 = 0;
const LEVEL: u8 = 2;
const TILE: [u16; 2] = [16, 32];
// Room origins use world subtiles. Packets 0x07 and 0x08 use tiles.
const ROOM_ORIGIN: [i32; 2] = [TILE[0] as i32 * 5, TILE[1] as i32 * 5];
const CLASS: i32 = 77;
const POSITION: [i32; 2] = [ROOM_ORIGIN[0] + 3, ROOM_ORIGIN[1] + 5];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewerState {
    /// The shrine room belongs to the controlled player's committed neighborhood.
    pub adjacent: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidFrame,
    CannotActivate,
    Timer(TimerError),
}

struct Seat {
    generation: ConnectionId,
    viewer: Option<Viewer>,
}

struct World {
    acts: [LoadedAct<u8, [i32; 2]>; 1],
    idle_samples: i32,
    objects: Objects,
    seats: BTreeMap<u16, Seat>,
}

/// One authored room with one eligible object. A live slot represents the room
/// link, the static placement (including collision in all three modes) and the
/// object-table entry. Its inactive record belongs to the game across room unlink.
pub struct ShrineWorld(World);

impl ShrineWorld {
    pub fn new(previous_object_guid: u32, shrine_seed: Seed) -> Self {
        let mut objects = Objects::new(previous_object_guid, shrine_seed, LEVEL);
        objects.spawn(CLASS, POSITION, 0, 0);
        Self(World {
            acts: [LoadedAct {
                id: ACT,
                dirty: false,
                rooms: vec![room(true)],
            }],
            idle_samples: 0,
            objects,
            seats: BTreeMap::new(),
        })
    }

    /// Register an already admitted, writer-ready controlled player outside
    /// the shrine neighborhood. Seat reuse follows explicit unlink.
    pub fn register(&mut self, peer: Peer, player_guid: u32) -> bool {
        if player_guid == u32::MAX
            || self
                .0
                .seats
                .values()
                .filter_map(|s| s.viewer.as_ref())
                .any(|v| v.peer.connection == peer.connection || v.player_guid == player_guid)
            || self
                .0
                .seats
                .get(&peer.identity.0)
                .is_some_and(|s| s.viewer.is_some() || s.generation >= peer.connection)
        {
            return false;
        }
        self.0.seats.insert(
            peer.identity.0,
            Seat {
                generation: peer.connection,
                viewer: Some(Viewer::new(peer, player_guid)),
            },
        );
        true
    }

    pub fn retire_viewer(&mut self, peer: Peer) -> bool {
        let Some(seat) = self.0.seats.get_mut(&peer.identity.0) else {
            return false;
        };
        seat.generation == peer.connection && seat.viewer.take().is_some()
    }

    pub fn set_view(&mut self, peer: Peer, state: ViewerState) -> bool {
        let Some(viewer) = self.0.viewer(peer) else {
            return false;
        };
        viewer.desired = state;
        true
    }

    /// Take this connection's ordered shrine/room contribution exactly once.
    pub fn drain(&mut self, peer: Peer) -> Vec<ServerMessage> {
        self.0
            .viewer(peer)
            .map(|v| std::mem::take(&mut v.outgoing))
            .unwrap_or_default()
    }

    /// Apply the object side of a successful activation before this accepted
    /// frame. Player health, hover text wire output and activation UI are external.
    pub fn activate(&mut self, frame: i32, peer: Peer) -> Result<(), Error> {
        self.0.validate_frame(frame)?;
        let viewer = self.0.viewer(peer).ok_or(Error::CannotActivate)?;
        if !viewer.desired.adjacent {
            return Err(Error::CannotActivate);
        }
        let guid = viewer.known.ok_or(Error::CannotActivate)?;
        let player = viewer.player_guid;
        self.0.objects.activate(frame, guid, player)
    }

    /// Positive, consecutive accepted frames, starting at an arbitrary label.
    pub fn advance(&mut self, frame: i32) -> Result<(), Error> {
        self.0.validate_frame(frame)?;
        if self.0.acts[0].rooms.is_empty()
            && self
                .0
                .seats
                .values()
                .any(|s| s.viewer.as_ref().is_some_and(|v| v.desired.adjacent))
        {
            // At the signed endpoint restore_object cannot schedule frame + 1.
            if frame == i32::MAX
                && self.record().is_some_and(|r| {
                    let deadline = ((r.identity_or_high << 16) | (r.spark_or_low & 0xffff)) as i32;
                    r.saved_frame != 0 && deadline > 0
                })
            {
                return Err(Error::Timer(TimerError::FrameOverflow));
            }
            let act = &mut self.0.acts[0];
            act.rooms.push(room(false));
            act.dirty = true;
            self.0.idle_samples = 0;
        }
        self.0.objects.frame = frame;
        run_mixed_accepted_frame(frame, &mut self.0).map_err(Error::Timer)
    }

    pub fn live(&self) -> Option<&ObjectState> {
        self.0.objects.live.as_ref().map(|s| &s.state)
    }

    pub fn record(&self) -> Option<&ObjectRecord> {
        self.0.objects.records.get(&(ACT, ROOM_ORIGIN))
    }

    pub fn idle_samples(&self) -> Option<i32> {
        self.0.acts[0].rooms.first().map(|_| self.0.idle_samples)
    }

    pub fn timers(&self, guid: u32) -> Vec<ObjectTimer> {
        self.0.objects.timers_for(guid)
    }

    /// Store the activating player's GUID plus one.
    pub fn activator(&self) -> Option<u32> {
        self.0.objects.live.as_ref().and_then(|s| s.activator)
    }

    pub fn bound_shrine_row(&self) -> Option<u8> {
        self.0.objects.live.as_ref().map(|s| s.shrine_row)
    }

    pub fn last_reset(&self) -> Option<(u32, i32)> {
        self.0.objects.last_reset
    }

    pub fn reset_count(&self) -> u32 {
        self.0.objects.reset_count
    }

    /// Primary flags supplied at the most recent spawn.
    pub fn spawn_flag_argument(&self) -> u32 {
        self.0.objects.spawn_flag_argument
    }

    pub fn shrine_seed(&self) -> &Seed {
        &self.0.objects.seed
    }

    /// Mode initialization values (frame count, starting graphics frame, speed).
    pub fn animation(&self) -> Option<(u32, u32, i16)> {
        self.0.objects.live.as_ref().map(|s| s.animation)
    }
}

fn room(processed: bool) -> ActiveRoom<[i32; 2]> {
    ActiveRoom {
        id: ROOM_ORIGIN,
        initialized: true,
        inactive_restore_processed: processed,
    }
}

impl World {
    fn viewer(&mut self, peer: Peer) -> Option<&mut Viewer> {
        self.seats
            .get_mut(&peer.identity.0)?
            .viewer
            .as_mut()
            .filter(|v| v.peer == peer)
    }

    fn validate_frame(&self, frame: i32) -> Result<(), Error> {
        let last = self.objects.frame;
        if frame <= 0 || (last != 0 && last.checked_add(1) != Some(frame)) {
            return Err(Error::InvalidFrame);
        }
        Ok(())
    }
}

impl MixedAcceptedFrameWorld for World {
    type Act = u8;
    type Action = ();

    fn population_parts(
        &mut self,
        _: i32,
    ) -> (
        &mut [LoadedAct<u8, Self::Room>],
        impl FnMut(&u8, &ActiveRoom<Self::Room>, PopulationStep),
    ) {
        let objects = &mut self.objects;
        (
            &mut self.acts,
            move |act: &u8, room: &ActiveRoom<Self::Room>, step| {
                if step == PopulationStep::RestoreInactive
                    && let Some(record) = objects.records.remove(&(*act, room.id))
                {
                    restore_object(record, objects.frame, objects);
                }
            },
        )
    }

    fn mixed_timer_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut UnitTimerQueue<u32, ()>,
        impl FnMut(&mut UnitTimerEdits<'_, u32, ()>, &UnitTimer<u32, Option<()>>),
    ) {
        self.objects.dispatch_parts(frame)
    }

    fn apply(&mut self, _: i32, effect: FrameEffect) {
        match effect {
            FrameEffect::UpdateClients => {
                let live = self.objects.live.as_ref().map(|s| &s.state);
                // Linking this room's only unit for update sets the shared act flag.
                let act_has_first_level = live.is_some_and(|s| s.flags & LINKED_UPDATE != 0);
                for viewer in self.seats.values_mut().filter_map(|s| s.viewer.as_mut()) {
                    viewer.update(live, act_has_first_level);
                }
            }
            FrameEffect::ProcessUnitUpdateFlags => self.objects.clear_update_flags(),
            _ => {}
        }
    }
}

impl IdleRoomWorld for World {
    type Room = [i32; 2];
    type Unit = u32;

    fn first_room(&self, act: usize) -> Option<Self::Room> {
        self.acts.get(act)?.rooms.first().map(|r| r.id)
    }
    fn next_room(&self, _: Self::Room) -> Option<Self::Room> {
        None
    }
    fn has_clients(&self, _: Self::Room) -> bool {
        self.seats
            .values()
            .any(|s| s.viewer.as_ref().is_some_and(|v| v.previous_adjacent))
    }
    fn idle_samples_mut(&mut self, _: Self::Room) -> &mut i32 {
        &mut self.idle_samples
    }

    fn can_untile(&self, _: usize, _: Self::Room) -> bool {
        can_untile(
            Some(ActSide::Server),
            Some(UntileRoom {
                portal_hold: false,
                status: 2,
                level: Some(UntileLevel {
                    dungeon: Some(DungeonMode::Server),
                    class: LevelClass::Ordinary,
                }),
            }),
            std::iter::empty,
        )
        .expect("authored ordinary server room")
    }

    fn first_unit(&self, _: Self::Room) -> Option<Self::Unit> {
        self.objects.live.as_ref().map(|s| s.state.guid)
    }
    fn next_unit(&self, _: Self::Unit) -> Option<Self::Unit> {
        None
    }
    fn save_or_detach(&mut self, guid: Self::Unit) {
        self.objects.retire(guid);
    }
    fn remove_room(&mut self, act: usize, _: Self::Room) {
        self.acts[act].rooms.clear();
    }
}
