use super::*;
use d2_gs::monsters::{ServerUnitId, UnitRef};

const INGRESS: &[u8] = b"\x01\x60\x00\x76\x00";
const BEGIN_A: &[u8] = b"\x0f\x00\x01\x00\x00\x00\x01\x60\x00\x76\x00\x00\x5e\x00\x76\x00";
const INIT_WALK_B: &[u8] = b"\x0f\x00\x01\x00\x00\x00\x01\x60\x00\x76\x00\x00\x5f\x00\x76\x00";
const STOP_B: &[u8] = b"\x0d\x00\x01\x00\x00\x00\x07\x60\x00\x76\x00\x00\x64";
const STOP_ROLLBACK_A: &[u8] = b"\x0d\x00\x01\x00\x00\x00\x07\x5e\x00\x76\x00\x00\x64";
const NEW_OBSERVER_ASSIGN_M: &[u8] = b"\x59\x01\x00\x00\x00\x00\x52\x6f\x6f\x6d\x57\x69\x74\x6e\x65\x73\x73\x00\x00\x00\x00\x00\x5f\x00\x76\x00";
const LOST_OBSERVER_REMOVE_M: &[u8] = b"\x0a\x00\x01\x00\x00\x00";
const OWNER_PREVIOUS_DELETE_OBJECT: &[u8] = b"\x0a\x02\x30\x00\x00\x00";
const OWNER_PREVIOUS_DIRTY_L_PEER: &[u8] = b"\x0d\x00\x02\x00\x00\x00\x07\x21\x00\x85\x00\x00\x64";
const OWNER_REVEAL_R: &[u8] = b"\x07\x1b\x00\x17\x00\x01";
const OWNER_HIDE_L: &[u8] = b"\x08\x03\x00\x17\x00\x01";
const OWNER_REMOVE_L_PEER: &[u8] = b"\x0a\x00\x02\x00\x00\x00";
const OWNER_ASSIGN_R_PEER: &[u8] = b"\x59\x02\x00\x00\x00\x00\x52\x6f\x6f\x6d\x50\x65\x65\x72\x00\x00\x00\x00\x00\x00\x00\x00\x94\x00\x85\x00";
const OWNER_INIT_NEUTRAL_R_PEER: &[u8] = b"\x0d\x00\x02\x00\x00\x00\x07\x94\x00\x85\x00\x00\x64";
const SETTLE: &[u8] = &[1, 94, 0, 118, 0];
const PRECISE_X: [u32; 8] = [
    0x005e8000, 0x005ee000, 0x005f4000, 0x005fa000, 0x00600000, 0x00606000, 0x00608000, 0x00608000,
];
const LEFT: u16 = 3;
const A: u16 = 11;
const B: u16 = 19;
const RIGHT: u16 = 27;
const ALL: [u16; 4] = [LEFT, A, B, RIGHT];
const PAIR: [u16; 2] = [A, B];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum View {
    Common,
    Left,
    Right,
    TwoRooms,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    view: View,
    blocked: bool,
}

fn rid(tile_x: u16) -> RoomIdentity {
    RoomIdentity {
        area: 1,
        tile: [tile_x, 23],
    }
}
fn unit(unit_type: u8, id: u32) -> UnitRef {
    UnitRef {
        unit_type,
        id: ServerUnitId(id),
    }
}
fn player(id: u32) -> UnitRef {
    unit(0, id)
}
fn obj(id: u32) -> UnitRef {
    unit(2, id)
}

impl Case {
    fn rooms(self) -> &'static [u16] {
        if self.view == View::TwoRooms {
            &PAIR
        } else {
            &ALL
        }
    }
    fn observer(self) -> [u16; 2] {
        match self.view {
            View::Common | View::TwoRooms => [103, 133],
            View::Left => [33, 133],
            View::Right => [148, 133],
        }
    }
    fn observer_room(self) -> u16 {
        match self.view {
            View::Common | View::TwoRooms => B,
            View::Left => LEFT,
            View::Right => RIGHT,
        }
    }
    fn witnesses(self) -> bool {
        matches!(self.view, View::Left | View::Right)
    }
    fn expected(self, tick: usize) -> [Vec<&'static [u8]>; 2] {
        let own = match (self.view, self.blocked, tick) {
            (View::Left, false, 2) => vec![
                OWNER_PREVIOUS_DELETE_OBJECT,
                OWNER_PREVIOUS_DIRTY_L_PEER,
                OWNER_REVEAL_R,
                OWNER_REMOVE_L_PEER,
                OWNER_HIDE_L,
            ],
            (View::Right, false, 2) => vec![
                OWNER_REVEAL_R,
                OWNER_ASSIGN_R_PEER,
                OWNER_INIT_NEUTRAL_R_PEER,
                OWNER_HIDE_L,
            ],
            (View::Common, false, 2) => vec![OWNER_REVEAL_R, OWNER_HIDE_L],
            _ => vec![],
        };
        let seen = match (self.view, self.blocked, tick) {
            (View::Common | View::TwoRooms | View::Left, _, 1) => vec![BEGIN_A],
            (View::Left, false, 2) => vec![LOST_OBSERVER_REMOVE_M, OWNER_PREVIOUS_DELETE_OBJECT],
            (View::Right, false, 2) => vec![NEW_OBSERVER_ASSIGN_M, INIT_WALK_B],
            (View::Common | View::TwoRooms | View::Left, true, 2) => vec![STOP_ROLLBACK_A],
            (View::Common | View::TwoRooms | View::Right, false, 6) => vec![STOP_B],
            _ => vec![],
        };
        [own, seen]
    }
}

fn selected(bytes: &[u8]) -> bool {
    matches!(
        bytes[0],
        0x07 | 0x08 | 0x0a | 0x0d | 0x0f | 0x10 | 0x15 | 0x16 | 0x59
    )
}

fn open_border(
    floor: &FloorFixture,
    case: Case,
) -> ([AuthorizedPeer; 2], PairedCharacterAdmission) {
    use crate::archive_admission::InstalledNeighborhoods;
    use crate::preset_resources::{room_graph::RoomId};
    let paths = floor.paths();
    let mut archives = DataSource::open_legacy(floor.archives.path(), false).unwrap();
    let slabs = case
        .rooms()
        .iter()
        .map(|&tx| ([tx, 23], vec![0u16; 1600]))
        .collect();
    let result = PairedCharacterAdmission::open_with_ordinary_walk_rooms(
        paths.each_ref().map(|p| p.as_path()),
        HASH,
        TOKEN,
        &mut archives,
        ACT,
        [[93, 118], case.observer()],
        slabs,
    )
    .unwrap();
    let world = result.1.walk_rooms.as_ref().unwrap();
    let id = |tile_x: u16| RoomId {
        level: 1,
        room: usize::from(tile_x / 8),
    };
    for &tile in case.rooms() {
        let expected: Vec<_> = case
            .rooms()
            .iter()
            .copied()
            .filter(|&other| tile.abs_diff(other) <= 8)
            .map(id)
            .collect();
        let (logical, active) = world.neighbors(id(tile)).unwrap();
        assert_eq!(logical, expected.as_slice());
        assert_eq!(active, expected.as_slice());
    }
    result
}

// Add independent entries to the update chain once both joins have drained. Objects carry no
// collision in this test.
fn seed_chains(app: &mut PairedCharacterAdmission, case: Case) {
    if !case.witnesses() {
        return;
    }
    let world = app.walk_rooms.as_mut().unwrap();
    let a = world.room_mut(rid(A));
    assert_eq!(a.residents, [player(1)]);
    a.residents.insert(0, obj(0x34));
    a.residents.push(obj(0x12));
    let b = world.room_mut(rid(B));
    assert!(b.residents.is_empty());
    b.residents.extend([obj(0x56), obj(0x24)]);
}

fn prepare_second_timer(app: &mut PairedCharacterAdmission, case: Case) {
    let world = app.walk_rooms.as_mut().unwrap();
    // A unit can remain linked without requesting an update. Moving rooms must remove the old link
    // even without a new movement mode.
    let old = &mut world.room_mut(rid(A)).dirty;
    if !old.contains(&player(1)) {
        old.insert(0, player(1));
    }
    assert_eq!(old.iter().filter(|&&u| u == player(1)).count(), 1);
    if case.view == View::Left && !case.blocked {
        world.room_mut(rid(LEFT)).deletes.push(obj(0x30));
        world.mark_mode_dirty(rid(LEFT), player(2));
    }
    if case.blocked {
        let room = &app.owner_rooms.as_ref().unwrap()[0];
        let mut slabs = room
            .ordinary_walk
            .as_ref()
            .unwrap()
            .collision
            .lock()
            .unwrap();
        let terrain = slabs.terrain_mut([96, 118]).unwrap();
        assert_eq!(*terrain, 0);
        *terrain |= 1;
    }
}

#[track_caller]
fn inspect(app: &PairedCharacterAdmission, case: Case, tick: usize, after_view: bool) {
    let crossed = !case.blocked && tick >= 2;
    let refused = case.blocked && tick >= 2;
    let active = tick < if case.blocked { 2 } else { 6 };
    let x = if refused {
        PRECISE_X[0]
    } else {
        PRECISE_X[tick]
    };
    let cx = (x >> 16) as u16;
    let room = if crossed { B } else { A };
    let view = if crossed && (tick > 2 || after_view) {
        B
    } else {
        A
    };
    let seats = app.owner_rooms.as_ref().unwrap();
    let owner = seats[0].occupant.as_ref().unwrap();
    let other = seats[1].occupant.as_ref().unwrap();
    let peers = [owner.peer.unwrap(), other.peer.unwrap()];
    assert!(peers.iter().all(|&p| app.owner_ready_for_load_complete(p)));
    assert_eq!(owner.placement.room, rid(room));
    assert_eq!(seats[0].active_room, Some(rid(room)));
    assert_eq!(owner.revealed_center, rid(view));
    assert_eq!(owner.placement.position, [cx, 118]);
    assert_eq!(other.placement.position, case.observer());
    assert_eq!(other.revealed_center, rid(case.observer_room()));
    let cursor = owner.ordinary_walk.as_ref().unwrap();
    assert_eq!(cursor.precise(), [x, 0x00768000]);
    assert_eq!(cursor.destination, active.then_some([96, 118]));
    assert_eq!(
        owner.movement_mode,
        if active {
            OwnerMovementMode::TownWalk
        } else {
            OwnerMovementMode::Neutral
        }
    );
    {
        let slabs = seats[0]
            .ordinary_walk
            .as_ref()
            .unwrap()
            .collision
            .lock()
            .unwrap();
        let indices: &[(u16, usize, u16)] = match cx {
            94 => &[
                (A, 158, 128),
                (A, 159, 4224),
                (A, 119, 128),
                (A, 199, 128),
                (B, 120, 128),
            ],
            95 => &[
                (A, 159, 128),
                (B, 120, 4224),
                (B, 121, 128),
                (B, 80, 128),
                (B, 160, 128),
            ],
            96 => &[
                (B, 121, 4224),
                (B, 120, 128),
                (B, 122, 128),
                (B, 81, 128),
                (B, 161, 128),
            ],
            _ => unreachable!(),
        };
        for tile in [A, B] {
            for y in 117..=119 {
                for sx in 92..=98 {
                    let ix = i32::from(sx) - i32::from(tile) * 5;
                    if !(0..40).contains(&ix) {
                        continue;
                    }
                    let index = (usize::from(y - 115) * 40) + ix as usize;
                    let want = indices
                        .iter()
                        .find(|r| r.0 == tile && r.1 == index)
                        .map_or(0, |r| r.2)
                        | u16::from(refused && tile == B && index == 121);
                    assert_eq!(
                        slabs.mask([sx, y]),
                        Some(want),
                        "{case:?} callback {tick} slab {tile} index {index}"
                    );
                }
            }
        }
        assert_eq!(slabs.mask(case.observer()), Some(0x1080));
        // Local index 121 also exists in every other installed slab.
        for &tile in case.rooms().iter().filter(|&&tile| tile != B) {
            assert_eq!(slabs.mask([tile * 5 + 1, 118]), Some(0));
        }
    }
    let world = app.walk_rooms.as_ref().unwrap();
    if tick == 2 && !after_view && crossed && case.witnesses() {
        let [transfer] = world.transfers.as_slice() else {
            panic!("expected exactly one staged observer transfer")
        };
        assert_eq!(transfer.viewer, peers[1]);
        assert_eq!(transfer.subject, peers[0]);
        assert_eq!(transfer.unit, player(1));
        assert_eq!(transfer.entered, case.view == View::Right);
        assert_eq!([transfer.position.x, transfer.position.y], [95, 118]);
        assert!(matches!(
            transfer.mode,
            crate::character::ordinary_walk::WalkObservation::Begin { flags: 1, target: [96, 118] }
        ));
    } else {
        assert!(
            world.transfers.is_empty(),
            "unexpected staged observer transfer {case:?} callback {tick}"
        );
    }
    for &tile in case.rooms() {
        let r = world.room(rid(tile));
        let want_owned = view.abs_diff(tile) <= 8;
        let want_other = case.observer_room().abs_diff(tile) <= 8;
        for (peer, want) in peers.into_iter().zip([want_owned, want_other]) {
            assert_eq!(
                r.subscribers.iter().filter(|p| **p == peer).count(),
                usize::from(want),
                "{case:?} callback {tick} subs {tile}, post-view={after_view}"
            );
        }
        assert_eq!(
            r.subscribers.len(),
            usize::from(want_owned) + usize::from(want_other)
        );
        assert_eq!(
            r.allied_count(),
            usize::from(tile == room) + usize::from(tile == case.observer_room())
        );
        let mut expected = Vec::new();
        if case.witnesses() {
            match tile {
                A => {
                    expected.push(obj(0x34));
                    if !crossed {
                        expected.push(player(1))
                    }
                    expected.push(obj(0x12));
                }
                B => {
                    if crossed {
                        expected.push(player(1))
                    }
                    expected.extend([obj(0x56), obj(0x24)]);
                }
                _ => {}
            }
        } else if tile == room {
            expected.push(player(1));
        }
        if tile == case.observer_room() {
            expected.push(player(2));
        }
        assert_eq!(
            r.residents, expected,
            "{case:?} callback {tick} room {tile}"
        );
        if tick == 2 && !after_view {
            assert_eq!(
                r.dirty.iter().filter(|&&u| u == player(1)).count(),
                usize::from(tile == room),
                "update link after timer"
            );
        }
    }
}

// Record callback order between timers and client updates. Check each recipient's queue and socket
// stream separately.
fn check_previous_pass(app: &PairedCharacterAdmission, case: Case) {
    use crate::room_visibility::{
        Neighborhood, Observer, RoomView, VisibilityEffect::*, update_live_visibility,
    };
    let seats = app.owner_rooms.as_ref().unwrap();
    let owner = seats[0].occupant.as_ref().unwrap();
    let world = app.walk_rooms.as_ref().unwrap();
    let topology = &seats[0].prepared.topology;
    let before = owner.revealed_center;
    let after = owner.placement.room;
    let views = |center| {
        topology
            .visible(center, None)
            .unwrap()
            .map(|room| {
                let state = world.room(room);
                RoomView {
                    room,
                    deletes: state.deletes.as_slice(),
                    dirty: state.dirty.as_slice(),
                    residents: state.residents.as_slice(),
                }
            })
            .collect::<Vec<_>>()
    };
    let peer = owner.peer.unwrap();
    let mut effects = vec![];
    update_live_visibility(
        Observer {
            peer,
            controlled: player(1),
            controlled_id: player(1),
            act_has_first_level: true,
        },
        Neighborhood {
            center: before,
            adjacent: &views(before),
        },
        Neighborhood {
            center: after,
            adjacent: &views(after),
        },
        |recipient, effect| {
            assert_eq!(recipient, peer);
            effects.push(effect);
        },
    );
    let mut expected = vec![];
    if !case.blocked && case.view == View::Left {
        expected.extend([
            PreviousDelete(rid(LEFT), obj(0x30)),
            DispatchDirty(rid(LEFT), player(2)),
        ]);
    }
    expected.extend([DispatchDirty(after, player(1)), AfterPreviousUpdates]);
    if !case.blocked {
        if case.view != View::TwoRooms {
            expected.extend([Reveal(rid(RIGHT)), AddClient(rid(RIGHT))]);
            if case.view == View::Right {
                expected.push(InitResident(rid(RIGHT), player(2)));
            }
            if case.view == View::Left {
                expected.push(RemoveResident(rid(LEFT), player(2)));
            }
            expected.extend([RemoveClient(rid(LEFT)), Hide(rid(LEFT))]);
        }
        expected.push(SetClientRoom(rid(B)));
    }
    assert_eq!(effects, expected, "previous-view callback order {case:?}");
}

struct ListenerProbe<'a> {
    app: &'a mut PairedCharacterAdmission,
    case: Case,
    tick: Option<usize>,
    ready_inputs: Vec<(Peer, bool, Vec<u8>)>,
    reports: mpsc::Sender<(u32, Vec<Peer>, Vec<(Peer, bool, Vec<u8>)>, Option<usize>)>,
}

impl MultiPeerApplication for ListenerProbe<'_> {
    fn game_flags(&self, p: Peer) -> s2c::GameFlags {
        self.app.game_flags(p)
    }
    fn load(&mut self, p: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(p)
    }
    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers)
    }
    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.ready_inputs = inputs
            .iter()
            .map(|i| (i.peer, i.load_complete_written, i.message.encode()))
            .collect();
        self.app.advance(frame, inputs)
    }
    fn owner_ready_for_load_complete(&self, p: Peer) -> bool {
        self.app.owner_ready_for_load_complete(p)
    }
    fn uses_ordinary_walk_timer(&self, p: Peer) -> bool {
        self.app.uses_ordinary_walk_timer(p)
    }
    fn admit_ready_owner_command(
        &mut self,
        p: Peer,
        frame: u32,
        cmd: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        let measured = cmd.encode() == INGRESS;
        if measured {
            assert_eq!(p.identity, PRIMARY_CHARACTER);
            assert!(self.tick.is_none());
            seed_chains(self.app, self.case);
        }
        let result = self.app.admit_ready_owner_command(p, frame, cmd);
        if measured {
            assert!(result.is_ok());
            self.tick = Some(0);
            inspect(self.app, self.case, 0, false);
        }
        result
    }
    fn advance_bound_ready_owner(&mut self, p: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        assert!(walks.is_empty(), "integral movement attempted");
        self.app.advance_bound_ready_owner(p, frame, walks);
    }
    fn tick_ready_owner(&mut self, p: Peer, frame: u32) {
        let mover = p.identity == PRIMARY_CHARACTER;
        if mover && self.tick == Some(1) {
            prepare_second_timer(self.app, self.case);
        }
        self.app.tick_ready_owner(p, frame);
        if mover && let Some(tick) = self.tick.as_mut() {
            *tick += 1;
            inspect(self.app, self.case, *tick, false);
            if *tick == 2 {
                check_previous_pass(self.app, self.case);
            }
        }
    }
    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let ready: Vec<_> = peers.collect();
        let mut replies =
            self.app
                .observe_ready_peers_with_budget(frame, &mut ready.iter().copied(), remaining);
        if let Some(tick) = self.tick {
            inspect(self.app, self.case, tick, true);
            for (p, want) in ready.iter().zip(self.case.expected(tick)) {
                let actual: Vec<_> = replies
                    .iter()
                    .filter(|r| r.to == p.connection)
                    .map(|r| r.message.encode())
                    .filter(|r| selected(r))
                    .collect();
                assert_eq!(
                    actual.iter().map(Vec::as_slice).collect::<Vec<_>>(),
                    want,
                    "addressed production queue {p:?}, callback {tick}"
                );
            }
        }
        for p in &ready {
            assert!(
                replies.iter().filter(|r| r.to == p.connection).count() < remaining(p.connection)
            );
            replies.push(PeerReply {
                to: p.connection,
                message: ServerMessage::GoldSmall(s2c::GoldSmall {
                    amount: u8::try_from(frame).unwrap(),
                }),
            });
        }
        self.reports
            .send((
                frame,
                ready,
                std::mem::take(&mut self.ready_inputs),
                self.tick,
            ))
            .unwrap();
        replies
    }
    fn ready_output_receipt(&mut self, p: Peer, m: &[ServerMessage]) -> Option<mpsc::Sender<()>> {
        self.app.ready_output_receipt(p, m)
    }
    fn can_defer_ready_observation(&self, m: &ServerMessage) -> bool {
        self.app.can_defer_ready_observation(m)
    }
    fn save(&mut self, p: Peer) -> io::Result<()> {
        self.app.save(p)
    }
    fn fixed_peer_departed(&mut self, p: Peer, c: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(p, c)
    }
}

fn run_case(floor: &FloorFixture, case: Case, compression: Compression) {
    let (authorized, mut app) = open_border(floor, case);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let clock = AtomicU64::new(0);
    let samples = AtomicU64::new(0);
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let driver = thread::current().id();
            let mut probe = ListenerProbe {
                app: &mut app,
                case,
                tick: None,
                ready_inputs: Vec::new(),
                reports: tx,
            };
            multi_peer::run_with_clock(
                listener,
                compression,
                &authorized,
                &mut probe,
                &stop,
                || {
                    if thread::current().id() == driver {
                        samples.fetch_add(1, Ordering::Release);
                    }
                    clock.load(Ordering::Acquire)
                },
            )
        });
        let enter = |seat: usize| {
            let (mut client, id) = begin_hosted_assignment(
                address,
                compression,
                [NAME, PEER_NAME][seat],
                (seat + 1) as u32,
                Some(ACT),
                |_| {},
            );
            let center = [A, case.observer_room()][seat];
            for &tile in case
                .rooms()
                .iter()
                .filter(|&&tile| tile.abs_diff(center) <= 8)
            {
                expect_room_visibility(&mut client, [tile, 23], true);
            }
            expect_reassign(&mut client, id, [[93, 118], case.observer()][seat]);
            catalogue_fence(&mut client);
            client
        };
        let mut clients = [enter(0), enter(1)];
        let anchor = samples.load(Ordering::Acquire) + 4;
        let deadline = Instant::now() + TIMEOUT;
        while samples.load(Ordering::Acquire) < anchor {
            assert!(Instant::now() < deadline, "clock did not start");
            thread::yield_now();
        }
        let frame = |n: u32| {
            clock.store(u64::from(n) * u64::from(FRAME_MILLIS), Ordering::Release);
            let (actual, ready, inputs, tick) = rx.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(actual, n);
            (ready, inputs, tick)
        };
        let (ready, inputs, tick) = frame(1);
        assert!(ready.is_empty() && inputs.is_empty() && tick.is_none());
        for client in &mut clients {
            assert_eq!(receive_frame(client), [4]);
            catalogue_fence(client);
        }
        let (ready, inputs, tick) = frame(2);
        assert_eq!(
            ready.iter().map(|p| p.identity).collect::<Vec<_>>(),
            [PRIMARY_CHARACTER, SECONDARY_CHARACTER]
        );
        assert!(inputs.is_empty() && tick.is_none());
        for (seat, client) in clients.iter_mut().enumerate() {
            let records = read_to_marker(client, 2);
            let subjects: Vec<_> = records
                .iter()
                .filter(|r| r[0] == 0x59)
                .map(|r| u32::from_le_bytes(r[1..5].try_into().unwrap()))
                .collect();
            let visible = case.view != View::Right;
            let other = [2u32, 1u32][seat];
            assert_eq!(
                subjects,
                visible.then_some(other).into_iter().collect::<Vec<_>>()
            );
            catalogue_fence(client);
        }
        // Three callbacks settle (93,118)->(94,118). A quiet frame drains its stop.
        // On frame 7 the measured command reaches the authenticated ready owner.
        for n in 3..=13 {
            let cmd = match n {
                3 => Some(SETTLE),
                7 => Some(INGRESS),
                _ => None,
            };
            if let Some(bytes) = cmd {
                clients[0].write_all(bytes).unwrap();
                catalogue_fence(&mut clients[0]);
            }
            let (now, inputs, tick) = frame(n);
            assert_eq!(now, ready);
            assert_eq!(
                inputs,
                cmd.into_iter()
                    .map(|bytes| (ready[0], true, bytes.to_vec()))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                tick,
                n.checked_sub(6).filter(|&v| v > 0).map(|v| v as usize)
            );
            for (seat, client) in clients.iter_mut().enumerate() {
                let wire = read_to_marker(client, n);
                if let Some(t) = tick {
                    let actual: Vec<_> = wire
                        .iter()
                        .filter(|r| selected(r))
                        .map(Vec::as_slice)
                        .collect();
                    assert_eq!(
                        actual,
                        case.expected(t)[seat],
                        "{compression:?} {case:?} callback {t}, recipient {seat}"
                    );
                }
                catalogue_fence(client);
            }
        }
        for client in &clients {
            assert_eq!(client.dropped_frames(), 0);
        }
        stop.request_stop();
        server.join().unwrap().unwrap();
    });
    assert_eq!(paired_positions(&app), [None, None]);
    let world = app.walk_rooms.as_ref().unwrap();
    assert!(world.transfers.is_empty());
    for &tile in case.rooms() {
        let room = world.room(rid(tile));
        assert_eq!(room.allied_count(), 0);
        assert!(room.subscribers.is_empty() && room.dirty.is_empty());
    }
    floor.check_files();
}

#[test]
fn accepted_border_walk_commits_before_the_previous_view_and_targets_each_observer() {
    let floor = full_life_fixture();
    for compression in [Compression::Raw, Compression::Huffman] {
        for view in [View::Common, View::Left, View::Right] {
            run_case(
                &floor,
                Case {
                    view,
                    blocked: false,
                },
                compression,
            );
        }
    }
}

#[test]
fn blocked_border_walk_restores_the_cross_and_leaves_residents_and_subscribers_in_place() {
    let floor = full_life_fixture();
    for compression in [Compression::Raw, Compression::Huffman] {
        for view in [View::Common, View::Left, View::Right] {
            run_case(
                &floor,
                Case {
                    view,
                    blocked: true,
                },
                compression,
            );
        }
    }
}

#[test]
fn two_room_walk_changes_the_resident_center_without_a_map_delta() {
    let floor = full_life_fixture();
    for compression in [Compression::Raw, Compression::Huffman] {
        for blocked in [false, true] {
            run_case(
                &floor,
                Case {
                    view: View::TwoRooms,
                    blocked,
                },
                compression,
            );
        }
    }
}

#[path = "ordinary_walk_quiet_tests.rs"]
mod quiet;
