//! Replay one AI decision with scripted query results. Compare effect order, every unit's final
//! seed and the resulting AI fields.

use std::collections::HashMap;

use super::{
    ai::{
        AiGeneral, AiHost, AiMonster, AiParam, HirelingRow, ModeChange, MonStatsAi, SkillField, UnitId, find_best_target,
        run_think,
    },
    ai_special::{attach_correct_ai_function, check_if_boss_needs_to_teleport, get_target_hidden},
    boundary::B,
    general_ai_table::{GENERAL_AI, SPECIAL_STATE_AI},
};
use crate::seed::Seed;

const VECTORS: &str = include_str!("think_vectors.txt");

type Fields = HashMap<String, Vec<i32>>;

#[derive(Default)]
struct Vector {
    name: String,
    keys: HashMap<String, String>,
    classes: HashMap<i32, Fields>,
    skills: HashMap<i32, Fields>,
    hirelings: HashMap<i32, Fields>,
    mdt: Vec<i32>,
    rooms: Vec<Fields>,
    q: HashMap<String, i32>,
    r: HashMap<String, Vec<i32>>,
    units: Vec<(u32, Fields)>,
    calls: Vec<(String, Vec<i32>)>,
    outs: Vec<(u32, Fields)>,
}

fn ints(s: &str) -> Vec<i32> {
    if s.is_empty() || s == "none" {
        return Vec::new();
    }
    s.split(',').map(|x| x.parse::<i64>().unwrap_or_else(|_| panic!("bad int {x}")) as i32).collect()
}

fn fields<'a>(parts: impl Iterator<Item = &'a str>) -> Fields {
    parts
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or_else(|| panic!("bad field {kv}"));
            (k.to_string(), if v == "none" { vec![i32::MIN] } else { ints(v) })
        })
        .collect()
}

fn parse() -> Vec<Vector> {
    let mut out = Vec::new();
    let mut cur = Vector::default();
    for line in VECTORS.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let (tag, rest) = line.split_once(' ').unwrap_or((line, ""));
        match tag {
            "v" => cur = Vector { name: rest.to_string(), ..Vector::default() },
            "k" => {
                let mut p = rest.split(' ');
                let key = p.next().unwrap();
                match key {
                    "class" => {
                        let c: i32 = p.next().unwrap().parse().unwrap();
                        cur.classes.insert(c, fields(p));
                    }
                    "mdt" => cur.mdt = ints(p.next().unwrap()),
                    "skill" => {
                        let id: i32 = p.next().unwrap().parse().unwrap();
                        cur.skills.insert(id, fields(p));
                    }
                    "hire" => {
                        let id: i32 = p.next().unwrap().parse().unwrap();
                        cur.hirelings.insert(id, fields(p));
                    }
                    "room" => {
                        p.next();
                        cur.rooms.push(fields(p));
                    }
                    _ => {
                        cur.keys.insert(key.to_string(), p.collect::<Vec<_>>().join(" "));
                    }
                }
            }
            "q" => {
                let (k, v) = rest.rsplit_once(' ').unwrap();
                cur.q.insert(k.to_string(), v.parse().unwrap());
            }
            "r" => {
                let (k, v) = rest.split_once(' ').unwrap();
                cur.r.insert(k.to_string(), ints(v));
            }
            "u" | "o" => {
                let mut p = rest.split(' ');
                let t = p.next().unwrap();
                let Ok(t) = t.parse::<u32>() else { continue };
                if tag == "u" {
                    cur.units.push((t, fields(p)));
                } else {
                    cur.outs.push((t, fields(p)));
                }
            }
            "c" => {
                let mut p = rest.split(' ');
                let name = p.next().unwrap().to_string();
                cur.calls.push((name, p.map(|x| x.parse::<i64>().unwrap() as i32).collect()));
            }
            "e" => out.push(std::mem::take(&mut cur)),
            _ => panic!("bad vector line {line}"),
        }
    }
    out
}

fn get(f: &Fields, k: &str, default: i32) -> i32 {
    f.get(k).and_then(|v| v.first().copied()).unwrap_or(default)
}

fn arr<const N: usize, T: Copy + Default>(f: &Fields, k: &str, conv: impl Fn(i32) -> T) -> [T; N] {
    let v = f.get(k).unwrap_or_else(|| panic!("missing MonStats field {k}"));
    assert_eq!(v.len(), N, "MonStats field {k}");
    std::array::from_fn(|i| conv(v[i]))
}

fn stats(v: &Vector, class: i32) -> Option<MonStatsAi> {
    let f = v.classes.get(&class)?;
    let aip_flat: [i16; 24] = arr(f, "aip", |x| x as i16);
    let mdt = if v.mdt.len() >= 2 { [v.mdt[0] as u8, v.mdt[1] as u8] } else { [0, 0] };
    Some(MonStatsAi {
        ai: get(f, "ai", 0) as i16,
        flags: arr(f, "mon_flags", |x| x as u8),
        aidist: arr(f, "aidist", |x| x as u8),
        aip: std::array::from_fn(|k| std::array::from_fn(|d| aip_flat[3 * k + d])),
        mdt,
        base_id: get(f, "base_id", class) as i16,
        next_in_class: get(f, "next_in_class", -1) as i16,
        minion: arr(f, "minion", |x| x as i16),
        velocity: get(f, "velocity", 0) as i16,
        run: get(f, "run", 0) as i16,
        missiles: arr(f, "missiles", |x| x as i16),
        align: get(f, "align", 0) as u8,
        threat: get(f, "threat", 0) as u8,
        aidel: arr(f, "aidel", |x| x as u8),
        level: arr(f, "level", |x| x as i16),
        skills: arr(f, "skills", |x| x as i16),
        sk_mode: arr(f, "skmode", |x| x as u8),
        sk_seq: arr(f, "skseq", |x| x as i16),
        sk_lvl: arr(f, "sklvl", |x| x as u8),
        melee_rng: v.keys.get("melee_rng").map_or(0, |n| n.parse().unwrap()),
        flags2: v.keys.get("ms2_flags").map_or(0, |n| n.parse::<i64>().unwrap() as u32),
    })
}

fn default_seed(tag: u32) -> Seed {
    Seed::from_words(0x1234_5678u32.wrapping_add(0x1111u32.wrapping_mul(tag)), 0x9ABC_DEF0)
}

fn seed_of(f: &Fields, tag: u32) -> Seed {
    match f.get("seed") {
        Some(s) => Seed::from_words(s[0] as u32, s[1] as u32),
        None => default_seed(tag),
    }
}

fn ai_of(f: &Fields) -> AiGeneral {
    AiGeneral {
        function_id: get(f, "function_id", 0),
        flags: get(f, "ai_flags", 0) as u32,
        owner_guid: get(f, "owner", -1) as u32,
        owner_type: get(f, "owner_type", 0) as u32,
        arg0: get(f, "arg0", 0),
        arg1: get(f, "arg1", 0),
        arg2: get(f, "arg2", 0),
        owner_ex_guid: get(f, "owner_ex", -1) as u32,
        owner_ex_type: get(f, "owner_ex_type", 1) as u32,
        function: None,
        generic_spawner: get(f, "spawner", 0),
    }
}

/// The static name of an AI function from the dispatch tables.
fn table_name(name: &str) -> &'static str {
    GENERAL_AI
        .iter()
        .chain(SPECIAL_STATE_AI.iter())
        .flat_map(|e| [e.init, e.main, e.secondary])
        .chain(["ThinkIdle"])
        .find(|n| *n == name)
        .unwrap_or_else(|| Box::leak(name.to_string().into_boxed_str()))
}

struct Host<'a> {
    v: &'a Vector,
    log: Vec<(String, Vec<i32>)>,
    rpos: HashMap<String, usize>,
    seeds: HashMap<u32, Seed>,
    ais: HashMap<u32, AiGeneral>,
    me: u32,
    me_ai: AiGeneral,
    behavior: Option<i32>,
    flag_over: HashMap<u32, u32>,
    flagex_over: HashMap<u32, u32>,
    /// Commands in ring order and the index of the current command.
    cmds: HashMap<u32, (Vec<[i32; 5]>, usize)>,
    cmd_counter: i32,
}

fn cmd_rings(v: &Vector) -> HashMap<u32, (Vec<[i32; 5]>, usize)> {
    let mut out = HashMap::new();
    for (t, f) in &v.units {
        let flat = match (f.get("cmds"), f.get("cmd")) {
            (Some(c), _) if c.first() != Some(&i32::MIN) => c.clone(),
            (_, Some(c)) if c.first() != Some(&i32::MIN) => {
                let mut c = c.clone();
                c.resize(5, 0);
                c
            }
            _ => continue,
        };
        let ring: Vec<[i32; 5]> = flat.chunks(5).map(|c| std::array::from_fn(|i| c.get(i).copied().unwrap_or(0))).collect();
        if !ring.is_empty() {
            out.insert(*t, (ring, 0));
        }
    }
    out
}

impl Host<'_> {
    /// Search from the successor of the current command through the current command itself.
    fn find_cmd_index(&self, unit: UnitId, id: i32) -> Option<usize> {
        let (ring, cur) = self.cmds.get(&unit)?;
        (1..=ring.len()).map(|k| (cur + k) % ring.len()).find(|&i| ring[i][0] == id)
    }

    /// Insert immediately before the current command and select the new entry.
    fn new_cmd(&mut self, unit: UnitId, cmd: [i32; 5]) {
        let (ring, cur) = self.cmds.entry(unit).or_default();
        if ring.is_empty() {
            ring.push(cmd);
            *cur = 0;
        } else {
            ring.insert(*cur, cmd);
        }
    }

    fn unit(&self, u: UnitId) -> Option<&Fields> {
        self.v.units.iter().find(|(t, _)| *t == u).map(|(_, f)| f)
    }

    fn skill_list(&self, u: UnitId) -> Option<&Vec<i32>> {
        self.unit(u).and_then(|f| f.get("skill_list")).filter(|ids| ids.first() != Some(&i32::MIN))
    }

    fn uf(&self, u: UnitId, k: &str, default: i32) -> i32 {
        self.unit(u).map_or(default, |f| get(f, k, default))
    }

    fn answer(&self, name: &str, args: &[i32]) -> Option<i32> {
        for n in (0..=args.len()).rev() {
            let mut key = name.to_string();
            for a in &args[..n] {
                key.push(':');
                key.push_str(&a.to_string());
            }
            if let Some(&v) = self.v.q.get(&key) {
                return Some(v);
            }
        }
        None
    }

    fn ret(&mut self, name: &str) -> i32 {
        let Some(seq) = self.v.r.get(name) else { return 0 };
        let i = self.rpos.entry(name.to_string()).or_insert(0);
        let v = seq[(*i).min(seq.len() - 1)];
        *i += 1;
        v
    }

    fn effect(&mut self, name: &str, args: Vec<i32>) -> i32 {
        self.log.push((name.to_string(), args));
        self.ret(name)
    }

    fn query(&self, name: &str, args: &[i32]) -> i32 {
        if let Some(v) = self.answer(name, args) {
            return v;
        }
        let a0 = args.first().copied().unwrap_or(0) as u32;
        match name {
            "GetXPos" | "GetXPosFromDynamicPathUnit" => self.position(a0).0,
            "GetYPos" | "GetYPosFromDynamicPathUnit" => self.position(a0).1,
            "UnitsGetRoom" => self.room(a0).map_or(-1, |r| r as i32),
            "GetUnitSizeX" => self.uf(a0, "size", 0),
            "CheckForModeZeroDeath" | "CheckIfMonsterIsDead" => i32::from(self.uf(a0, "dead", 0) != 0),
            "StatsGetAlignment" => self.uf(a0, "align", 0),
            "FindUnitFromTable" => self.find_unit(args[0] as u32, args[1] as u32).map_or(0, |u| u as i32),
            "GetSkillByIdAndOwner" => 0x10000 | (args[1] & 0xFFFF),
            "GetSkillId" => args[0] & 0xFFFF,
            "GetFirstSkill" => self.skill_list(a0).and_then(|ids| ids.first().map(|&id| 0x10000 | (id & 0xFFFF))).unwrap_or(0),
            "GetNext" => {
                let id = args[0] & 0xFFFF;
                let list = self.v.units.iter().filter_map(|(_, f)| f.get("skill_list")).find(|ids| ids.contains(&id));
                list.and_then(|ids| {
                    let i = ids.iter().position(|&x| x == id)? + 1;
                    ids.get(i).map(|&n| 0x10000 | (n & 0xFFFF))
                })
                .unwrap_or(0)
            }
            "GetCurrentLifePercentage" => 100,
            "TableMonStatsGetBaseId" => {
                let class = self.unit_class(a0);
                stats(self.v, class).map_or(class, |s| i32::from(s.base_id))
            }
            _ => 0,
        }
    }
}

impl AiHost for Host<'_> {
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
        self.v.keys.get("frame").map_or(1000, |f| f.parse().unwrap())
    }
    fn difficulty(&self) -> u8 {
        self.v.keys.get("difficulty").map_or(0, |f| f.parse().unwrap())
    }
    fn unit_state(&self, unit: UnitId, state: u32) -> bool {
        self.query("UnitGetUnitState", &[unit as i32, state as i32]) != 0
    }
    fn unit_type(&self, unit: UnitId) -> u32 {
        self.uf(unit, "type", 1) as u32
    }
    fn unit_act(&self, unit: UnitId) -> u8 {
        self.uf(unit, "act", 0) as u8
    }
    fn unit_mode(&self, unit: UnitId) -> u32 {
        self.uf(unit, "mode", 1) as u32
    }
    fn position(&self, unit: UnitId) -> (i32, i32) {
        match self.unit(unit).and_then(|f| f.get("pos")) {
            Some(p) => (p[0], p[1]),
            None => (5000, 6000),
        }
    }
    fn unit_size_x(&self, unit: UnitId) -> i32 {
        self.uf(unit, "size", 0)
    }
    fn room(&self, unit: UnitId) -> Option<u32> {
        let r = self.uf(unit, "room", 0);
        (r != i32::MIN && r >= 0).then_some(r as u32)
    }
    fn room_level(&self, room: u32) -> i32 {
        self.query("RoomGetLevelIdFromRoom", &[room as i32])
    }
    fn room_los_draw(&self, room: u32) -> bool {
        self.query("RoomCheckLOSDraw", &[room as i32]) != 0
    }
    fn room_in_town(&self, room: u32) -> bool {
        self.query("RoomIsRoomInTown", &[room as i32]) != 0
    }
    fn adjacent_rooms(&self, _room: u32) -> Vec<u32> {
        (0..self.v.rooms.len().max(1) as u32).collect()
    }
    fn room_last_dead(&self, room: u32) -> [u32; 4] {
        let dead = self.v.rooms.get(room as usize).and_then(|r| r.get("dead")).cloned().unwrap_or_default();
        std::array::from_fn(|i| dead.get(i).copied().unwrap_or(0) as u32)
    }
    fn level_mon_spc_walk(&self, _level: i32) -> u8 {
        0
    }
    fn find_unit(&self, kind: u32, guid: u32) -> Option<UnitId> {
        let f = self.unit(guid)?;
        (get(f, "type", 1) as u32 == kind && get(f, "missing", 0) == 0).then_some(guid)
    }
    fn is_dead(&self, unit: UnitId) -> bool {
        self.uf(unit, "dead", 0) != 0
    }
    fn alignment(&self, unit: UnitId) -> i32 {
        self.uf(unit, "align", 0)
    }
    fn unit_node_chain(&self, table: usize) -> Vec<UnitId> {
        self.v.units.iter().filter(|(_, f)| get(f, "table", -1) == table as i32).map(|(t, _)| *t).collect()
    }
    fn collision_blocks(&self, unit: UnitId, other: UnitId, mask: u32) -> bool {
        self.query("TestCollisionWithUnit", &[unit as i32, other as i32, mask as i32]) != 0
    }
    fn in_melee_range(&self, unit: UnitId, target: UnitId) -> bool {
        self.query("IsInMeleeRange", &[unit as i32, target as i32]) != 0
    }
    fn collision_pattern(&self, unit: UnitId) -> u32 {
        self.query("PathGetUnitCollisionPattern", &[unit as i32]) as u32
    }
    fn block_player(&self, room: Option<u32>, x: i32, y: i32, pattern: u32, mask: u32) -> bool {
        let room = room.map_or(-1, |r| r as i32);
        self.query("CheckCollisionBlockPlayerType", &[room, x, y, pattern as i32, mask as i32]) != 0
    }
    fn path_collision_flags(&mut self, unit: UnitId) -> u32 {
        self.query("CheckAndGetCollisionFlag", &[unit as i32]) as u32
    }
    fn ai_state(&self, unit: UnitId) -> i32 {
        self.query("GetAiState", &[unit as i32])
    }
    fn check_monster_type(&self, unit: UnitId, kind: u16) -> bool {
        self.query("CheckMonsterType", &[unit as i32, i32::from(kind)]) != 0
    }
    fn unit_is_marked_boss(&self, unit: UnitId) -> bool {
        self.query("UnitIsMarkedBoss", &[self.uf(unit, "cls", 5), unit as i32]) != 0
    }
    fn can_hit_target(&self, _unit: UnitId, _target: UnitId) -> bool {
        unreachable!("not reached by think functions")
    }
    fn ai_owner_unit(&self, unit: UnitId) -> Option<UnitId> {
        let ai = if unit == self.me { &self.me_ai } else { self.ais.get(&unit)? };
        self.find_unit(ai.owner_ex_type, ai.owner_ex_guid)
    }
    fn ai_cmd(&self, unit: UnitId) -> Option<[i32; 5]> {
        let (ring, cur) = self.cmds.get(&unit)?;
        ring.get(*cur).copied()
    }
    fn find_ai_cmd(&self, unit: UnitId, id: i32) -> Option<[i32; 5]> {
        let i = self.find_cmd_index(unit, id)?;
        Some(self.cmds[&unit].0[i])
    }
    fn set_ai_cmd_arg(&mut self, unit: UnitId, index: usize, value: i32) {
        if let Some((ring, cur)) = self.cmds.get_mut(&unit)
            && let Some(c) = ring.get_mut(*cur)
        {
            c[index] = value;
        }
    }
    fn set_found_ai_cmd_arg(&mut self, unit: UnitId, id: i32, index: usize, value: i32) {
        if let Some(i) = self.find_cmd_index(unit, id) {
            self.cmds.get_mut(&unit).unwrap().0[i][index] = value;
        }
    }
    fn ai_command_counter(&self) -> i32 {
        self.cmd_counter
    }
    fn set_ai_command_counter(&mut self, value: i32) {
        self.cmd_counter = value;
    }
    fn map_ai(&self, unit: UnitId) -> Option<Vec<(i32, i32, i32)>> {
        let v = self.unit(unit)?.get("map_ai")?;
        if v.first() == Some(&i32::MIN) {
            return None;
        }
        Some(v.chunks(3).map(|c| (c[0], c[1], c[2])).collect())
    }
    fn quest_out(&mut self, b: B, args: &[i32]) -> (i32, [i32; 2]) {
        let r = self.call(b, args);
        let out = self.v.keys.get(&format!("qo_{}", b.name())).map_or(vec![0, 0], |v| ints(v));
        (r, [out.first().copied().unwrap_or(0), out.get(1).copied().unwrap_or(0)])
    }
    fn node_table_index(&self, unit: UnitId) -> i32 {
        self.uf(unit, "node", 0xB)
    }
    fn has_monster_ai(&self, unit: UnitId) -> bool {
        self.uf(unit, "no_monster_ai", 0) == 0
    }
    fn find_switch_ai_target(&mut self, _unit: UnitId, _need_los: bool) -> Option<(UnitId, i32)> {
        unreachable!("pipeline only")
    }
    fn validate_switch_target(
        &mut self,
        _unit: UnitId,
        _best: &mut Option<UnitId>,
        _best_dist: &mut i32,
        _candidate: UnitId,
        _candidate_dist: i32,
    ) -> bool {
        unreachable!("pipeline only")
    }
    fn threat_scan(&mut self, _unit: UnitId, _need_los: bool) -> (Option<UnitId>, i32) {
        unreachable!("pipeline only")
    }
    fn los_alternative(&mut self, _unit: UnitId, _target: UnitId) -> Option<(UnitId, i32)> {
        unreachable!("pipeline only")
    }
    fn nearest_door(&mut self, _unit: UnitId, _radius: u32) -> Option<UnitId> {
        unreachable!("pipeline only")
    }
    fn object_monster_ok(&self, _object: UnitId) -> bool {
        unreachable!("pipeline only")
    }
    fn interact(&mut self, unit: UnitId, kind: u32, object: UnitId) {
        self.effect("Interact", vec![unit as i32, kind as i32, object as i32]);
    }
    fn boss_emergency_teleport(&mut self, _monster: &mut AiMonster, _param: &AiParam) -> bool {
        unreachable!("pipeline only")
    }
    fn remove_timers(&mut self, unit: UnitId, kind: u32) {
        self.effect("EventRemoveUnitTimersByType", vec![unit as i32, kind as i32, 0]);
    }
    fn set_event(&mut self, unit: UnitId, kind: u32, frame: u32) {
        self.effect("SetEvent", vec![unit as i32, kind as i32, frame as i32, 0, 0]);
    }
    fn transition(&mut self, _monster: &mut AiMonster, c: ModeChange, reset: bool) -> i32 {
        let target = c.target.map_or(0, |t| t as i32);
        self.effect("MonsterAiExecuteLifecycleTransition", vec![c.mode as i32, target, c.x, c.y, i32::from(reset)])
    }
    fn set_step_num(&mut self, unit: UnitId, steps: u8) {
        self.effect("SetStepNum", vec![unit as i32, i32::from(steps)]);
    }
    fn set_path_overrides(&mut self, unit: UnitId, path_type: i32, velocity: i32, steps: u8) {
        self.effect("MonsterModeSetPathOverrides", vec![unit as i32, path_type, velocity, i32::from(steps)]);
    }
    fn reset_path_overrides(&mut self, unit: UnitId) {
        self.effect("ResetEngagedCombatAndStats", vec![unit as i32]);
    }
    fn walk_towards_unit_offset(&mut self, _unit: UnitId, _target: Option<UnitId>, _offset: u8, _flag: i32) -> i32 {
        unreachable!("the think functions use the ported walk")
    }
    fn free_ai(&mut self, unit: UnitId) {
        self.effect("FreeAi", vec![unit as i32]);
    }
    fn attach_event_sound(&mut self, unit: UnitId, sound: u32) {
        self.effect("SetupUpdateEventAttachEventSound", vec![unit as i32, sound as i32, 0]);
    }
    fn create_minion(&mut self, _unit: UnitId, _cmd_id: i32) {
        unreachable!("think functions call CreateMinion with full arguments")
    }
    fn create_ai_cmd(&mut self, _unit: UnitId, _cmd_id: i32) {
        unreachable!("think functions call CreateAiCmdAndFill with full arguments")
    }
    fn call(&mut self, b: B, args: &[i32]) -> i32 {
        // Record only nonempty skill selections.
        if b == B::SetCurrentSkill && args.get(1) == Some(&0) {
            return 0;
        }
        if b == B::CreateMinion {
            // The recorded boundary contains only the sender and command ID.
            return self.effect(b.name(), args[..2].to_vec());
        }
        if b == B::AiCreateCmdIfNotExists {
            let r = self.effect(b.name(), args.to_vec());
            let unit = args[0] as UnitId;
            if self.find_cmd_index(unit, args[1]).is_none() {
                self.new_cmd(unit, [args[1], 0, 0, 0, 0]);
            }
            return r;
        }
        if b == B::CreateAiCmdAndFill {
            let r = self.effect(b.name(), args.to_vec());
            if self.unit_type(args[0] as UnitId) == 1 {
                self.new_cmd(args[0] as UnitId, std::array::from_fn(|i| args.get(i + 1).copied().unwrap_or(0)));
            }
            return r;
        }
        if b.is_effect() {
            self.effect(b.name(), args.to_vec())
        } else {
            self.query(b.name(), args)
        }
    }
    fn unit_seed(&mut self, unit: UnitId) -> Option<&mut Seed> {
        self.seeds.get_mut(&unit)
    }
    fn monster_ai(&mut self, unit: UnitId) -> Option<&mut AiGeneral> {
        self.ais.get_mut(&unit)
    }
    fn unit_class(&self, unit: UnitId) -> i32 {
        let default = if self.unit_type(unit) == 1 { self.v.keys["cls"].parse().unwrap_or(5) } else { 0 };
        self.uf(unit, "cls", default)
    }
    fn unit_flags(&self, unit: UnitId) -> u32 {
        self.flag_over.get(&unit).copied().unwrap_or_else(|| self.uf(unit, "flags", 0) as u32)
    }
    fn set_unit_flags(&mut self, unit: UnitId, flags: u32) {
        self.flag_over.insert(unit, flags);
    }
    fn spawn_parameters(&mut self, _unit: UnitId, _class_callback: Option<i32>) -> (i32, i32, i32, u32) {
        let p = self.v.keys.get("spawn").map_or(vec![0, 0, 0, 1], |v| ints(v));
        (p[0], p[1], p[2], p[3] as u32)
    }
    fn monster_stats(&self, class: i32) -> Option<MonStatsAi> {
        stats(self.v, class)
    }
    fn room_units(&self, room: u32) -> Vec<UnitId> {
        self.v.units.iter().filter(|(_, f)| get(f, "room", 0) == room as i32).map(|(t, _)| *t).collect()
    }
    fn room_clients(&self, room: u32) -> Vec<UnitId> {
        let clients = self.v.rooms.get(room as usize).and_then(|r| r.get("clients")).cloned().unwrap_or_default();
        clients.into_iter().filter(|&c| c != 0).map(|c| c as UnitId).collect()
    }
    fn minion_guids(&self, unit: UnitId) -> Vec<u32> {
        self.unit(unit).and_then(|f| f.get("minions")).map_or(Vec::new(), |v| v.iter().map(|&g| g as u32).collect())
    }
    fn free_coordinates(&mut self, room: i32, x: i32, y: i32, size: i32, mask: i32, flag: i32) -> Option<(i32, i32, i32)> {
        let found = self.query("GetFreeCoordinatesWithNeighboorRooms", &[room, x, y, size, mask, flag]);
        if found < 0 {
            return None;
        }
        let xy = self.v.keys.get("free_xy").map(|v| ints(v));
        Some(xy.map_or((found, x, y), |p| (found, p[0], p[1])))
    }
    fn free_coordinates_increment(&mut self, room: i32, x: i32, y: i32, size: i32, mask: i32, step: i32) -> Option<(i32, i32, i32)> {
        let found = self.query("GetFreeCoordinatesWithIncrementValue", &[room, x, y, size, mask, step]);
        if found < 0 {
            return None;
        }
        let xy = self.v.keys.get("free_xy").map(|v| ints(v));
        Some(xy.map_or((found, x, y), |p| (found, p[0], p[1])))
    }
    fn room_coordinates(&mut self, _room: i32) -> [i32; 4] {
        let c = self.v.keys.get("room_coords").map_or(vec![0; 4], |v| ints(v));
        [c[0], c[1], c[2], c[3]]
    }
    fn upgrade_anim_flags(&mut self, _unit: UnitId) -> (u32, u32) {
        let c = self.v.keys.get("upgrade").map_or(vec![0, 1], |v| ints(v));
        (c[0] as u32, c[1] as u32)
    }
    fn monster_region_behavior(&self, _level: i32) -> i32 {
        self.behavior.unwrap_or_else(|| self.v.keys.get("behavior").map_or(-1, |b| b.parse().unwrap()))
    }
    fn set_monster_region_behavior(&mut self, _level: i32, kind: i32) {
        self.behavior = Some(kind);
    }
    fn monstats_count(&self) -> i32 {
        self.v.classes.keys().max().map_or(0, |c| c + 1)
    }
    fn missile_range(&self, missile: i32) -> Option<i32> {
        let count = self.v.keys.get("missiles_count").map_or(400, |n| n.parse().unwrap());
        if missile < 0 || missile >= count {
            return None;
        }
        let pairs = self.v.keys.get("missile_ranges").map(|s| ints(s)).unwrap_or_default();
        Some(pairs.chunks(2).find(|p| p[0] == missile).map_or(0, |p| p[1]))
    }
    fn find_cull_range(&mut self, _room: i32, _x: i32, _y: i32, _radius: i32) -> Vec<UnitId> {
        self.v.keys.get("cull").map(|s| ints(s).into_iter().map(|t| t as UnitId).collect()).unwrap_or_default()
    }
    fn dark_wanderer_spawn(&mut self, _unit: UnitId) -> Option<(i32, i32)> {
        let w = self.v.keys.get("wander").map(|s| ints(s)).unwrap_or_default();
        (w.first().copied().unwrap_or(0) != 0).then(|| (w[1], w[2]))
    }
    fn transition_unit(&mut self, _unit: UnitId, c: ModeChange, reset: bool) -> i32 {
        let target = c.target.map_or(0, |t| t as i32);
        self.effect("MonsterAiExecuteLifecycleTransition", vec![c.mode as i32, target, c.x, c.y, i32::from(reset)])
    }
    fn skills_count(&self) -> i32 {
        self.v.keys.get("skills_count").map_or(400, |n| n.parse().unwrap())
    }
    fn skill_row(&self, skill: i32) -> Option<(u8, i16)> {
        if skill < 0 || skill >= self.skills_count() {
            return None;
        }
        let row = self.v.skills.get(&skill);
        Some((row.map_or(0, |f| get(f, "flags8", 0) as u8), row.map_or(0, |f| get(f, "srvdofunc", 0) as i16)))
    }
    fn pets(&self, owner: UnitId) -> Vec<UnitId> {
        let tags = self.unit(owner).and_then(|f| f.get("pets")).cloned().unwrap_or_default();
        tags.into_iter()
            .map(|t| t as UnitId)
            .filter(|&t| self.unit(t).is_some_and(|f| get(f, "type", 1) == 1 && get(f, "missing", 0) == 0))
            .collect()
    }
    fn player_position_history(&self, unit: UnitId) -> (u8, [(i32, i32); 20]) {
        let flat = self.unit(unit).and_then(|f| f.get("history")).cloned().unwrap_or_default();
        let mut out = [(0, 0); 20];
        for (i, pair) in flat.chunks(2).take(20).enumerate() {
            out[i] = (pair[0], pair.get(1).copied().unwrap_or(0));
        }
        (self.uf(unit, "hist_index", 0) as u8, out)
    }
    fn player_reveal_coords(&self, unit: UnitId) -> (i32, i32) {
        let r = self.unit(unit).and_then(|f| f.get("reveal")).cloned().unwrap_or_default();
        (r.first().copied().unwrap_or(0), r.get(1).copied().unwrap_or(0))
    }
    fn unit_flags_ex(&self, unit: UnitId) -> u32 {
        self.flagex_over.get(&unit).copied().unwrap_or_else(|| self.uf(unit, "flagsex", 0) as u32)
    }
    fn set_unit_flags_ex(&mut self, unit: UnitId, flags: u32) {
        self.flagex_over.insert(unit, flags);
    }
    fn skill_aura_range_calc(&self, skill: i32) -> i32 {
        self.v.skills.get(&skill).map_or(0, |f| get(f, "aurarangecalc", 0))
    }
    fn skill_srv_missile(&self, skill: i32, index: usize) -> i16 {
        assert_eq!(index, 1, "only srvmissile[1] is modelled");
        self.v.skills.get(&skill).map_or(0, |f| get(f, "srvmissile1", 0) as i16)
    }
    fn missiles_count(&self) -> i32 {
        self.v.keys.get("missiles_count").map_or(400, |n| n.parse().unwrap())
    }
    fn skill_aura(&self, skill: i32) -> Option<(i16, i16, u8)> {
        if skill < 0 || skill >= self.skills_count() {
            return None;
        }
        let row = self.v.skills.get(&skill);
        let field = |k: &str| row.map_or(0, |f| get(f, k, 0));
        Some((field("aurastate") as i16, field("auratargetstate") as i16, field("attackrank") as u8))
    }
    fn monster_component(&self, unit: UnitId, index: usize) -> u8 {
        self.unit(unit).and_then(|f| f.get("components")).and_then(|c| c.get(index).copied()).unwrap_or(0) as u8
    }
    fn unit_owner(&self, unit: UnitId) -> Option<UnitId> {
        if self.uf(unit, "flagsex", 0) >> 10 & 1 == 0 {
            return None;
        }
        self.find_unit(self.uf(unit, "unit_owner_type", 0) as u32, self.uf(unit, "unit_owner", 0) as u32)
    }
    fn skill_calc(&self, skill: i32, index: usize) -> i32 {
        assert_eq!(index, 3, "only calc[3] is modelled");
        self.v.skills.get(&skill).map_or(0, |f| get(f, "calc3", 0))
    }
    fn skill_param(&self, skill: i32, index: usize) -> i32 {
        let field = match index {
            1 => "param1",
            2 => "param2",
            3 => "param3",
            4 => "param4",
            5 => "param5",
            _ => panic!("only Param[1] to Param[5] are modelled"),
        };
        self.v.skills.get(&skill).map_or(0, |f| get(f, field, 0))
    }
    fn expansion(&self) -> bool {
        self.v.keys.get("expansion").is_none_or(|n| n != "0")
    }
    fn hireling_row(&self, _expansion: bool, kind: i32, _level: i32) -> Option<HirelingRow> {
        let f = self.v.hirelings.get(&kind)?;
        let six = |k: &str| {
            let v = f.get(k).cloned().unwrap_or_default();
            std::array::from_fn(|i| v.get(i).copied().unwrap_or(0))
        };
        let modes: [i32; 6] = six("modes");
        Some(HirelingRow {
            level: get(f, "level", 0),
            default_chance: get(f, "defaultchance", 0),
            skills: six("skills"),
            chance: six("chance"),
            chance_per_level: six("perlvl"),
            mode: modes.map(|m| m as u8),
        })
    }
    fn player_pet_type(&self, owner: UnitId, _guid: u32) -> Option<i32> {
        self.unit(owner).and_then(|f| f.get("pet_type")).and_then(|v| v.first().copied()).filter(|&v| v != i32::MIN)
    }
    fn skill_txt(&self, skill: i32, field: SkillField) -> i32 {
        let name = match field {
            SkillField::Flags0 => "flags0",
            SkillField::CharClass => "charclass",
            SkillField::SrvMissile0 => "srvmissile0",
            SkillField::AuraStat0 => "aurastat0",
            SkillField::Summon => "summon",
            SkillField::PetType => "pettype",
            SkillField::ReqLevel => "reqlevel",
            SkillField::Delay => "delay",
            SkillField::EType => "etype",
            SkillField::AiType => "aitype",
            SkillField::AiBonus => "aibonus",
        };
        self.v.skills.get(&skill).map_or(0, |f| get(f, name, 0))
    }
    fn states_count(&self) -> i32 {
        self.v.keys.get("states_count").map_or(0, |n| n.parse().unwrap())
    }
    fn has_skill_list(&self, unit: UnitId) -> bool {
        self.skill_list(unit).is_some()
    }
    fn pet_types_count(&self) -> i32 {
        self.v.keys.get("pettypes_count").map_or(0, |n| n.parse().unwrap())
    }
    fn state_group(&self, state: i32) -> i16 {
        let pairs = self.v.keys.get("state_groups").map(|s| ints(s)).unwrap_or_default();
        pairs.chunks(2).find(|p| p[0] == state).map_or(0, |p| p[1] as i16)
    }
    fn monster_drain(&self, unit: UnitId, difficulty: u8) -> Option<u8> {
        if self.uf(unit, "no_monstats", 0) != 0 || self.unit_type(unit) != 1 {
            return None;
        }
        let class = self.unit_class(unit);
        let drain: [i32; 3] = arr(self.v.classes.get(&class)?, "drain", |x| x);
        Some(drain[usize::from(difficulty)] as u8)
    }
    fn spawn_random_position(&mut self, room: i32, coords: i32, base_id: i32, flag: i32) -> Option<(i32, i32)> {
        if self.query("SpawnFindRandomPositionForMonster", &[room, coords, base_id, flag]) == 0 {
            return None;
        }
        let xy = self.v.keys.get("spawn_xy").map(|v| ints(v)).unwrap_or_else(|| vec![0, 0]);
        Some((xy[0], xy[1]))
    }
    fn spawn_random_position_at(
        &mut self,
        room: i32,
        coords: i32,
        base_id: i32,
        flag: i32,
        x: i32,
        y: i32,
    ) -> Option<(i32, i32)> {
        // Preserve the input coordinates unless the case supplies `spawn_xy`.
        if self.query("SpawnFindRandomPositionForMonster", &[room, coords, base_id, flag]) == 0 {
            return None;
        }
        Some(self.v.keys.get("spawn_xy").map_or((x, y), |v| (ints(v)[0], ints(v)[1])))
    }
    fn super_unique_class(&self, index: i32) -> Option<i32> {
        let pairs = self.v.keys.get("su_class").map_or(Vec::new(), |v| ints(v));
        pairs.chunks(2).find(|p| p[0] == index).map(|p| p[1])
    }
    fn monster_region_classes(&self, _level: i32) -> Vec<i32> {
        self.v.keys.get("region").map_or(Vec::new(), |v| ints(v))
    }
}

/// These boss cases expect no calls here. The live Uber Tristram tests cover their active
/// decisions.
const EXTENDED: &[&str] = &["ThinkUberMephisto", "ThinkUberDiablo", "ThinkUberBaal"];

#[test]
fn think_functions_match_recorded_vectors() {
    let vectors = parse();
    assert!(!vectors.is_empty());
    let mut failures = Vec::new();
    for v in &vectors {
        let cls: i32 = v.keys.get("cls").map_or(5, |c| c.parse().unwrap());
        let me_fields = v.unit(1).cloned().unwrap_or_default();
        let mut host = Host {
            v,
            log: Vec::new(),
            rpos: HashMap::new(),
            seeds: v.units.iter().filter(|(t, _)| *t != 1).map(|(t, f)| (*t, seed_of(f, *t))).collect(),
            ais: v
                .units
                .iter()
                .filter(|(t, f)| *t != 1 && get(f, "type", 1) == 1)
                .map(|(t, f)| (*t, ai_of(f)))
                .collect(),
            me: 1,
            me_ai: ai_of(&me_fields),
            behavior: None,
            flag_over: HashMap::new(),
            flagex_over: HashMap::new(),
            cmds: cmd_rings(v),
            cmd_counter: v.keys.get("cmd_counter").map_or(0, |c| c.parse().unwrap()),
        };
        let mut m = AiMonster {
            id: 1,
            class_id: cls,
            mode: get(&me_fields, "mode", 1) as u32,
            act: get(&me_fields, "act", 0) as u8,
            seed: seed_of(&me_fields, 1),
            ai: ai_of(&me_fields),
            stats: stats(v, cls).expect("monster class row"),
            vision: me_fields.get("vision").map(|v| {
                let entry = super::ai::SpawnVision::default();
                entry.set_active(v[0] != 0);
                entry
            }),
            flags: get(&me_fields, "flags", 0) as u32,
        };
        m.ai.function = v.keys.get("fp").map(|f| table_name(f));
        let mut param = AiParam {
            target: v.keys.get("target").map(|t| t.parse().unwrap()).filter(|&t: &u32| t != 0),
            distance: v.keys.get("dist").map_or(0, |d| d.parse().unwrap()),
            engaged: v.keys.get("engaged").is_some_and(|e| e != "0"),
        };
        let name = v.keys.get("fn").map_or("", String::as_str);
        if EXTENDED.contains(&name) {
            if !v.calls.is_empty() {
                failures.push(format!("{}: the reference {name} is not empty", v.name));
            }
            continue;
        }
        let ret = match v.keys.get("entry").map(String::as_str) {
            Some("attach") => {
                let fid = v.keys.get("attach_fid").map_or(0, |f| f.parse().unwrap());
                attach_correct_ai_function(&mut host, &mut m, fid);
                None
            }
            Some("hidden") => Some(get_target_hidden(&mut host, &mut m, &mut param).map_or(0, |t| t as i32)),
            Some("best") => Some(find_best_target(&mut host, &mut m, &mut param).map_or(0, |t| t as i32)),
            _ if name == "CheckIfBossNeedsToTeleport" => {
                Some(i32::from(check_if_boss_needs_to_teleport(&mut host, &mut m, &param)))
            }
            _ => {
                if !run_think(&mut host, &mut m, &param, name) {
                    failures.push(format!("{}: {name} is not ported", v.name));
                    continue;
                }
                None
            }
        };
        let mut diffs = Vec::new();
        let want_ret = v.keys.get("ret").map(|r| r.parse::<i32>().unwrap());
        if want_ret.is_some() && ret != want_ret {
            diffs.push(format!("return {ret:?} vs {want_ret:?}"));
        }
        if let Some(want) = v.keys.get("best_out").map(|b| ints(b)) {
            let got = [param.distance, i32::from(param.engaged)];
            if got[..] != want[..] {
                diffs.push(format!("best [distance engaged] {got:?} vs {want:?}"));
            }
        }
        let start_counter = v.keys.get("cmd_counter").map_or(0, |c| c.parse::<i32>().unwrap());
        let want_counter = v.keys.get("counter_out").map_or(start_counter, |c| c.parse().unwrap());
        if host.cmd_counter != want_counter {
            diffs.push(format!("command counter {} vs {want_counter}", host.cmd_counter));
        }
        let want_fp = v.keys.get("fp_out").map_or("", String::as_str);
        if m.ai.function.unwrap_or("") != want_fp {
            diffs.push(format!("function {:?} vs {want_fp:?}", m.ai.function));
        }
        if host.log != v.calls {
            diffs.push(format!("calls\n    got      {:?}\n    expected {:?}", host.log, v.calls));
        }
        for (t, o) in &v.outs {
            if *t == 0 {
                let got = host.monster_region_behavior(0);
                if got != get(o, "behavior", -1) {
                    diffs.push(format!("region behavior {got} vs {}", get(o, "behavior", -1)));
                }
                continue;
            }
            let (seed, ai, flags) = if *t == 1 {
                (Some(m.seed.clone()), Some(m.ai.clone()), Some(m.flags))
            } else {
                (host.seeds.get(t).cloned(), host.ais.get(t).cloned(), host.flag_over.get(t).copied())
            };
            let es = &o["seed"];
            if let Some(seed) = seed
                && seed.words() != (es[0] as u32, es[1] as u32)
            {
                diffs.push(format!("unit {t} seed {:?} vs {:?}", seed.words(), (es[0] as u32, es[1] as u32)));
            }
            if let Some(flags) = flags
                && flags != get(o, "flags", 0) as u32
            {
                diffs.push(format!("unit {t} flags {flags:#x} vs {:#x}", get(o, "flags", 0)));
            }
            if o.contains_key("flagsex") {
                let got = host.unit_flags_ex(*t);
                if got != get(o, "flagsex", 0) as u32 {
                    diffs.push(format!("unit {t} flagsex {got:#x} vs {:#x}", get(o, "flagsex", 0)));
                }
            }
            if *t == 1
                && let Some(want) = o.get("vision")
                && m.vision.as_ref().map(|entry| entry.active()) != Some(want[0] != 0)
            {
                diffs.push(format!("vision {:?} vs {}", m.vision, want[0]));
            }
            if let Some(want) = o.get("cmds") {
                let got: Vec<i32> = host.cmds.get(t).map_or(Vec::new(), |(ring, cur)| {
                    (0..ring.len()).flat_map(|k| ring[(cur + k) % ring.len()]).collect()
                });
                if got != *want {
                    diffs.push(format!("unit {t} cmds {got:?} vs {want:?}"));
                }
            }
            if *t == 1 && m.mode != get(o, "mode", 0) as u32 {
                diffs.push(format!("mode {} vs {}", m.mode, get(o, "mode", 0)));
            }
            if let (Some(ai), Some(_)) = (ai.as_ref(), o.get("ai_flags")) {
                let input = v.units.iter().find(|(u, _)| u == t).map_or(0, |(_, f)| get(f, "spawner", 0));
                let want = o.get("spawner").map_or(input, |s| s[0]);
                if ai.generic_spawner != want {
                    diffs.push(format!("unit {t} spawner {} vs {want}", ai.generic_spawner));
                }
            }
            if let (Some(ai), Some(_)) = (ai, o.get("ai_flags")) {
                let got = [ai.flags as i32, ai.function_id, ai.owner_guid as i32, ai.arg0, ai.arg1, ai.arg2];
                let want = ["ai_flags", "fid", "owner", "arg0", "arg1", "arg2"].map(|k| get(o, k, 0));
                if got != want {
                    diffs.push(format!("unit {t} ai [flags fid owner arg0 arg1 arg2] {got:?} vs {want:?}"));
                }
            }
        }
        if !diffs.is_empty() {
            failures.push(format!("{}:\n  {}", v.name, diffs.join("\n  ")));
        }
    }
    eprintln!("{} think vectors, {} failed", vectors.len(), failures.len());
    assert!(failures.is_empty(), "{} of {} think vectors differ:\n{}", failures.len(), vectors.len(), failures.join("\n"));
}

impl Vector {
    fn unit(&self, t: u32) -> Option<&Fields> {
        self.units.iter().find(|(u, _)| *u == t).map(|(_, f)| f)
    }
}
