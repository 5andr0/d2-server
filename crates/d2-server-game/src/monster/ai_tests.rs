//! Each scenario checks the host calls, final seed and AI state after one decision.

use std::{cell::RefCell, env, path::PathBuf};

use super::{
    ai::{
        AiGeneral, AiHost, AiMonster, AiOutcome, AiParam, ModeChange, MonStatsAi, UnitId,
        execute_ai, ported_general_rows,
    },
    ai_vectors::VECTORS,
    monstats::{MONSTATS_MEMBER, MONSTATS2_MEMBER, MonStatsTable},
};
use crate::seed::Seed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Call {
    Transition { mode: u32, target: u32, x: i32, y: i32, reset: bool },
    RemoveTimers(u32),
    SetEvent { kind: u32, frame: u32 },
    StepNum(u8),
    PathOverride { path_type: i32, velocity: i32, steps: u8 },
    ResetPathOverrides,
    FreeAi,
    WalkTowards { target: u32, offset: u8, flag: i32 },
    Sound(u32),
    CreateMinion(i32),
    CreateAiCmd(i32),
    DoorScan { radius: u32 },
    Interact { kind: u32, guid: u32 },
    LosScan { target: u32, kind: u32 },
}

pub(super) struct PlayerIn {
    pub(super) tag: u32,
    pub(super) pos: (i32, i32),
    pub(super) act: u8,
    pub(super) town: bool,
    pub(super) dead: bool,
    pub(super) los_blocked: bool,
    pub(super) table: usize,
}

pub(super) struct CorpseIn {
    pub(super) tag: u32,
    pub(super) mode: u32,
    pub(super) distance: i32,
}

pub(super) struct OwnerIn {
    pub(super) kind: u32,
    pub(super) tag: u32,
    pub(super) pos: (i32, i32),
    pub(super) dead: bool,
    pub(super) missing: bool,
}

pub(super) struct AiVector {
    pub(super) name: &'static str,
    pub(super) ai: i16,
    pub(super) difficulty: u8,
    pub(super) frame: u32,
    pub(super) aip: [[i16; 3]; 8],
    pub(super) aidist: [u8; 3],
    pub(super) mon_flags: [u8; 4],
    pub(super) mon2_mdt: [u8; 2],
    pub(super) mode: u32,
    pub(super) ai_state: i32,
    pub(super) seed: (u32, u32),
    pub(super) ai_flags: u32,
    pub(super) arg0: i32,
    pub(super) stunned: bool,
    pub(super) decrepify: bool,
    pub(super) level: i32,
    pub(super) los_draw: bool,
    pub(super) monster_pos: (i32, i32),
    pub(super) players: &'static [PlayerIn],
    pub(super) melee: bool,
    pub(super) block_player: bool,
    pub(super) ai_cmd: Option<[i32; 5]>,
    pub(super) find_unit: bool,
    pub(super) owner_is_self: bool,
    pub(super) walk_towards: i32,
    pub(super) transition_result: i32,
    pub(super) corpses: &'static [CorpseIn],
    pub(super) spc_walk: u8,
    pub(super) can_hit: bool,
    pub(super) los_best: Option<(u32, i32)>,
    pub(super) owner: Option<OwnerIn>,
    pub(super) door: Option<(u32, bool)>,
    pub(super) path_collision: u32,
    pub(super) size_x: i32,
    pub(super) expected: &'static [Call],
    pub(super) seed_after: (u32, u32),
    pub(super) ai_flags_after: u32,
    pub(super) owner_after: u32,
    pub(super) arg0_after: i32,
}

const MONSTER: UnitId = 1;
const ROOM: u32 = 1;
const TOWN: u32 = 2;
const ADJACENT: [u32; 2] = [10, 11];

/// Return the scripted reply for each host operation.
struct ScriptedHost {
    v: &'static AiVector,
    calls: RefCell<Vec<Call>>,
}

impl ScriptedHost {
    fn log(&self, call: Call) {
        self.calls.borrow_mut().push(call);
    }

    fn player(&self, unit: UnitId) -> Option<&'static PlayerIn> {
        self.v.players.iter().find(|p| p.tag == unit)
    }

    fn owner(&self, unit: UnitId) -> Option<&'static OwnerIn> {
        self.v.owner.as_ref().filter(|o| o.tag == unit)
    }

    fn corpse(&self, unit: UnitId) -> Option<&'static CorpseIn> {
        self.v.corpses.iter().find(|c| c.tag == unit)
    }
}

impl AiHost for ScriptedHost {
    fn state_granted_by(&self, _srvdofunc: i32, _state: u32) -> bool {
        true
    }
    fn state_unclaimed(&self, _state: u32) -> bool {
        true
    }
    fn attached_state(&self) -> Option<u32> {
        Some(crate::monster::states::vanilla::ATTACHED)
    }
    fn frame(&self) -> u32 {
        self.v.frame
    }
    fn difficulty(&self) -> u8 {
        self.v.difficulty
    }
    fn unit_state(&self, _unit: UnitId, state: u32) -> bool {
        match state {
            21 => self.v.stunned,
            60 => self.v.decrepify,
            _ => false,
        }
    }
    fn unit_type(&self, unit: UnitId) -> u32 {
        if self.player(unit).is_some() {
            0
        } else if let Some(owner) = self.owner(unit) {
            owner.kind
        } else if self.v.door.is_some_and(|d| d.0 == unit) {
            2
        } else {
            1
        }
    }
    fn unit_act(&self, unit: UnitId) -> u8 {
        self.player(unit).map_or(0, |p| p.act)
    }
    fn unit_mode(&self, unit: UnitId) -> u32 {
        if let Some(corpse) = self.corpse(unit) {
            return corpse.mode;
        }
        u32::from(!self.player(unit).is_some_and(|p| p.dead))
    }
    fn position(&self, unit: UnitId) -> (i32, i32) {
        let (mx, my) = self.v.monster_pos;
        if unit == MONSTER {
            (mx, my)
        } else if let Some(p) = self.player(unit) {
            p.pos
        } else if let Some(o) = self.owner(unit) {
            o.pos
        } else if let Some(c) = self.corpse(unit) {
            (mx + c.distance, my)
        } else {
            (0, 0)
        }
    }
    fn unit_size_x(&self, _unit: UnitId) -> i32 {
        self.v.size_x
    }
    fn room(&self, unit: UnitId) -> Option<u32> {
        Some(if self.player(unit).is_some_and(|p| p.town) { TOWN } else { ROOM })
    }
    fn room_level(&self, _room: u32) -> i32 {
        self.v.level
    }
    fn room_los_draw(&self, _room: u32) -> bool {
        self.v.los_draw
    }
    fn room_in_town(&self, room: u32) -> bool {
        room == TOWN
    }
    fn adjacent_rooms(&self, _room: u32) -> Vec<u32> {
        ADJACENT.to_vec()
    }
    fn room_last_dead(&self, room: u32) -> [u32; 4] {
        let mut guids = [0; 4];
        if room == ADJACENT[0] {
            for (slot, corpse) in guids.iter_mut().zip(self.v.corpses) {
                *slot = corpse.tag;
            }
        }
        guids
    }
    fn level_mon_spc_walk(&self, _level: i32) -> u8 {
        self.v.spc_walk
    }
    fn find_unit(&self, kind: u32, guid: u32) -> Option<UnitId> {
        if kind == 1 && self.corpse(guid).is_some() {
            return Some(guid);
        }
        if let Some(owner) = &self.v.owner
            && !owner.missing
            && owner.kind == kind
            && owner.tag == guid
        {
            return Some(guid);
        }
        self.v.find_unit.then_some(MONSTER)
    }
    fn is_dead(&self, unit: UnitId) -> bool {
        self.player(unit).is_some_and(|p| p.dead) || self.owner(unit).is_some_and(|o| o.dead)
    }
    fn alignment(&self, _unit: UnitId) -> i32 {
        0
    }
    fn unit_node_chain(&self, table: usize) -> Vec<UnitId> {
        self.v.players.iter().filter(|p| p.table == table).map(|p| p.tag).collect()
    }
    fn collision_blocks(&self, unit: UnitId, other: UnitId, _mask: u32) -> bool {
        self.player(unit).or(self.player(other)).is_some_and(|p| p.los_blocked)
    }
    fn in_melee_range(&self, _unit: UnitId, _target: UnitId) -> bool {
        self.v.melee
    }
    fn collision_pattern(&self, _unit: UnitId) -> u32 {
        1
    }
    fn block_player(&self, _room: Option<u32>, _x: i32, _y: i32, _pattern: u32, _mask: u32) -> bool {
        self.v.block_player
    }
    fn path_collision_flags(&mut self, _unit: UnitId) -> u32 {
        self.v.path_collision
    }
    fn ai_state(&self, _unit: UnitId) -> i32 {
        self.v.ai_state
    }
    fn check_monster_type(&self, _unit: UnitId, _kind: u16) -> bool {
        false
    }
    fn unit_is_marked_boss(&self, _unit: UnitId) -> bool {
        false
    }
    fn can_hit_target(&self, _unit: UnitId, _target: UnitId) -> bool {
        self.v.can_hit
    }
    fn ai_owner_unit(&self, _unit: UnitId) -> Option<UnitId> {
        self.v.owner_is_self.then_some(MONSTER)
    }
    fn ai_cmd(&self, _unit: UnitId) -> Option<[i32; 5]> {
        self.v.ai_cmd
    }
    fn find_switch_ai_target(&mut self, _unit: UnitId, _need_los: bool) -> Option<(UnitId, i32)> {
        None
    }
    fn validate_switch_target(
        &mut self,
        _unit: UnitId,
        _best: &mut Option<UnitId>,
        _best_dist: &mut i32,
        _candidate: UnitId,
        _candidate_dist: i32,
    ) -> bool {
        unreachable!("no vector populates node table 9")
    }
    fn threat_scan(&mut self, _unit: UnitId, _need_los: bool) -> (Option<UnitId>, i32) {
        unreachable!("vectors use alignment 0")
    }
    fn los_alternative(&mut self, _unit: UnitId, target: UnitId) -> Option<(UnitId, i32)> {
        self.log(Call::LosScan { target, kind: 11 });
        self.v.los_best
    }
    fn nearest_door(&mut self, _unit: UnitId, radius: u32) -> Option<UnitId> {
        self.log(Call::DoorScan { radius });
        self.v.door.map(|d| d.0)
    }
    fn object_monster_ok(&self, _object: UnitId) -> bool {
        self.v.door.is_some_and(|d| d.1)
    }
    fn interact(&mut self, _unit: UnitId, kind: u32, object: UnitId) {
        self.log(Call::Interact { kind, guid: object });
    }
    fn boss_emergency_teleport(&mut self, _monster: &mut AiMonster, _param: &AiParam) -> bool {
        unreachable!("vectors never set AI flag 0x20")
    }
    fn remove_timers(&mut self, _unit: UnitId, kind: u32) {
        self.log(Call::RemoveTimers(kind));
    }
    fn set_event(&mut self, _unit: UnitId, kind: u32, frame: u32) {
        self.log(Call::SetEvent { kind, frame });
    }
    fn transition(&mut self, _monster: &mut AiMonster, c: ModeChange, reset: bool) -> i32 {
        let target = c.target.unwrap_or(0);
        self.log(Call::Transition { mode: c.mode, target, x: c.x, y: c.y, reset });
        self.v.transition_result
    }
    fn set_step_num(&mut self, _unit: UnitId, steps: u8) {
        self.log(Call::StepNum(steps));
    }
    fn set_path_overrides(&mut self, _unit: UnitId, path_type: i32, velocity: i32, steps: u8) {
        self.log(Call::PathOverride { path_type, velocity, steps });
    }
    fn reset_path_overrides(&mut self, _unit: UnitId) {
        self.log(Call::ResetPathOverrides);
    }
    fn walk_towards_unit_offset(&mut self, _unit: UnitId, target: Option<UnitId>, offset: u8, flag: i32) -> i32 {
        self.log(Call::WalkTowards { target: target.unwrap_or(0), offset, flag });
        self.v.walk_towards
    }
    fn free_ai(&mut self, _unit: UnitId) {
        self.log(Call::FreeAi);
    }
    fn attach_event_sound(&mut self, _unit: UnitId, sound: u32) {
        self.log(Call::Sound(sound));
    }
    fn create_minion(&mut self, _unit: UnitId, cmd_id: i32) {
        self.log(Call::CreateMinion(cmd_id));
    }
    fn create_ai_cmd(&mut self, _unit: UnitId, cmd_id: i32) {
        self.log(Call::CreateAiCmd(cmd_id));
    }
}

fn monster(v: &AiVector) -> AiMonster {
    AiMonster {
        id: MONSTER,
        class_id: 5,
        mode: v.mode,
        act: 0,
        seed: Seed::from_words(v.seed.0, v.seed.1),
        ai: AiGeneral {
            function_id: 0,
            flags: v.ai_flags,
            owner_guid: v.owner.as_ref().map_or(u32::MAX, |o| o.tag),
            owner_type: v.owner.as_ref().map_or(0, |o| o.kind),
            arg0: v.arg0,
            ..AiGeneral::default()
        },
        stats: MonStatsAi {
            ai: v.ai,
            flags: v.mon_flags,
            aidist: v.aidist,
            aip: v.aip,
            mdt: v.mon2_mdt,
            ..MonStatsAi::default()
        },
        vision: None,
        flags: 0,
    }
}

#[test]
fn ai_pipeline_matches_recorded_vectors() {
    assert!(VECTORS.len() >= 130);
    let mut failures = Vec::new();
    for v in VECTORS {
        let mut host = ScriptedHost { v, calls: RefCell::new(Vec::new()) };
        let mut m = monster(v);
        let outcome = execute_ai(&mut host, &mut m);
        let calls = host.calls.into_inner();
        let seed_after = Seed::from_words(v.seed_after.0, v.seed_after.1);
        if outcome != AiOutcome::Done
            || calls != v.expected
            || m.seed != seed_after
            || m.ai.flags != v.ai_flags_after
            || m.ai.owner_guid != v.owner_after
            || m.ai.arg0 != v.arg0_after
        {
            failures.push(format!(
                "{}: outcome {outcome:?}\n  calls    {calls:?}\n  expected {:?}\n  seed {:?} vs {seed_after:?}, flags {:#x} vs {:#x}, owner {:#x} vs {:#x}, arg0 {} vs {}",
                v.name, v.expected, m.seed, m.ai.flags, v.ai_flags_after, m.ai.owner_guid, v.owner_after, m.ai.arg0, v.arg0_after
            ));
        }
    }
    assert!(failures.is_empty(), "{} of {} vectors differ:\n{}", failures.len(), VECTORS.len(), failures.join("\n"));
}

#[test]
fn general_ai_rows_name_the_blood_moor_think_functions() {
    let rows: Vec<_> = ported_general_rows().collect();
    assert_eq!(rows.len(), 148);
    assert_eq!(rows[3], (3, "ThinkZombie", true));
    assert_eq!(rows[6], (6, "ThinkFallen", true));
    assert_eq!(rows[14], (14, "ThinkQuillRat", true));
    assert_eq!(rows[2], (2, "ThinkSkeleton", true));
    assert!(rows.iter().filter(|r| r.2).count() > 3);
}

#[test]
fn unported_rows_report_their_reference_function() {
    let v = &VECTORS[0];
    let mut host = ScriptedHost { v, calls: RefCell::new(Vec::new()) };
    let mut m = monster(v);
    if let Some((row, name, _)) = ported_general_rows().find(|r| !r.2) {
        m.stats.ai = row as i16;
        assert_eq!(execute_ai(&mut host, &mut m), AiOutcome::Unported(name));
        // An out-of-range ordinal selects row 0.
        m.stats.ai = 148;
        let row0 = ported_general_rows().next().unwrap();
        if !row0.2 {
            assert_eq!(execute_ai(&mut host, &mut m), AiOutcome::Unported(row0.1));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_blood_moor_monsters_use_the_ported_ai_rows() {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let monstats = archives.read(MONSTATS_MEMBER).unwrap().expect("monstats.bin").bytes;
    let monstats2 = archives.read(MONSTATS2_MEMBER).unwrap().expect("monstats2.bin").bytes;
    let table = MonStatsTable::parse(&monstats, &monstats2).unwrap();
    assert_eq!(table.len(), 734);
    // zombie1, fallen1 and quillrat1: Levels.txt mon1..mon3 of Blood Moor.
    for (class, ai) in [(5, 3), (19, 6), (63, 14)] {
        let row = table.ai(class).expect("class row");
        assert_eq!(row.ai, ai, "class {class}");
    }
    let zombie = table.ai(5).unwrap();
    assert_eq!(&zombie.aip[..4], &[[30, 40, 50], [10, 15, 20], [0, 0, 0], [20, 25, 30]]);
}
