//! Quest tests for Acts I through V, introductions and world hooks. The quest seed pairs one game
//! seed draw with 666, giving `(0x2468ACE1, 666)` here.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{Kind, QuestItem, Quests, Request, Seeds, Spawn, Target, a3q7, a4q1, a4q3, a5q6, code, gossip, hooks, int, qs, quest_state, real, simple, spoken_bit, unit};
use crate::seed::Seed;

#[path = "akara_meshif_tests.rs"]
mod akara_meshif_tests;
mod portal_tests;
mod super_unique_retry;

const SEED_DRAW: u32 = 0x2468_ACE1;

/// A world that creates every unit the quest code asks for (guids from 0x1000).
struct World {
    seeds: Vec<Seed>,
    spawned: Vec<Spawn>,
    next: u32,
    near: bool,
}

impl World {
    fn new(players: usize) -> Self {
        Self { seeds: (0..players).map(|p| Seed::from_words(0x0BAD_F00D, 666 + p as u32)).collect(), spawned: Vec::new(), next: 0x1000, near: false }
    }
}

impl Seeds for World {
    fn player_seed(&mut self, client: usize) -> Option<&mut Seed> {
        self.seeds.get_mut(client)
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        self.spawned.push(spawn.clone());
        self.next += 1;
        let (class, unit_type, room, x, y) = match spawn {
            Spawn::MonsterAt { class, room, x, y, .. } => (*class, unit::MONSTER, *room, *x, *y),
            Spawn::Object { class, room, x, y, .. } => (*class, unit::OBJECT, *room, *x, *y),
            Spawn::ItemDrop { code, .. } => (*code as i32, unit::ITEM, Some(1), 0, 0),
            Spawn::Missile { class, x, y, .. } => (*class, unit::MISSILE, Some(1), *x, *y),
            _ => (0, unit::MONSTER, Some(1), 0, 0),
        };
        Some(Target { guid: self.next, class, unit_type, room, mode: 0, x, y })
    }

    fn player_near(&mut self, _object: super::UnitRef, max_distance: i32) -> bool {
        assert_eq!(max_distance, 0x12);
        self.near
    }

    fn room_at(&mut self, act: u8, _x: i32, _y: i32) -> Option<u32> {
        // Resolve every position to room 1 of the requested act.
        Some(u32::from(act) * 100 + 1)
    }
}

fn game(players: usize, expansion: bool, level: i32) -> Quests {
    let mut q = Quests::new(SEED_DRAW, expansion, 0);
    for p in 0..players {
        q.add_player(p, p as u32 + 1, 4, 0xFFFF, [0; 48]);
        q.players[p].level = Some(level);
        q.players[p].room = Some(1);
    }
    q.picked = true;
    q
}

fn object(class: i32, guid: u32, mode: u8) -> Target {
    Target { guid, class, unit_type: unit::OBJECT, room: Some(1), mode, x: 100, y: 200 }
}

fn monster(class: i32, guid: u32) -> Target {
    Target { guid, class, unit_type: unit::MONSTER, room: Some(1), mode: 1, x: 100, y: 200 }
}

fn opcodes(out: &[(usize, Vec<u8>)]) -> Vec<u8> {
    out.iter().map(|(_, packet)| packet[0]).collect()
}

// ---- Act I ----------------------------------------------------------------------------------

#[test]
fn failed_cow_portal_placement_only_requests_the_refusal_sound() {
    let mut q = game(1, true, 1);
    q.qset(0, real::EVE, qs::COMPLETED);
    assert!(!super::a1q4::cube_cow_portal(&mut q, 0, &mut Vec::<Seed>::new()));
    assert!(!q.game_flag(real::CAIN, qs::STEP11));
    assert_eq!(q.requests, [Request::Sound { client: 0, sound: 0x14, only_self: true }]);
}

#[test]
fn cain_cage_in_the_rogue_encampment_opens_on_the_sixth_walk_event() {
    // In town, the sixth walking event marks Cain at the portal and moves the cage to mode 3. Every
    // call schedules event 7 again after 25 frames.
    let mut q = game(1, false, 1);
    let mut world = World::new(1);
    let cage = object(0xBD, 77, 2);
    for _ in 0..5 {
        hooks::object_event(&mut q, cage, Some(1), &mut world);
    }
    assert_eq!(q.requests, vec![Request::SetEvent { unit: cage.unit(), event: 7, delay: 0x19 }; 5]);
    q.requests.clear();
    hooks::object_event(&mut q, cage, Some(1), &mut world);
    assert_eq!(q.requests, vec![Request::SetMode { unit: cage.unit(), mode: 3 }, Request::SetEvent { unit: cage.unit(), event: 7, delay: 0x19 }]);
    // Neutral advances to mode 2 and hit recovery to mode 4.
    q.requests.clear();
    hooks::object_event(&mut q, object(0xBD, 77, 1), Some(1), &mut world);
    hooks::object_event(&mut q, object(0xBD, 77, 3), Some(1), &mut world);
    assert_eq!(q.requests[0], Request::SetMode { unit: cage.unit(), mode: 2 });
    assert_eq!(q.requests[2], Request::SetMode { unit: cage.unit(), mode: 4 });
}

#[test]
fn the_cage_outside_town_opens_once_tristram_initialized() {
    // Outside town the cage waits for Tristram initialization, which also reapplies Cain's saved
    // start marker.
    let mut q = game(1, false, 38);
    let mut world = World::new(1);
    let cage = object(0xBD, 78, 2);
    hooks::object_event(&mut q, cage, Some(38), &mut world);
    assert_eq!(q.requests, vec![Request::SetEvent { unit: cage.unit(), event: 7, delay: 0x19 }]);
    q.requests.clear();
    hooks::initialize_tristram_objects(&mut q, &mut world);
    hooks::object_event(&mut q, cage, Some(38), &mut world);
    assert_eq!(q.requests, vec![Request::SetMode { unit: cage.unit(), mode: 3 }, Request::SetEvent { unit: cage.unit(), event: 7, delay: 0x19 }]);
}

#[test]
fn the_freed_cain_keeps_his_cell_cages_it_and_leaves_the_town_cain_pending() {
    // Store only Cain's first cell. Use his own position until the cage stands. Without a room,
    // shift each coordinate by three and retry. Once a room is available, place cage 0xBD in mode 1
    // just once and keep the town spawn pending.
    let mut q = game(1, false, 38);
    let mut world = World::new(1);
    assert!(hooks::store_cain_position(&mut q, (100, 200)));
    assert!(!hooks::store_cain_position(&mut q, (300, 400)));
    assert_eq!(hooks::cain_position(&q, (103, 203)), Some((103, 203)));
    assert_eq!(hooks::cain_cage_cell(&q), Some((100, 200)));
    hooks::spawn_cain_cage(&mut q, None, &mut world);
    assert!(world.spawned.is_empty());
    assert_eq!(hooks::cain_cage_cell(&q), Some((103, 203)));
    hooks::spawn_cain_cage(&mut q, Some(7), &mut world);
    assert_eq!(world.spawned, vec![Spawn::Object { class: 0xBD, room: Some(7), x: 103, y: 203, mode: 1 }]);
    assert_eq!(hooks::cain_cage_cell(&q), None);
    assert_eq!(hooks::cain_position(&q, (0, 0)), Some((103, 203)));
    hooks::spawn_cain_cage(&mut q, Some(7), &mut world);
    assert_eq!(world.spawned.len(), 1);
    hooks::initialize_tristram_objects(&mut q, &mut world);
    let index = q.find(int::CAIN).expect("A1Q4");
    assert!(q.list[index].sp.a1q4.pending_cain);
}

#[test]
fn inifuss_tree_and_cain_rescue_sounds_reach_nearby_players() {
    use super::{ObjectOperate, a1q4};

    let mut q = game(1, false, 38);
    let mut world = World::new(1);
    let tree = ObjectOperate { object: object(0x1e, 10, 0), ..ObjectOperate::default() };
    a1q4::activate_inifuss_tree(&mut q, &tree, &mut world);
    assert!(q.requests.contains(&Request::Sound { client: 0, sound: 0x2d, only_self: false }));
    let gibbet = ObjectOperate { object: object(0xbd, 11, 0), ..ObjectOperate::default() };
    a1q4::open_cain_gibbet(&mut q, &gibbet);
    a1q4::gibbet_event(&mut q, gibbet.object, &mut world);
    assert!(q.requests.contains(&Request::Sound { client: 0, sound: 0x30, only_self: false }));
}

#[test]
fn warriv_completes_able_to_go_to_act_two_and_marks_the_act_one_npcs() {
    // Warriv sets Completed and JustCompleted, sends 0x28 and requests cutscene 0x61 {2} once. Set
    // the Act I introduction flags and force Cain's quest progress.
    let mut q = game(1, false, 1);
    let mut world = World::new(1);
    hooks::process_act_transition(&mut q, 0, monster(155, 9), &mut world);
    assert!(q.qget(0, real::ABLE_ACT2, qs::COMPLETED) && q.qget(0, real::ABLE_ACT2, qs::JUST_COMPLETED));
    let out = q.drain();
    assert_eq!(opcodes(&out)[..2], [0x28, 0x61]);
    assert_eq!(out[1].1, vec![0x61, 2]);
    for npc in hooks::NPCINTRO_ACT1 {
        assert_ne!(q.players[0].intro2 & 1 << spoken_bit(npc), 0, "npc {npc:#x}");
    }
    // A second talk changes nothing (Completed already set).
    hooks::process_act_transition(&mut q, 0, monster(155, 9), &mut world);
    assert!(!opcodes(&q.drain()).contains(&0x61));
}

#[test]
fn the_act_one_intro_list_goes_out_in_list_order_only_with_a_marked_npc() {
    // Include NPCs with a second-bank introduction bit, pad with 0xFFFF and skip empty packets.
    let mut q = game(1, false, 1);
    hooks::on_town_entered(&mut q, 0, 1);
    assert!(q.drain().is_empty());
    q.players[0].intro2 = 1 << spoken_bit(0x109) | 1 << spoken_bit(0x9a);
    hooks::on_town_entered(&mut q, 0, 1);
    let out = q.drain();
    assert_eq!(out.len(), 1);
    assert_eq!(ServerMessage::decode(&out[0].1).unwrap(), ServerMessage::ActNpcFlags(s2c::ActNpcFlags { act: 0, flags: vec![0x9a, 0x109, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff] }));
}

#[test]
fn the_spider_forest_altar_opens_and_spawns_its_monster() {
    // Object 0x83 advances from neutral to mode 2. In the Spider Forest it then spawns monster
    // 0x12D at the object in neutral mode.
    let mut q = game(1, false, 76);
    let mut world = World::new(1);
    let altar = object(0x83, 5, 1);
    hooks::object_event(&mut q, altar, Some(76), &mut world);
    assert_eq!(q.requests, vec![Request::SetMode { unit: altar.unit(), mode: 2 }]);
    assert_eq!(world.spawned, vec![Spawn::MonsterAtUnit { at: altar.unit(), class: 0x12D, mode: 1 }]);
    // Without a room nothing happens.
    let mut lost = altar;
    lost.room = None;
    q.requests.clear();
    hooks::object_event(&mut q, lost, None, &mut world);
    assert!(q.requests.is_empty());
}

#[test]
fn the_malus_init_records_the_object_and_keeps_its_mode_in_an_introduced_game() {
    // Mark the Malus as taken, save its ID and restore its mode. Force mode 2 before introduction.
    let mut q = game(1, false, 3);
    let malus = object(0x6C, 33, 2);
    hooks::init_malus(&mut q, malus);
    let index = q.find(int::TOOLS).unwrap();
    assert_eq!((q.list[index].sp.a1q3.malus_taken, q.list[index].sp.a1q3.malus_guid), (1, 33));
    assert_eq!(q.requests, vec![Request::SetMode { unit: malus.unit(), mode: 0 }]);
    q.requests.clear();
    q.list[index].not_intro = false;
    hooks::init_malus(&mut q, malus);
    assert_eq!(q.requests, vec![Request::SetMode { unit: malus.unit(), mode: 2 }]);
}

#[test]
fn kashya_claims_each_pending_hire_once_and_only_advances_a_fresh_kill() {
    let kashya = monster(0x96, 0x80);
    let mut q = game(2, false, 1);
    let mut world = World::new(2);
    let burial = q.find(int::BURIAL).unwrap();
    let cain = q.find(int::CAIN).unwrap();
    q.list[burial].state = 4;
    for player in 0..2 {
        q.qset(player, real::BURIAL, qs::REWARD_AWAITS);
    }
    q.qset(0, real::BURIAL, qs::FINISHED_PREVIOUS);
    q.qset(1, real::BURIAL, qs::JUST_COMPLETED);

    for (player, preserved, state, next) in [(0, qs::FINISHED_PREVIOUS, 4, 0), (1, qs::JUST_COMPLETED, 5, 1)] {
        q.on_npc_gossip(player, Some(kashya), 0x5C, &mut world);
        assert_eq!(q.rec(player)[real::BURIAL as usize], (1 << preserved) | (1 << qs::COMPLETED));
        assert_eq!((q.list[burial].state, q.list[cain].state), (state, next));
        assert!(q.has_participated(burial, player));
        assert_eq!(q.requests, [Request::HireMerc { client: player, npc: kashya.class }]);
        let record = super::quest_info(6, 0, q.rec(player), 0);
        assert_eq!(q.drain().first(), Some(&(player, record)));

        q.requests.clear();
        q.on_npc_gossip(player, Some(kashya), 0x5C, &mut world);
        assert!(q.requests.is_empty() && q.drain().is_empty());
    }
}

#[test]
fn charsi_shares_the_pending_imbue_but_claims_it_per_player() {
    use super::a1q3;

    let mut q = game(5, false, 1);
    let mut world = World::new(5);
    let tools = q.find(int::TOOLS).unwrap();
    for p in &mut q.players {
        p.party = 7;
        p.char_level = 8;
    }
    place(&mut q, 1, 40, 2); // Party credit extends to other acts.
    q.players[2].char_level = 7;
    q.qset(3, real::TOOLS, qs::COMPLETED);
    q.qset(4, real::TOOLS, qs::REWARD_AWAITS);
    q.qset(4, real::TOOLS, qs::FINISHED_PREVIOUS);
    q.list[tools].state = 4;
    q.list[tools].sp.a1q3.item_count = 1;
    q.players[0].items.push(QuestItem { guid: 0x500, code: a1q3::MALUS, quest: int::TOOLS + 1 });
    q.on_npc_gossip(0, Some(monster(0x9A, 0x81)), 0xA3, &mut world);
    assert_eq!(q.requests, [Request::RemoveItem { client: 0, code: a1q3::MALUS }]);
    assert!(!q.has_item(0, a1q3::MALUS));
    assert_eq!((q.list[tools].state, q.list[tools].sp.a1q3.item_count), (5, 0));
    assert!(q.game_flag(real::TOOLS, qs::JUST_COMPLETED));
    let word = real::TOOLS as usize;
    let pending = (1 << qs::JUST_COMPLETED) | (1 << qs::REWARD_AWAITS);
    assert_eq!(q.rec(0)[word], pending);
    assert_eq!(q.rec(1)[word], pending);
    assert_eq!(q.rec(2)[word], 0);
    assert_eq!(q.rec(3)[word], 1 << qs::COMPLETED);
    assert_eq!(q.rec(4)[word], (1 << qs::FINISHED_PREVIOUS) | (1 << qs::REWARD_AWAITS));
    assert_eq!(a1q3::status(&mut q, tools, 0), Some(0xA));

    // Spending an imbue earned earlier must leave this game's quest active.
    a1q3::deactivate(&mut q, 4);
    assert_eq!(q.rec(4)[word], (1 << qs::FINISHED_PREVIOUS) | (1 << qs::COMPLETED));
    assert!(q.list[tools].active);
    a1q3::deactivate(&mut q, 0);
    assert_eq!(q.rec(0)[word], (1 << qs::JUST_COMPLETED) | (1 << qs::COMPLETED));
    assert_eq!(a1q3::status(&mut q, tools, 0), Some(0xD));
    assert!(!q.list[tools].active);
    assert_eq!(q.rec(1)[word], pending);
}

#[test]
fn countess_chests_share_one_death_actor_and_keep_distinct_targets() {
    use super::{UnitRef, a1q5};

    let mut q = game(1, false, 25);
    let mut world = World::new(1);
    let tower = q.find(int::TOWER).unwrap();
    let first = object(0x173, 71, 0);
    let second = Target { guid: 72, x: 108, ..first };
    for chest in [first, first, second] {
        q.units.insert(chest.unit(), chest);
        a1q5::init_countess_chest(&mut q, chest, &mut world);
    }
    assert_eq!(q.list[tower].sp.a1q5.chests, [71, 72]);
    // Include a distant chest and unloaded IDs up to the eight-chest limit.
    let distant = Target { guid: 73, x: 198, ..first };
    q.units.insert(distant.unit(), distant);
    for guid in 73..=79 {
        a1q5::init_countess_chest(&mut q, object(0x173, guid, 0), &mut world);
    }
    assert_eq!(q.list[tower].sp.a1q5.chests, [71, 72, 73, 74, 75, 76, 77, 78]);
    assert!(world.spawned.is_empty() && q.requests.is_empty());

    let victim = Target { x: 97, y: 198, ..monster(0x2D, 70) };
    assert!(q.attach(victim.guid, int::TOWER));
    q.on_monster_killed(victim, Some(0), Some(6), &mut world);
    assert_eq!(q.requests, [
        Request::Sound { client: 0, sound: 0x25, only_self: true },
        Request::CountessDeathEffect { victim },
    ]);
    q.requests.clear();
    a1q5::trigger_death_effect(&mut q, victim, &mut world);
    let source = UnitRef { unit_type: unit::MONSTER, guid: 0x1001 };
    assert_eq!(world.spawned, [
        Spawn::MonsterAt { class: 0x146, room: Some(1), x: 97, y: 198, mode: 12, radius: -1, flags: 8 },
        Spawn::Missile { class: 332, source, x: 100, y: 200 },
        Spawn::Missile { class: 332, source, x: 108, y: 200 },
    ]);
    assert_eq!(q.requests, [
        Request::MissileTargetX { unit: UnitRef { unit_type: unit::MISSILE, guid: 0x1002 }, value: 71 },
        Request::RoomPortalFlag { room: 1, on: true },
        Request::MissileTargetX { unit: UnitRef { unit_type: unit::MISSILE, guid: 0x1003 }, value: 72 },
        Request::RoomPortalFlag { room: 1, on: true },
    ]);
    assert!(q.list[tower].sp.a1q5.death_effect_played);
    q.requests.clear();
    hooks::object_event(&mut q, first, Some(25), &mut world);
    assert!(q.requests.is_empty());
    assert_eq!(world.spawned.len(), 3);
}

#[test]
fn late_countess_chest_retries_until_the_actor_can_spawn() {
    use super::a1q5;

    let mut q = game(1, false, 25);
    let mut world = World::new(1);
    let tower = q.find(int::TOWER).unwrap();
    let victim = monster(0x2D, 70);
    assert!(q.attach(victim.guid, int::TOWER));
    q.on_monster_killed(victim, Some(0), Some(6), &mut world);
    assert!(q.requests.contains(&Request::SetEvent { unit: victim.unit(), event: 7, delay: 10 }));
    q.requests.clear();

    let chest = object(0x173, 71, 0);
    q.units.insert(chest.unit(), chest);
    a1q5::init_countess_chest(&mut q, chest, &mut Vec::<Seed>::new());
    assert_eq!(q.requests, [Request::SetEvent { unit: chest.unit(), event: 7, delay: 10 }]);
    assert!(!q.list[tower].sp.a1q5.death_effect_played);
    q.requests.clear();
    hooks::object_event(&mut q, chest, Some(25), &mut world);
    assert!(q.list[tower].sp.a1q5.death_effect_played);
    assert_eq!(world.spawned.len(), 2);
    assert!(matches!(q.requests.as_slice(), [Request::MissileTargetX { value: 71, .. }, Request::RoomPortalFlag { on: true, .. }]));
}

#[test]
fn the_quest_log_refresh_sends_the_record_the_den_count_and_the_log() {
    // Send 0x28, then 0x50 type 1 with the remaining monster count when the Den has a log state,
    // then 0x52 with 41 entries.
    let mut q = game(1, false, 1);
    q.drain();
    q.send_quest_info(0);
    let record = q.drain().remove(0).1;
    hooks::refresh_quest_data(&mut q, 0);
    let out = q.drain();
    assert_eq!(out[0].1, record);
    assert_eq!(opcodes(&out), vec![0x28, 0x52]);
    let den = q.find(int::DEN).unwrap();
    q.list[den].prev = 2;
    q.list[den].state = 2;
    q.list[den].sp.den_left = 17;
    hooks::refresh_quest_data(&mut q, 0);
    let out = q.drain();
    assert_eq!(opcodes(&out), vec![0x28, 0x50, 0x52]);
    let mut payload = vec![17, 0];
    payload.resize(12, 0);
    assert_eq!(ServerMessage::decode(&out[1].1).unwrap(), ServerMessage::QuestSpecial(s2c::QuestSpecial { quest: 1, payload }));
    let ServerMessage::QuestLog(log) = ServerMessage::decode(&out[2].1).unwrap() else { panic!() };
    assert_eq!(log.quests.len(), 41);
    assert_eq!(log.quests[usize::from(real::DEN)], 2);
}

// ---- Act II ---------------------------------------------------------------------------------

#[test]
fn staff_holds_the_orifice_and_neighbor_until_the_portal_opens() {
    use super::a2q6;

    struct Tomb(bool);
    impl Seeds for Tomb {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn nearby_room(&mut self, from: u32, x: i32, y: i32) -> Option<u32> {
            assert_eq!((from, x, y), (1, 87, 203));
            Some(2)
        }

        fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
            assert!(matches!(spawn, Spawn::Object { class: 100, room: Some(2), x: 87, y: 203, mode: 1 }));
            self.0.then_some(Target { room: Some(2), x: 87, y: 203, ..object(100, 45, 1) })
        }
    }

    let mut q = game(1, true, 66);
    let index = q.find(int::TOMBS).unwrap();
    let orifice = object(152, 44, 0);
    q.units.insert(orifice.unit(), orifice);
    a2q6::init_orifice(&mut q, orifice);
    a2q6::on_staff_used_in_orifice(&mut q, 0, orifice, 115);
    assert!(q.requests.ends_with(&[
        Request::RoomPortalFlag { room: 1, on: true },
        Request::RoomPortalFlagAt { near: Some(1), x: 87, y: 203, on: true },
    ]));
    q.requests.clear();

    // A live chamber alone finishes the timer, but cannot release either room.
    let mut sealed = q.clone();
    let chamber = object(0, 46, 0);
    sealed.units.insert(chamber.unit(), chamber);
    a2q6::init_chamber(&mut sealed, chamber, 7 << 8);
    sealed.requests.clear();
    assert!(a2q6::timer(&mut sealed, index, 1, &mut Tomb(false)));
    let data = &sealed.list[index].sp.a2q6;
    assert!(data.portal_created && !data.portal_timer_armed && !data.field_0d);
    assert_eq!(sealed.requests, [
        Request::SetMode { unit: chamber.unit(), mode: 1 },
        Request::SetEvent { unit: chamber.unit(), event: 1, delay: 7 },
    ]);

    assert!(!a2q6::timer(&mut q, index, 1, &mut Tomb(false)));
    assert!(q.requests.is_empty());
    assert!(a2q6::timer(&mut q, index, 1, &mut Tomb(true)));
    assert!(matches!(q.requests.as_slice(), [
        Request::SetMode { mode: 1, .. },
        Request::RoomPortalFlag { room: 1, on: false },
        Request::RoomPortalFlag { room: 2, on: false },
    ]));

    let data = &mut q.list[index].sp.a2q6;
    data.field_0d = true;
    data.state_resume_flag = true;
    q.requests.clear();
    assert!(a2q6::timer(&mut q, index, 1, &mut Tomb(true)));
    assert!(matches!(q.requests.as_slice(), [Request::SetMode { mode: 2, .. }]));
}

#[test]
fn meshif_completes_the_staff_and_able_to_go_to_act_three() {
    // Meshif completes the staff quest, removes `msf ` and `vip `, grants Act III access, sets Act
    // II introduction flags and sends 0x28 and 0x61 {3}.
    let mut q = game(1, false, 40);
    let mut world = World::new(1);
    hooks::process_act_transition(&mut q, 0, monster(210, 9), &mut world);
    assert!(q.qget(0, real::STAFF, qs::COMPLETED) && q.qget(0, real::ABLE_ACT3, qs::JUST_COMPLETED));
    assert_eq!(q.requests, vec![Request::RemoveItem { client: 0, code: 0x2066_736d }, Request::RemoveItem { client: 0, code: 0x2070_6976 }]);
    let out = q.drain();
    assert_eq!(opcodes(&out), vec![0x28, 0x61]);
    assert_eq!(out[1].1, vec![0x61, 3]);
    assert_ne!(q.players[0].intro2 & 1 << spoken_bit(0xf4), 0);
}

#[test]
fn the_harem_blocker_is_placed_from_the_object() {
    // Event 7 on object 0x7A places the harem blocker two subtiles left and one above the object.
    let mut q = game(1, false, 74);
    let mut world = World::new(1);
    q.players[0].x = 5;
    q.players[0].y = 6;
    hooks::object_event(&mut q, object(0x7A, 3, 0), Some(74), &mut world);
    let Some(Spawn::Object { x, y, .. }) = world.spawned.first() else { panic!("{:?}", world.spawned) };
    assert_eq!((*x, *y), (98, 199));
}

#[test]
fn jerhyn_retirement_rechecks_the_conversation_only_with_a_blocker() {
    use super::{Args, a2q4, ev};

    for blocker in [false, true] {
        let mut q = game(3, false, 40);
        let mut world = World::new(3);
        let index = q.find(int::ARCANE).unwrap();
        let original = monster(0xc9, 77);
        q.units.insert(original.unit(), original);
        let data = &mut q.list[index].sp.a2q4;
        data.jerhyn_ai_active = true;
        data.jerhyn_monster_guid = Some(original.guid);
        if blocker {
            a2q4::block_harem_room(&mut q, object(0x7a, 3, 0), &mut world);
        }
        for player in [0, 2] {
            assert!(q.begin_npc_interaction(player, original, 0, &mut world));
        }
        assert!(q.npc_move_state_0_to_1(original.guid, 0));
        q.npc_move_state_1_to_2(original.guid, 0);
        let other = monster(0xb1, 78);
        assert!(q.begin_npc_interaction(1, other, 0, &mut world));
        q.players[0].interacting = Some(original.unit());
        q.players[2].interacting = Some(other.unit());
        q.drain();
        q.requests.clear();
        world.spawned.clear();

        let leave = Args { player: Some(1), old: 40, new: 41, ..Args::default() };
        a2q4::call(&mut q, index, ev::LEVEL_CHANGE, &leave, &mut world);
        let stop = ServerMessage::InteractionTarget(s2c::InteractionTarget {
            unit_type: unit::MONSTER, unit_id: original.guid, pad_06: 0,
        }).encode();
        assert_eq!(q.drain(), [(2, stop.clone()), (0, stop)]);
        assert_eq!(q.players[0].interacting, None);
        assert_eq!(q.players[2].interacting, Some(other.unit()));
        assert_eq!(q.sessions, [(78, 1)]);
        assert!(q.moved_sessions.is_empty() && q.trade_sessions.is_empty());
        let data = &q.list[index].sp.a2q4;
        assert_eq!(data.jerhyn_ai_active, !blocker);
        assert_eq!(data.should_spawn_jerhyn, blocker);
        assert_eq!(world.spawned.len(), usize::from(blocker));
        let mut expected = vec![
            Request::ClearAiSub { unit: original.unit(), client: 2 },
            Request::ClearAiSub { unit: original.unit(), client: 0 },
        ];
        if !blocker {
            assert_eq!(q.requests, expected);
            // With no marker to trigger a second check, the next departure retires him.
            a2q4::call(&mut q, index, ev::LEVEL_CHANGE, &leave, &mut world);
            assert!(q.drain().is_empty());
            assert!(!q.list[index].sp.a2q4.jerhyn_ai_active);
        }
        expected.push(Request::RemoveMonsterNow { guid: original.guid });
        if blocker {
            expected.push(Request::InitFlags { unit: monster(0xc9, world.next).unit() });
        }
        assert_eq!(q.requests, expected);
    }
}

#[test]
fn level_conditions_follow_quest_check_special_level_condition() {
    // Block Duriel's Lair before portal creation and the summit exits to Ancients' Way or
    // Worldstone Keep 1 while the Ancients remain undefeated. Other destinations pass.
    let q = game(1, true, 1);
    assert_eq!(hooks::special_level_condition(&q, Some(46), 46, 73), 1);
    assert_eq!(hooks::special_level_condition(&q, Some(120), 120, 128), 1);
    assert_eq!(hooks::special_level_condition(&q, Some(119), 119, 128), 0);
    assert_eq!(hooks::special_level_condition(&q, Some(1), 1, 2), 0);
}

// ---- Act III --------------------------------------------------------------------------------

#[test]
fn the_dark_wanderer_portals_start_at_the_seeded_offset() {
    // The low bit of one seed draw selects the first portal offset. An odd draw uses slots 1
    // through 7 starting at (-3, 0). Search with size 3, mask 0x3F11 and distance 0xB for each
    // object 0x83.
    let mut q = game(1, false, 75);
    let mut world = World::new(1);
    let wanderer = monster(0x2F6, 50);
    q.units.insert(wanderer.unit(), wanderer);
    let index = q.find(int::UNKNOWN_DUPLICATE1).unwrap();
    q.list[index].sp.a3q7.wanderer_guid = 50;
    a3q7::timer(&mut q, index, 0, &mut world);
    assert_eq!(world.spawned.len(), 7);
    let Spawn::Found { size: 3, mask: 0x3F11, distance: 0xB, inner } = &world.spawned[0] else { panic!() };
    assert_eq!(**inner, Spawn::Object { class: 0x83, room: Some(1), x: 97, y: 200, mode: 0 });
    let Spawn::Found { inner, .. } = &world.spawned[6] else { panic!() };
    assert_eq!(**inner, Spawn::Object { class: 0x83, room: Some(1), x: 97, y: 203, mode: 0 });
}

#[test]
fn the_mephisto_bridge_moves_only_with_a_player_near() {
    // In approach mode 2 the bridge (0x155) moves from death to neutral only for a player in the
    // same room within distance < 0x12. Always reschedule event 7 after 0x18 frames.
    let mut q = game(1, false, 102);
    let mut world = World::new(1);
    let index = q.find(int::GUARDIAN).unwrap();
    q.list[index].sp.a3q6.mephisto_approach_mode = 2;
    let bridge = object(0x155, 8, 0);
    hooks::object_event(&mut q, bridge, Some(102), &mut world);
    assert_eq!(q.requests, vec![Request::SetEvent { unit: bridge.unit(), event: 7, delay: 0x18 }]);
    q.requests.clear();
    world.near = true;
    hooks::object_event(&mut q, bridge, Some(102), &mut world);
    assert_eq!(q.requests, vec![Request::SetMode { unit: bridge.unit(), mode: 1 }, Request::SetEvent { unit: bridge.unit(), event: 7, delay: 0x18 }]);
}

#[test]
fn the_durance_portal_completes_khalims_will_and_able_to_go_to_act_four() {
    // The Durance level 3 portal consumes held relics, completes Khalim's Will, grants Act IV
    // access, sets Act III introductions and sends 0x28 and 0x61 {4}.
    let mut q = game(1, false, 102);
    q.players[0].items.push(super::QuestItem { code: 0x2079_6571, ..Default::default() });
    hooks::hell_portal_act_change(&mut q, 0, 102);
    assert!(q.qget(0, real::KHALIM, qs::COMPLETED) && q.qget(0, real::ABLE_ACT4, qs::COMPLETED));
    assert_eq!(q.requests, vec![Request::RemoveItem { client: 0, code: 0x2079_6571 }]);
    let out = q.drain();
    assert_eq!(opcodes(&out), vec![0x28, 0x61]);
    assert_eq!(out[1].1, vec![0x61, 4]);
    for npc in hooks::NPCINTRO_ACT3 {
        assert_ne!(q.players[0].intro2 & 1 << spoken_bit(npc), 0);
    }
    // Using the portal from another level opens the bridge.
    hooks::hell_portal_act_change(&mut q, 0, 101);
    let index = q.find(int::GUARDIAN).unwrap();
    assert_eq!(q.list[index].sp.a3q6.mephisto_approach_mode, 2);
}

// ---- Act IV ---------------------------------------------------------------------------------

#[test]
fn failed_hellforge_hammer_placement_is_not_queued_again() {
    struct Blocked(u32);
    impl Seeds for Blocked {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
            assert!(matches!(spawn, Spawn::ItemDrop { code: item, quality: 7, .. } if *item == code(b"hfh ")));
            self.0 += 1;
            None
        }
    }

    let mut q = game(1, true, 107);
    let boss = monster(409, 51);
    assert!(q.attach(boss.guid, int::FORGE));
    let mut blocked = Blocked(0);
    q.on_monster_killed(boss, Some(0), None, &mut blocked);
    assert_eq!(blocked.0, 1);
    assert_eq!(q.list[q.find(int::FORGE).unwrap()].sp.a4q3.hammer_drops, 0);
    assert!(q.requests.is_empty());
}

#[test]
fn hells_forge_drops_seeded_act_three_gems_then_a_normal_rune() {
    // Each forge pass rolls a gem per pending drop from the current quality table. Expansion games
    // add a rune after quality 1. This seed yields gem indices 5 and 0 modulo seven, then Normal
    // rune index 3 modulo eleven.
    let mut q = game(1, true, 107);
    let mut world = World::new(1);
    let index = q.find(int::FORGE).unwrap();
    let data: &mut a4q3::Data = &mut q.list[index].sp.a4q3;
    data.drop_active = true;
    data.items_to_drop = 2;
    data.gem_quality = 1;
    hooks::object_event(&mut q, object(0x178, 4, 0), Some(107), &mut world);
    let codes: Vec<u32> = world.spawned.iter().map(|s| match s { Spawn::ItemDrop { code, .. } => *code, _ => 0 }).collect();
    assert_eq!(codes, vec![0x2077_7367, 0x2076_7367, 0x2034_3072]);
    assert!(!q.list[index].sp.a4q3.drop_active);
}

#[test]
fn tyrael_opens_act_five_only_in_the_expansion() {
    // In an expansion game Tyrael grants Act V access and sets Act II introductions. Expect 0x28,
    // 0x5D {0x17, alert 2} and 0x61 {5} in order.
    let mut world = World::new(1);
    let mut classic = game(1, false, 103);
    hooks::process_act_transition(&mut classic, 0, monster(367, 9), &mut world);
    assert!(classic.drain().is_empty());
    let mut q = game(1, true, 103);
    hooks::process_act_transition(&mut q, 0, monster(367, 9), &mut world);
    let out = q.drain();
    assert_eq!(opcodes(&out), vec![0x28, 0x5D, 0x61]);
    assert_eq!(out[1].1, quest_state(0x17, 2, 0, 0));
    assert_eq!(out[2].1, vec![0x61, 5]);
    assert_ne!(q.players[0].intro2 & 1 << spoken_bit(0xaf), 0);
}

// ---- Act V ----------------------------------------------------------------------------------

#[test]
fn the_baal_zoo_takes_the_first_seeded_row_with_the_zoo_flag() {
    // Try up to ten rows for the zoo flag. With 700 rows this seed draws 642, 652, 672, 137 and so
    // on. Send the chosen row to every player in 0x50 type 0x24.
    let mut q = game(2, true, 132);
    a5q6::init_zoo(&mut q, 700, &|row| row == 137);
    let index = q.find(int::EVE).unwrap();
    assert_eq!(q.list[index].sp.a5q6.quest_flags, 137);
    let out = q.drain();
    assert_eq!(out.len(), 2);
    // The first payload word carries the row and the others are zero.
    let ServerMessage::QuestSpecial(special) = ServerMessage::decode(&out[0].1).unwrap() else { panic!() };
    assert_eq!((special.quest, &special.payload[..2]), (0x24, &[137u8, 0][..]));
    // Ten misses leave row 0.
    let mut q = game(1, true, 132);
    a5q6::init_zoo(&mut q, 700, &|_| false);
    assert_eq!(q.list[q.find(int::EVE).unwrap()].sp.a5q6.quest_flags, 0);
}

#[derive(Default)]
struct MalahGrants {
    fail: bool,
    attempts: Vec<u32>,
}

impl Seeds for MalahGrants {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn reward_item_now(&mut self, client: usize, item: u32, level: i32, quality: u8, must_drop: bool) -> Option<u32> {
        assert_eq!((client, level, quality, must_drop), (0, 0, 2, true));
        self.attempts.push(item);
        (!self.fail).then_some(item)
    }
}

#[test]
fn malah_counts_and_announces_the_potion_only_after_creation() {
    let mut q = game(1, true, 0x6D);
    let malah = Some(monster(0x201, 11));
    let mut grants = MalahGrants { fail: true, ..Default::default() };
    let ice = int::PRISON_OF_ICE;
    q.on_npc_gossip(0, malah, 0x4E9F, &mut grants);
    let data = &q.quest(ice).sp.a5q3;
    assert_eq!((data.potions, data.potion_collected), (0, false));
    assert!(q.drain().is_empty() && q.requests.is_empty());
    grants.fail = false;
    for _ in 0..2 {
        q.on_npc_gossip(0, malah, 0x4E9F, &mut grants);
    }
    let data = &q.quest(ice).sp.a5q3;
    assert_eq!((data.potions, data.potion_collected), (1, true));
    assert_eq!(grants.attempts, [code(b"ice "); 2]);
    assert_eq!(q.drain(), [(0, quest_state(ice, 1, 0, 0))]);
    assert!(q.requests.is_empty());
}

#[test]
fn failed_malah_scroll_preserves_reward_credit_and_thawed_anya() {
    let mut q = game(1, true, 0x6D);
    let index = q.find(int::PRISON_OF_ICE).unwrap();
    q.list[index].sp.a5q3.anya_state = 1;
    q.list[index].prev = 5;
    q.qset(0, real::PRISON_OF_ICE, qs::REWARD_AWAITS);
    let before = q.players[0].record;
    let mut grants = MalahGrants { fail: true, ..Default::default() };
    q.on_npc_gossip(0, Some(monster(0x201, 11)), 0x4EA4, &mut grants);
    assert_eq!(grants.attempts, [code(b"tr2 ")]);
    assert_eq!(q.players[0].record, before);
    assert_eq!((q.list[index].prev, q.list[index].sp.a5q3.anya_state), (5, 1));
    assert!(q.drain().is_empty() && q.requests.is_empty());
}

#[test]
fn malah_spends_the_scroll_replacement_only_after_creation() {
    let mut q = game(1, true, 0x6D);
    let malah = Some(monster(0x201, 11));
    let ice = int::PRISON_OF_ICE;
    q.qset(0, real::PRISON_OF_ICE, qs::COMPLETED);
    q.qset(0, real::PRISON_OF_ICE, qs::STEP8);
    let mut grants = MalahGrants { fail: true, ..Default::default() };
    q.on_npc_gossip(0, malah, 0x4EA4, &mut grants);
    assert!(!q.quest(ice).sp.a5q3.scroll_given);
    grants.fail = false;
    for _ in 0..2 {
        q.on_npc_gossip(0, malah, 0x4EA4, &mut grants);
    }
    assert!(q.quest(ice).sp.a5q3.scroll_given);
    assert_eq!(grants.attempts, [code(b"tr2 "); 2]);
    assert!(q.drain().is_empty() && q.requests.is_empty());
}

#[test]
fn prison_of_ice_targets_inactive_monsters_in_act_five() {
    use super::{Args, a5q3, ev};

    let mut q = game(1, true, 0x70);
    let mut world = World::new(1);
    let index = q.find(int::PRISON_OF_ICE).unwrap();
    q.list[index].sp.a5q3.town_anya_spawned = true;
    q.list[index].sp.a5q3.rescued_anya_alive = true;
    let enter = Args { player: Some(0), new: 0x70, ..Args::default() };
    a5q3::call(&mut q, index, ev::LEVEL_CHANGE, &enter, &mut world);
    let inactive = |class| Request::RemoveInactive { act: hooks::ACT_V, unit_type: unit::MONSTER, class };
    assert_eq!(q.requests, [inactive(0x200), inactive(0x202)]);

    q.requests.clear();
    q.qset(0, real::PRISON_OF_ICE, qs::REWARD_AWAITS);
    q.list[index].sp.a5q3.anya_state = 1;
    let reward = Args { player: Some(0), old: 0x201, new: 0x4EA4, ..Args::default() };
    a5q3::call(&mut q, index, ev::NPC_MESSAGE, &reward, &mut MalahGrants::default());
    assert!(q.requests.contains(&inactive(0x20F)));
}

#[test]
fn frozen_anya_marker_retries_only_through_event_seven() {
    let mut q = game(1, true, 114);
    let marker = object(460, 19, 0);
    hooks::object_event(&mut q, marker, Some(114), &mut Vec::<Seed>::new());
    assert_eq!(q.requests, [Request::SetEvent { unit: marker.unit(), event: 7, delay: 25 }]);
    assert!(!q.quest(int::PRISON_OF_ICE).sp.a5q3.frozen_object_spawning);

    q.requests.clear();
    let mut world = World::new(1);
    for _ in 0..2 {
        hooks::object_event(&mut q, marker, Some(114), &mut world);
    }
    assert_eq!(world.spawned, [Spawn::Object { class: 558, room: marker.room, x: marker.x, y: marker.y, mode: 0 }]);
    let ice = q.quest(int::PRISON_OF_ICE).sp.a5q3.frozen_object_guid;
    assert_eq!(q.requests, [Request::InitFlags { unit: q.unit(unit::OBJECT, ice).unwrap().unit() }]);
}

#[test]
fn anya_escape_portal_waits_for_rescue_then_closes_in_two_stages() {
    let mut q = game(1, true, 114);
    q.room_levels.insert(1, 114);
    let index = q.find(int::PRISON_OF_ICE).unwrap();
    let mut portal = object(0xBD, 21, 1);
    let unit = portal.unit();
    let mut world = World::new(1);
    for (reachable, next) in [(false, Some(2)), (false, None), (true, Some(3)), (true, Some(4)), (true, None)] {
        q.list[index].sp.a5q3.anya_reachable = reachable;
        hooks::object_event(&mut q, portal, Some(114), &mut world);
        assert_eq!(q.requests.pop(), Some(Request::SetEvent { unit, event: 7, delay: 25 }));
        assert_eq!(q.requests.pop(), next.map(|mode| Request::SetMode { unit, mode }));
        assert!(q.requests.is_empty());
        if let Some(mode) = next {
            portal.mode = mode;
        }
    }
}

#[test]
fn failed_anya_thaw_does_not_queue_an_untracked_monster() {
    use super::a5q3;

    let mut q = game(1, true, 114);
    let index = q.find(int::PRISON_OF_ICE).unwrap();
    let ice = object(558, 20, 0);
    q.units.insert(ice.unit(), ice);
    a5q3::init_frozen_anya(&mut q, ice);
    let data = &mut q.list[index].sp.a5q3;
    data.transform_complete = true;
    data.transform_step = 1;
    data.transform_xy = (ice.x, ice.y);
    assert!(!a5q3::timer(&mut q, index, a5q3::TIMER_TRANSFORM, &mut Vec::<Seed>::new()));
    let data = &q.list[index].sp.a5q3;
    assert_eq!(data.transform_step, 2);
    assert!(data.transform_complete && !data.anya_transformed);
    assert!(q.requests.is_empty());
}

#[test]
fn native_warlock_anya_reward_draws_once_from_the_eligible_tier() {
    #[derive(Default)]
    struct Grants(Vec<u32>);
    impl Seeds for Grants {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn reward_item_now(&mut self, client: usize, item: u32, _: i32, quality: u8, must_drop: bool) -> Option<u32> {
            assert_eq!((client, quality, must_drop), (0, 6, true));
            self.0.push(item);
            Some(item)
        }
    }

    let r = real::PRISON_OF_ICE;
    let anya = Some(monster(0x200, 10));
    for (difficulty, level, expected) in [(0, 70, b"wa2 "), (1, 45, b"wa2 "), (1, 46, b"wa7 "), (2, 65, b"wa2 "), (2, 66, b"wac ")] {
        let mut q = game(1, true, 109);
        q.difficulty = difficulty;
        q.players[0].class = 7;
        q.players[0].char_level = level;
        q.qset(0, r, qs::REWARD_AWAITS);
        q.qset(0, r, qs::STEP8);
        let mut seed = Seed::from_words(2, 666);
        q.seed = seed.clone();
        assert_eq!(seed.draw_below(5), 1);
        let mut grants = Grants::default();
        q.on_npc_gossip(0, anya, 0x4EA8, &mut grants);
        q.on_npc_gossip(0, anya, 0x4EA8, &mut grants);
        assert_eq!(grants.0, [code(expected)]);
        assert_eq!(q.seed, seed);
        assert!(q.qget(0, r, qs::COMPLETED) && q.qget(0, r, qs::STEP10));
        assert!(!q.qget(0, r, qs::REWARD_AWAITS));
    }
}

#[test]
fn anya_reward_waits_for_creation_in_either_reward_order() {
    #[derive(Default)]
    struct Rewards(Vec<u32>);
    impl Seeds for Rewards {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn reward_item_now(&mut self, client: usize, item: u32, level: i32, quality: u8, must_drop: bool) -> Option<u32> {
            assert_eq!((client, level, quality, must_drop), (0, 65, 6, true));
            self.0.push(item);
            // Fail the first creation even though the selected code is valid.
            (self.0.len() > 1).then_some(item)
        }

        fn drop_sound(&mut self, item: u32) -> u16 {
            assert_eq!(item, code(b"ba1 "));
            123
        }
    }

    let r = real::PRISON_OF_ICE;
    let anya = Some(monster(0x200, 10));
    let malah = Some(monster(0x201, 11));
    for malah_first in [false, true] {
        let mut world = Rewards::default();
        let mut grants = MalahGrants::default();
        let mut q = game(1, true, 0x6D);
        q.difficulty = 2;
        q.players[0].char_level = 65;
        q.qset(0, r, qs::REWARD_AWAITS);
        if malah_first {
            q.on_npc_gossip(0, malah, 0x4EA4, &mut grants);
            q.drain();
        }
        assert_eq!(q.qget(0, r, qs::STEP8), malah_first);
        let before = q.players[0].record;
        q.seed = Seed::from_words(2, 666);
        q.on_npc_gossip(0, anya, 0x4EA8, &mut world);
        assert_eq!(world.0, [code(b"ba2 ")]);
        assert_eq!(q.players[0].record, before);
        assert!(q.drain().is_empty());

        q.on_npc_gossip(0, anya, 0x4EA8, &mut world);
        assert_eq!(world.0, [code(b"ba2 "), code(b"ba1 ")]);
        assert_eq!(q.drain(), [(0, quest_state(int::PRISON_OF_ICE, 0x10, 0, 123))]);
        assert!(q.qget(0, r, qs::STEP9) && q.qget(0, r, qs::STEP10));
        assert_eq!(q.qget(0, r, qs::REWARD_AWAITS), !malah_first);
        assert_eq!(q.qget(0, r, qs::COMPLETED), malah_first);

        let seed = q.seed.clone();
        q.on_npc_gossip(0, anya, 0x4EA8, &mut world);
        assert_eq!(q.seed, seed);
        assert!(q.drain().is_empty());
        if !malah_first {
            q.on_npc_gossip(0, malah, 0x4EA4, &mut grants);
            let info = super::quest_info(6, 0, q.rec(0), 0);
            assert_eq!(q.drain(), [(0, quest_state(int::PRISON_OF_ICE, 2, 0, 0)), (0, info)]);
        }
        assert!(q.qget(0, r, qs::STEP8) && q.qget(0, r, qs::COMPLETED));
        assert!(!q.qget(0, r, qs::REWARD_AWAITS));
        assert_eq!(grants.attempts, [code(b"tr2 ")]);
        assert!(q.requests.is_empty());
    }
}

#[test]
fn anya_portal_failures_leave_only_the_quest_retry() {
    use super::{a5q3, a5q4};

    let mut q = game(1, true, 0x6D);
    q.room_levels.insert(1, 0x6D);
    let ice = q.find(int::PRISON_OF_ICE).unwrap();
    let betrayal = q.find(int::BETRAYAL).unwrap();
    let thawed = monster(0x20F, 9);
    let anya = monster(0x200, 10);
    let mut unavailable = Vec::<Seed>::new();
    q.list[ice].sp.a5q3.anya_state = 1;
    a5q3::store_anya_position(&mut q, thawed);
    assert!(!a5q3::spawn_portal_near_anya(&mut q, Target { room: None, ..thawed }, &mut unavailable));
    assert_eq!(q.list[ice].sp.a5q3.anya_position, (103, 203));
    assert!(!a5q3::spawn_portal_near_anya(&mut q, thawed, &mut unavailable));
    assert!(!q.list[ice].sp.a5q3.anya_portal_created);
    q.list[betrayal].sp.a5q4.halls_of_pain_waypoint = true;
    a5q4::npc_spawn_portal_in_act5(&mut q, anya, &mut unavailable);
    assert!(q.list[betrayal].sp.a5q4.halls_of_pain_waypoint);
    assert!(q.requests.is_empty());

    let mut world = World::new(1);
    for _ in 0..2 {
        assert!(a5q3::spawn_portal_near_anya(&mut q, thawed, &mut world));
        a5q4::npc_spawn_portal_in_act5(&mut q, anya, &mut world);
    }
    assert_eq!(world.spawned, [
        Spawn::Object { class: 0xBD, room: Some(1), x: 103, y: 203, mode: 1 },
        Spawn::Portal { class: 0x3C, room: Some(1), x: 110, y: 205, level: 0x79, mode: 0 },
    ]);

    let marker = object(0x1CB, 19, 0);
    q.list[betrayal].sp.a5q4.notified_completion = true;
    hooks::object_event(&mut q, marker, Some(0x6D), &mut unavailable);
    assert_eq!(q.requests, [Request::SetEvent { unit: marker.unit(), event: 7, delay: 12 }]);
}

#[test]
fn the_ancients_statues_spawn_their_ancient_from_the_object_event() {
    // Statue 0x1DA spawns superunique 0x2D at its position and enters mode 4. A statue in hit
    // recovery spawns nothing.
    let mut q = game(1, true, 120);
    let mut world = World::new(1);
    hooks::object_event(&mut q, object(0x1DA, 6, 4), Some(120), &mut world);
    assert!(world.spawned.is_empty());
    let statue = object(0x1DA, 6, 0);
    hooks::object_event(&mut q, statue, Some(120), &mut world);
    assert_eq!(world.spawned, vec![Spawn::SuperUnique { super_unique: 0x2D, room: Some(1), x: 100, y: 200 }]);
    assert_eq!(q.requests[0], Request::SetMode { unit: statue.unit(), mode: 4 });
}

#[test]
fn failed_ancient_death_effect_does_not_queue_an_untargeted_retry() {
    let mut q = game(1, true, 120);
    let statue = object(0x1DC, 0x8000_0007, 4);
    let ancient = monster(0x21C, 42);
    let index = q.find(int::RITE).unwrap();
    let rite = &mut q.list[index].sp.a5q5;
    rite.fight_started = true;
    rite.ancients_active = true;
    rite.alive = 3;
    rite.statue_guid[2] = statue.guid;
    q.units.insert(statue.unit(), statue);
    q.attach(ancient.guid, int::RITE);

    // A seed-only host cannot launch the effect. The kill still counts.
    q.on_monster_killed(ancient, Some(0), None, &mut Vec::<Seed>::new());
    assert_eq!(q.list[index].sp.a5q5.alive, 2);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(Spawn::Missile { .. }) | Request::MissileTargetX { .. })));
}

#[test]
fn baal_death_does_not_retry_failed_launch_or_tyrael_placement() {
    let mut q = game(0, true, a5q6::WORLDSTONE_CHAMBER);
    let baal = monster(0x220, 42);
    q.attach(baal.guid, int::EVE);
    let mut unavailable = Vec::<Seed>::new();
    q.on_monster_killed(baal, None, None, &mut unavailable);
    assert!(q.requests.is_empty());

    let at = Target { unit_type: unit::MISSILE, guid: 7, class: 625, room: Some(3), x: 90, y: 125, mode: 0 };
    a5q6::spawn_tyrael(&mut q, at, &mut unavailable);
    assert!(q.requests.is_empty());
    let mut world = World::new(0);
    a5q6::spawn_tyrael(&mut q, at, &mut world);
    assert_eq!(world.spawned, [Spawn::Found {
        size: 5, mask: 0x400, distance: 0x13,
        inner: Box::new(Spawn::MonsterAt { class: 0x209, room: Some(3), x: 85, y: 120, mode: 1, radius: 4, flags: 0x42 }),
    }]);
}

#[test]
fn the_worldstone_chamber_is_blocked_while_baal_lives() {
    // The Worldstone Chamber remains blocked until the Throne stairs open.
    let q = game(1, true, 131);
    assert_eq!(hooks::special_level_condition(&q, Some(131), 131, 132), u32::from(a5q6::is_baal_alive(&q)));
}

// ---- Introduction quests 38-40 ----------------------------------------------------------------

#[test]
fn act_two_greeters_pick_the_class_line_and_remember_the_answer() {
    // Elzix (0xC7) offers line 1 to class 2 and line 0 otherwise. Messages 0xCC and 0xCB record the
    // introduction.
    let mut q = game(1, false, 40);
    q.text = Some(Vec::new());
    let index = q.find(int::SIMPLE2).unwrap();
    assert_eq!(q.list[index].kind, Kind::Simple38);
    q.players[0].class = 2;
    let elzix = monster(0xC7, 20);
    let args = super::Args { player: Some(0), target: Some(elzix), ..Default::default() };
    simple::call(&mut q, index, super::ev::NPC_ACTIVATE, &args);
    // Select Elzix's entries from dialogue table 1.
    let rows: Vec<(u8, u16)> = gossip::QUEST38[1].iter().filter(|row| i32::from(row.0) == 0xC7).map(|row| (if row.2 == 1 { 0 } else { row.2 }, row.1)).rev().collect();
    assert!(!rows.is_empty());
    assert_eq!(q.text.clone().unwrap(), rows);
    let answer = super::Args { player: Some(0), old: 0xC7, new: 0xCB, ..Default::default() };
    simple::call(&mut q, index, super::ev::NPC_MESSAGE, &answer);
    assert_ne!(q.players[0].spoken & 1 << spoken_bit(0xC7), 0);
}

#[test]
fn malah_opens_the_siege_after_her_introduction() {
    // Malah prompts until spoken to. Messages 0x4E45..=0x4E47 record the conversation and advance
    // the introduced Siege on Harrogath from state 0 to 1.
    let mut q = game(1, true, 109);
    let index = q.find(int::SIMPLE4).unwrap();
    assert!(simple::active(&q, Kind::Simple40, 0x201, 0));
    let answer = super::Args { player: Some(0), old: 0x201, new: 0x4E46, ..Default::default() };
    simple::call(&mut q, index, super::ev::NPC_MESSAGE, &answer);
    assert!(!simple::active(&q, Kind::Simple40, 0x201, 0));
    let siege = q.find(int::SIEGE).unwrap();
    assert_eq!(q.list[siege].state, 1);
}

#[test]
fn introduction_flags_follow_check_introduction_flag_by_internal_quest_id() {
    // Read the introduction flag by internal ID. Simple quests start with it clear.
    let q = game(1, true, 1);
    assert!(hooks::check_introduction_flag(&q, int::DEN));
    assert!(!hooks::check_introduction_flag(&q, int::SIMPLE3));
    assert_eq!(hooks::sisters_flag(&q), 0);
}

// ---- Leave ----------------------------------------------------------------------------------

#[test]
fn the_session_leave_runs_the_handlers_and_drops_the_player_from_the_list() {
    // Send event 10 to every quest before removing the player. Reject a second disconnect for the
    // same index.
    let mut q = game(2, true, 1);
    let mut world = World::new(2);
    let leaving = super::session::LeavingPlayer { player: 1, items: Vec::new() };
    let outcome = super::session::player_leave_game(&mut q, leaving.clone(), &mut world).unwrap();
    assert!(outcome.packets.iter().all(|(to, _)| *to != 1));
    assert!(q.players[1].left);
    assert!(super::session::player_leave_game(&mut q, leaving, &mut world).is_none());
}

#[test]
fn prison_of_ice_departure_filters_lookups_without_suppressing_item_callbacks() {
    use super::session::{LeavingPlayer, player_leave_game_with_lookup};

    let mut q = game(2, true, 109);
    let blade = q.find(int::BLADE).unwrap();
    let ice = q.find(int::PRISON_OF_ICE).unwrap();
    q.list[blade].sp.a3q3.blade_item_count = 1;
    q.list[ice].sp.a5q3.potions = 1;
    // Both items are present, but neither qualifies for a lookup by code. Only the blade
    // has a per-item callback that reads the departing item's GUID.
    let items = vec![
        QuestItem { guid: 500, code: code(b"g33 "), quest: int::BLADE + 1 },
        QuestItem { guid: 501, code: code(b"ice "), quest: 32 },
    ];
    player_leave_game_with_lookup(&mut q, LeavingPlayer { player: 1, items }, Some(Vec::new()), &mut World::new(2)).unwrap();
    assert_eq!(q.list[blade].sp.a3q3.blade_item_count, 0);
    assert_eq!(q.list[ice].sp.a5q3.potions, 1);
}

// Boss kills dispatched to the monster's attached quest.

fn place(q: &mut Quests, player: usize, level: i32, room: u32) {
    q.players[player].level = Some(level);
    q.players[player].room = Some(room);
}

fn sounds(q: &Quests) -> Vec<(usize, u16)> {
    q.requests.iter().filter_map(|r| if let Request::Sound { client, sound, only_self: true } = r { Some((*client, *sound)) } else { None }).collect()
}

fn statuses(q: &Quests) -> Vec<(usize, u32)> {
    q.requests.iter().filter_map(|r| if let Request::SetClientStatus { client, status } = r { Some((*client, *status)) } else { None }).collect()
}

fn drops(world: &World) -> Vec<u32> {
    world.spawned.iter().filter_map(|s| if let Spawn::ItemDrop { code, quality: 2, level: -1, .. } = s { Some(*code) } else { None }).collect()
}

/// Whether the player both just completed and awaits a reward, and whether completion is blocked.
fn credit(q: &Quests, player: usize, quest: u8) -> (bool, bool) {
    (q.qget(player, quest, qs::JUST_COMPLETED) && q.qget(player, quest, qs::REWARD_AWAITS), q.qget(player, quest, qs::CANNOT_COMPLETE))
}

#[test]
fn blood_raven_credits_her_room_and_the_act_one_party_and_locks_out_the_rest() {
    // Blood Raven's death advances state 4 and credits players in her room or adjacent rooms and
    // their Act I party members. Notify everyone else of missed credit, play sound 0x22 and
    // schedule the completion notice after 0xF ticks.
    let mut q = game(4, false, 17);
    let mut world = World::new(4);
    place(&mut q, 0, 17, 5); // the killer, in her room
    place(&mut q, 1, 17, 6); // adjacent to her room
    place(&mut q, 2, 1, 40); // in town, partied with the killer
    place(&mut q, 3, 3, 50); // Cold Plains, no party
    q.adjacent_rooms.insert(5, vec![6]);
    q.players[0].party = 7;
    q.players[2].party = 7;
    let raven = Target { room: Some(5), ..monster(0x10B, 0x77) };
    assert!(q.attach(raven.guid, int::BURIAL));
    q.on_monster_killed(raven, Some(0), Some(0x1A), &mut world);
    let index = q.find(int::BURIAL).unwrap();
    assert_eq!(q.list[index].state, 4);
    assert!(q.list[index].sp.a1q2.blood_raven_killed && q.list[index].sp.a1q2.blood_raven == 0x77);
    for player in 0..3 {
        assert_eq!(credit(&q, player, real::BURIAL), (true, false), "player {player}");
    }
    assert_eq!(credit(&q, 3, real::BURIAL), (false, true));
    assert_eq!(sounds(&q), vec![(0, 0x22), (1, 0x22), (2, 0x22)]);
    assert!(q.game_flag(real::BURIAL, qs::JUST_COMPLETED));
    assert!(q.drain().iter().any(|(client, _)| *client == 3));
}

#[test]
fn andariel_drops_two_chipped_and_one_flawed_gem_from_the_quest_seed() {
    // An eligible killer gets client status 1 and three normal drops. Quest rolls modulo seven give
    // 5, 0 and 6 for `gcw `, `gcv ` and `sku `. Check Catacombs level 4 including the killer,
    // skipping completed and previously finished records. Share party credit, mark missed credit
    // and play 0x21 for players with RewardAwaits and JustCompleted.
    let mut q = game(3, false, 37);
    let mut world = World::new(3);
    place(&mut q, 2, 1, 40);
    let andariel = monster(156, 0x99);
    assert!(q.attach(andariel.guid, int::ANDARIEL));
    q.on_monster_killed(andariel, Some(0), None, &mut world);
    assert_eq!(drops(&world), vec![code(b"gcw "), code(b"gcv "), code(b"sku ")]);
    assert_eq!(statuses(&q), vec![(0, 1), (0, 1), (1, 1)]);
    assert_eq!(credit(&q, 0, real::ANDARIEL), (true, false));
    assert_eq!(credit(&q, 1, real::ANDARIEL), (true, false));
    assert_eq!(credit(&q, 2, real::ANDARIEL), (false, true));
    assert_eq!(sounds(&q), vec![(0, 0x21), (1, 0x21)]);
    let index = q.find(int::ANDARIEL).unwrap();
    let data = &q.list[index].sp.a1q6;
    assert!(data.andariel_killed && data.andariel_guid == 0x99 && data.death_counter == 1);
    assert_eq!((data.cain.clone(), data.akara.clone(), data.kashya.clone()), (vec![1, 2], vec![1, 2], vec![1, 2]));
    assert_eq!(q.list[index].state, 4);
}

#[test]
fn radament_drops_a_book_of_skill_for_each_credited_player_without_one() {
    // Radament's death advances state 4. Nearby players receive JustCompleted, RewardAwaits and
    // step 5. Mark missed credit, drop a book per step 5 player without one, play 0x32 for new
    // completions and schedule the update after 0xC ticks.
    let mut q = game(3, false, 49);
    let mut world = World::new(3);
    place(&mut q, 0, 49, 8);
    place(&mut q, 1, 49, 9);
    place(&mut q, 2, 40, 60);
    q.adjacent_rooms.insert(8, vec![9]);
    q.players[1].items.push(QuestItem { guid: 0x500, code: code(b"ass "), quest: 0 });
    let radament = Target { room: Some(8), ..monster(229, 0x88) };
    assert!(q.attach(radament.guid, int::RADAMENT));
    q.on_monster_killed(radament, Some(0), None, &mut world);
    for player in 0..2 {
        assert_eq!(credit(&q, player, real::RADAMENT), (true, false), "player {player}");
        assert!(q.qget(player, real::RADAMENT, qs::STEP5));
    }
    assert_eq!(credit(&q, 2, real::RADAMENT), (false, true));
    assert_eq!(drops(&world), vec![code(b"ass ")]);
    assert_eq!(sounds(&q), vec![(0, 0x32), (1, 0x32)]);
    let index = q.find(int::RADAMENT).unwrap();
    assert!(q.list[index].sp.a2q1.end_scheduled && q.list[index].state == 4);
}

#[test]
fn mephisto_completes_durance_three_and_drops_a_soulstone_per_new_finisher() {
    // Mephisto's death advances state 6. Count eligible kills and players on Durance level 3
    // without Completed or step 0x11. Grant JustCompleted, Completed, step 0x11 and client status
    // 3. Exclude completed or step 0x11 players from missed credit. Play 0x42 and drop a soulstone
    // for each counted player.
    let mut q = game(4, false, 102);
    let mut world = World::new(4);
    q.qset(2, real::GUARDIAN, qs::STEP11);
    place(&mut q, 3, 75, 70);
    let mephisto = monster(242, 0x66);
    assert!(q.attach(mephisto.guid, int::GUARDIAN));
    q.on_monster_killed(mephisto, Some(0), None, &mut world);
    let index = q.find(int::GUARDIAN).unwrap();
    assert_eq!(q.list[index].state, 6);
    assert_eq!(statuses(&q), vec![(0, 3), (1, 3)]);
    for player in 0..2 {
        assert!(q.qget(player, real::GUARDIAN, qs::COMPLETED) && q.qget(player, real::GUARDIAN, qs::JUST_COMPLETED));
    }
    assert!(!q.qget(2, real::GUARDIAN, qs::COMPLETED) && !q.qget(2, real::GUARDIAN, qs::CANNOT_COMPLETE));
    assert!(q.qget(3, real::GUARDIAN, qs::CANNOT_COMPLETE));
    assert_eq!(sounds(&q), vec![(0, 0x42), (1, 0x42)]);
    assert_eq!(drops(&world), vec![code(b"mss "); 2]);
    let data = &q.list[index].sp.a3q6;
    assert_eq!((data.player_count, data.soulstone_count, data.mephisto_approach_mode), (2, 2, 2));
    assert!(q.game_flag(real::GUARDIAN, qs::JUST_COMPLETED));
}

mod act4_spawn_timers;

#[test]
fn izual_credits_nearby_players_and_his_spirit_rises_at_the_death_spot() {
    // Izual's death advances state 4. Clear the killer's steps and set JustCompleted and
    // RewardAwaits. Check nearby rooms and mark missed credit. After three ticks, spawn spirit
    // 0x196 at the death point in skill mode 1, trying radius -1 first.
    let mut q = game(3, false, 105);
    let mut world = World::new(3);
    q.qset(0, real::FALLEN_ANGEL, qs::STEP3);
    place(&mut q, 1, 105, 2);
    place(&mut q, 2, 103, 80);
    q.adjacent_rooms.insert(1, vec![2]);
    let izual = Target { x: 5000, y: 6000, ..monster(256, 0x55) };
    assert!(q.attach(izual.guid, int::FALLEN_ANGEL));
    q.on_monster_killed(izual, Some(0), None, &mut world);
    assert_eq!(credit(&q, 0, real::FALLEN_ANGEL), (true, false));
    assert!(!q.qget(0, real::FALLEN_ANGEL, qs::STEP3));
    assert_eq!(credit(&q, 1, real::FALLEN_ANGEL), (true, false));
    assert_eq!(credit(&q, 2, real::FALLEN_ANGEL), (false, true));
    let index = q.find(int::FALLEN_ANGEL).unwrap();
    assert!(q.list[index].sp.a4q1.spawn_timer_added);
    assert!(a4q1::timer(&mut q, index, 0, &mut world));
    assert_eq!(world.spawned, vec![Spawn::MonsterAt { class: 0x196, room: Some(301), x: 5000, y: 6000, mode: 8, radius: -1, flags: 0 }]);
    assert!(!q.list[index].sp.a4q1.spawn_timer_added);
}

fn packets_for(out: &[(usize, Vec<u8>)], client: usize) -> Vec<&[u8]> {
    out.iter().filter(|(to, _)| *to == client).map(|(_, packet)| packet.as_slice()).collect()
}

#[test]
fn shenk_credits_his_room_and_act_five_party_members_and_tells_every_player() {
    // Credit players near Shenk and their Act V party members with RewardAwaits and JustCompleted.
    // Mark missed credit, play 0x50 and broadcast event 0xF.
    let mut q = game(6, true, 110);
    let mut world = World::new(6);
    place(&mut q, 0, 110, 10);
    place(&mut q, 1, 110, 11);
    place(&mut q, 2, 109, 20); // partied, in Harrogath
    place(&mut q, 3, 75, 30); // partied, in Act III
    place(&mut q, 4, 111, 40); // unpartied, only Shenk's room lists this neighbor
    place(&mut q, 5, 110, 10);
    q.qset(5, real::SIEGE, qs::COMPLETED);
    q.adjacent_rooms.insert(11, vec![10]);
    q.adjacent_rooms.insert(10, vec![40]);
    for player in [0, 2, 3] {
        q.players[player].party = 4;
    }
    let shenk = Target { room: Some(10), ..monster(0x1E8, 0x44) };
    assert!(q.attach(shenk.guid, int::SIEGE));
    q.on_monster_killed(shenk, Some(0), Some(0x2A), &mut world);
    for player in 0..3 {
        assert_eq!(credit(&q, player, real::SIEGE), (true, false), "player {player}");
    }
    assert_eq!(credit(&q, 3, real::SIEGE), (false, true));
    assert_eq!(credit(&q, 4, real::SIEGE), (false, true));
    assert_eq!(credit(&q, 5, real::SIEGE), (false, false));
    assert_eq!(sounds(&q), vec![(0, 0x50), (1, 0x50), (2, 0x50)]);
    assert!(q.game_flag(real::SIEGE, qs::JUST_COMPLETED));

    // Lockout precedes the updated record and event. Only Act V sees the journal refresh.
    let out = q.drain();
    let event = ServerMessage::UniqueEvent(s2c::UniqueEvent { event: 0x0f }).encode();
    let reward = quest_state(int::SIEGE, 0, 3, 0);
    let missed = quest_state(int::SIEGE, 0, 0x0c, 0);
    for client in 0..6 {
        let info = super::quest_info(6, 0, q.rec(client), 0);
        let expected: Vec<&[u8]> = match client {
            0..=2 => vec![&info, &event, &reward],
            3 => vec![&missed, &info, &event],
            4 => vec![&missed, &info, &event, &missed],
            _ => vec![&info, &event],
        };
        assert_eq!(packets_for(&out, client), expected, "client {client}");
    }
}

#[test]
fn worldstone_portal_saves_existing_step10_and_busy_players_before_the_cinematic() {
    let mut q = game(3, true, a5q6::WORLDSTONE_CHAMBER);
    q.open_host = true;
    let index = q.find(int::EVE).unwrap();
    q.list[index].sp.a5q6.last_portal_mode = 2;
    q.players[0].left = true;
    q.players[1].client = 7;
    q.players[1].record[usize::from(real::EVE)] = 0x2401;
    q.players[2].record[usize::from(real::EVE)] = 0x2001;
    q.players[2].trade_busy = true;
    for player in [1, 2] {
        a5q6::tyrael_portal_to_end(&mut q, &super::ObjectOperate { player, ..Default::default() });
    }
    let save = |client| Request::SaveBaal { operator: Some(client), words: vec![(7, 0x2401), (2, 0x2001)] };
    assert_eq!(q.requests, [
        Request::InitLevel { client: 7, level: 109 },
        save(7),
        Request::ClearInteraction { client: 7 },
        Request::InitLevel { client: 2, level: 109 },
        save(2),
    ]);
    assert_eq!(q.drain(), [(7, ServerMessage::Cinematic(s2c::Cinematic { cinematic: 7 }).encode())]);
    assert!(q.qget(1, real::EVE, qs::STEP10));
    assert!(!q.qget(2, real::EVE, qs::STEP10));
}

#[test]
fn baal_sends_the_event_before_credit_and_limits_titles_and_alerts_to_new_finishers() {
    let mut q = game(6, true, a5q6::WORLDSTONE_CHAMBER);
    let mut world = World::new(6);
    place(&mut q, 1, a5q6::WORLDSTONE_CHAMBER, 2); // unpartied witness in another room
    place(&mut q, 2, 109, 3); // party member in Harrogath
    place(&mut q, 3, 75, 4); // party member in Act III
    place(&mut q, 4, 109, 3); // observer beside the party member
    q.qset(5, real::EVE, qs::COMPLETED);
    for player in [0, 2, 3] {
        q.players[player].party = 4;
    }
    let before: Vec<_> = (0..6).map(|p| super::quest_info(6, 0, q.rec(p), 0)).collect();
    let baal = monster(0x220, 0x45);
    assert!(q.attach(baal.guid, int::EVE));
    q.on_monster_killed(baal, Some(0), None, &mut world);

    let out = q.drain();
    let event = ServerMessage::UniqueEvent(s2c::UniqueEvent { event: 0x13 }).encode();
    let update = quest_state(int::EVE, 0, 4, 0);
    let missed = quest_state(int::EVE, 0, 0x0c, 0);
    let alert = quest_state(int::EVE, 2, 0, 0);
    for (client, info) in before.iter().enumerate() {
        let expected: Vec<&[u8]> = match client {
            0..=2 => vec![info, &event, &update, &alert],
            3 => vec![info, &event, &missed],
            4 => vec![info, &event, &update, &missed],
            _ => vec![info, &event],
        };
        assert_eq!(packets_for(&out, client), expected, "client {client}");
        assert_eq!(q.qget(client, real::EVE, qs::COMPLETED), matches!(client, 0..=2 | 5));
        assert_eq!(q.qget(client, real::EVE, qs::JUST_COMPLETED), client <= 2);
        assert_eq!(q.qget(client, real::EVE, qs::CANNOT_COMPLETE), matches!(client, 3 | 4));
    }
    assert_eq!(statuses(&q), vec![(0, 5), (1, 5), (2, 5)]);
    assert_eq!(sounds(&q), vec![(0, 0x53), (1, 0x53), (2, 0x53)]);
    assert_eq!(q.requests.iter().filter(|r| matches!(r, Request::DropGold { .. })).count(), 2);
    assert_eq!(q.requests.iter().filter(|r| matches!(r, Request::SaveFile)).count(), 1);
}
