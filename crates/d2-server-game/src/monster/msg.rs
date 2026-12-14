//! Monster mode updates (0x67–0x6D) and initialization (0xAC).
//!
//! The live area handles sequences and active skill casts separately.

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_gs::monsters::{self, MonsterClassId, SentStat};

use super::ai::mode;
use super::states::{StatList, StatSend};

/// Each mode specifies target eligibility, last-point use, path and position packet options and
/// message IDs with and without a target.
pub(crate) const MODE_UPDATE_FIELDS: [[u8; 6]; 16] = [
    [0, 1, 0, 0, 8, 8],
    [0, 0, 0, 0, 7, 7],
    [1, 1, 1, 0, 1, 0],
    [0, 0, 0, 0, 6, 6],
    [1, 1, 0, 1, 0x0B, 0x0A],
    [1, 1, 0, 1, 0x11, 0x10],
    [1, 1, 0, 0, 0x12, 0x12],
    [1, 1, 0, 1, 4, 5],
    [1, 1, 0, 1, 0x0C, 0x0D],
    [1, 1, 0, 1, 0x0E, 0x0F],
    [1, 1, 0, 1, 0x1A, 0x1B],
    [1, 1, 0, 1, 0x1C, 0x1D],
    [0, 0, 0, 0, 9, 9],
    [0, 1, 1, 0, 0x14, 0x14],
    [1, 1, 0, 1, 0x0C, 0x0D],
    [1, 1, 1, 0, 0x17, 0x18],
];

const GET_HIT: u32 = 3;
const BLOCK: u32 = 6;

/// Monster state used to select and build an update.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MonsterView {
    pub(crate) guid: u32,
    pub(crate) mode: u32,
    pub(crate) x: u16,
    pub(crate) y: u16,
    /// Target type and GUID after filtering by client visibility.
    pub(crate) target: Option<(u8, u32)>,
    /// The dynamic path's last point.
    pub(crate) last_point: (u16, u16),
    /// Raw path type.
    pub(crate) path_type: u8,
    /// Movement speed percentage.
    pub(crate) velocity_percent: i32,
    /// Path distance used for knockback.
    pub(crate) distance: u8,
    /// Maximum path distance.
    pub(crate) max_distance: u8,
    /// Path step number.
    pub(crate) step: u8,
    pub(crate) direction: u8,
    pub(crate) hp128: u8,
    pub(crate) last_hit_class: u8,
    /// Whether monster type bit 0x100 is set.
    pub(crate) mon_type_0x100: bool,
}

/// Queued update and whether Neutral advanced the pierce index.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Update {
    pub(crate) packet: Vec<u8>,
    pub(crate) neutral: bool,
}

/// Build a mode update outside the skill-cast branch.
pub(crate) fn send_update_to_client(view: &MonsterView) -> Option<Update> {
    let mode_index = view.mode as usize;
    let fields = MODE_UPDATE_FIELDS.get(mode_index)?;
    let target = view.target.filter(|_| fields[0] != 0);
    let (mut msg, mut x, mut y, mut by_id) = match target {
        Some((kind, guid)) => (fields[5], u32::from(kind), guid, true),
        None => {
            let (x, y) = if fields[1] != 0 { view.last_point } else { (view.x, view.y) };
            (fields[4], u32::from(x), u32::from(y), false)
        }
    };
    if target.is_some() && (view.mode == mode::WALK || view.mode == mode::RUN) && (5..=6).contains(&view.path_type) {
        msg = fields[4];
        x = u32::from(view.last_point.0);
        y = u32::from(view.last_point.1);
        by_id = false;
    }
    let mut param1 = 0u8;
    let mut hit_class = 0u8;
    let mut step = 0u8;
    match view.mode {
        BLOCK if target.is_none() => {
            x = 0;
            y = u32::MAX;
        }
        mode::DEATH => {
            param1 = view.direction;
            hit_class = view.last_hit_class;
        }
        mode::DEAD => param1 = view.direction,
        GET_HIT => {
            let hp = if view.hp128 > 1 { view.hp128 - 1 } else { view.hp128 };
            param1 = if view.mon_type_0x100 { hp | 0x80 } else { hp };
            hit_class = view.last_hit_class;
        }
        _ => {
            step = view.step;
            if view.mode == mode::NEUTRAL {
                return Some(Update { packet: neutral(view.guid, view.x, view.y, view.hp128), neutral: true });
            }
        }
    }
    let packet = if fields[2] == 0 {
        match (fields[3] != 0, by_id) {
            (true, true) => id_position(view.guid, msg, x as u8, y, param1, view.x, view.y),
            (true, false) => xy_position(view.guid, msg, x as u16, y as u16, param1, hit_class, view.x, view.y),
            (false, true) => id_no_path(view.guid, msg, x as u8, y, param1),
            (false, false) => xy_no_path(view.guid, msg, x as u16, y as u16, param1, hit_class),
        }
    } else if by_id {
        id_path(view, msg, x as u8, y, step)
    } else {
        xy_path(view, msg, x as u16, y as u16, step)
    };
    Some(Update { packet, neutral: false })
}

fn velocity(view: &MonsterView) -> u16 {
    view.velocity_percent.clamp(-0x8000, 0x7FFF) as u16
}

/// 0x67 (16 bytes). Raw path types 5 and 6 send type 1 with the last path point; 8 sends 0xB.
pub(crate) fn xy_path(view: &MonsterView, msg: u8, x: u16, y: u16, step: u8) -> Vec<u8> {
    let (mut x, mut y, mut path_type) = (x, y, view.path_type);
    match view.path_type {
        5 | 6 => {
            path_type = 1;
            (x, y) = view.last_point;
        }
        8 => path_type = 0x0B,
        _ => {}
    }
    // Knockback always uses coordinates. Its three path parameters carry distance, hit class
    // and unadjusted life in place of the usual step, reserved byte and maximum distance.
    let (life, hit_class, max_distance) = if view.mode == mode::KNOCKBACK {
        (view.distance, view.last_hit_class, view.hp128)
    } else {
        (step, 0, view.max_distance)
    };
    ServerMessage::NpcMove(s2c::NpcMove {
        unit_id: view.guid,
        message: msg,
        x,
        y,
        life,
        hit_class,
        path_type,
        velocity: velocity(view),
        max_distance,
    })
    .encode()
}

/// 0x68 (21 bytes): the target and the monster's current position. Raw path types 5 and 6
/// send 2; 8 sends 0xB.
pub(crate) fn id_path(view: &MonsterView, msg: u8, target_type: u8, target: u32, step: u8) -> Vec<u8> {
    let path_type = match view.path_type {
        5 | 6 => 2,
        8 => 0x0B,
        other => other,
    };
    let mut p = vec![0x68];
    p.extend_from_slice(&view.guid.to_le_bytes());
    p.push(msg);
    p.extend_from_slice(&view.x.to_le_bytes());
    p.extend_from_slice(&view.y.to_le_bytes());
    p.push(target_type);
    p.extend_from_slice(&target.to_le_bytes());
    p.push(step);
    p.push(0);
    p.push(path_type);
    p.extend_from_slice(&velocity(view).to_le_bytes());
    p.push(view.max_distance);
    p
}

/// 0x69 (12 bytes).
pub(crate) fn xy_no_path(guid: u32, state: u8, x: u16, y: u16, param1: u8, hit_class: u8) -> Vec<u8> {
    let mut p = vec![0x69];
    p.extend_from_slice(&guid.to_le_bytes());
    p.push(state);
    p.extend_from_slice(&x.to_le_bytes());
    p.extend_from_slice(&y.to_le_bytes());
    p.push(param1);
    p.push(hit_class);
    p
}

/// 0x6A (12 bytes).
pub(crate) fn id_no_path(guid: u32, extra: u8, target_type: u8, target: u32, hp: u8) -> Vec<u8> {
    let mut p = vec![0x6A];
    p.extend_from_slice(&guid.to_le_bytes());
    p.push(extra);
    p.push(target_type);
    p.extend_from_slice(&target.to_le_bytes());
    p.push(hp);
    p
}

/// 0x6B (16 bytes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn xy_position(guid: u32, action: u8, x: u16, y: u16, param1: u8, hit_class: u8, x2: u16, y2: u16) -> Vec<u8> {
    let mut p = vec![0x6B];
    p.extend_from_slice(&guid.to_le_bytes());
    p.push(action);
    p.extend_from_slice(&x.to_le_bytes());
    p.extend_from_slice(&y.to_le_bytes());
    p.push(param1);
    p.push(hit_class);
    p.extend_from_slice(&x2.to_le_bytes());
    p.extend_from_slice(&y2.to_le_bytes());
    p
}

/// 0x6C (16 bytes).
pub(crate) fn id_position(guid: u32, attack: u8, target_type: u8, target: u32, param2: u8, x: u16, y: u16) -> Vec<u8> {
    let mut p = vec![0x6C];
    p.extend_from_slice(&guid.to_le_bytes());
    p.push(attack);
    p.push(target_type);
    p.extend_from_slice(&target.to_le_bytes());
    p.push(param2);
    p.extend_from_slice(&x.to_le_bytes());
    p.extend_from_slice(&y.to_le_bytes());
    p
}

/// 0x6D (10 bytes).
pub(crate) fn neutral(guid: u32, x: u16, y: u16, hp128: u8) -> Vec<u8> {
    let mut p = vec![0x6D];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&x.to_le_bytes());
    p.extend_from_slice(&y.to_le_bytes());
    p.push(hp128);
    p
}

/// Build a plain 0xAC with four absent optional blocks. Preserve Skill1, Skill2, Dead and Death
/// modes and encode all others as Neutral.
pub(crate) fn add_plain_monster(guid: u32, class_id: u16, x: u16, y: u16, hp128: u8, anim_mode: u32) -> Vec<u8> {
    add_monster(guid, class_id, x, y, hp128, anim_mode, &[0; 16], &[0; 16])
}

/// Modifier block with type flags, optional boss index, modifiers and name seed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UmodBlock {
    pub(crate) monster_type: u16,
    pub(crate) boss_no: i16,
    pub(crate) umods: Vec<u8>,
    pub(crate) name_seed: u16,
    /// Hirelings send the block even with no modifiers.
    pub(crate) merc: bool,
    /// A hireling's owner bit precedes the player's 32-bit GUID.
    pub(crate) hireling_owner: Option<u32>,
}

/// Add an optional appearance block. Each slot uses enough bits for its largest component index.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_monster(guid: u32, class_id: u16, x: u16, y: u16, hp128: u8, anim_mode: u32, components: &[u8; 16], counts: &[u8; 16]) -> Vec<u8> {
    add_monster_with_umods(guid, class_id, x, y, hp128, anim_mode, components, counts, None)
}

/// Encode champion, unique, superunique, minion and ghostly flags and an optional 16-bit boss index.
/// Follow the zero-terminated modifier bytes with the 16-bit name seed and hireling owner flag.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_monster_with_umods(
    guid: u32,
    class_id: u16,
    x: u16,
    y: u16,
    hp128: u8,
    anim_mode: u32,
    components: &[u8; 16],
    counts: &[u8; 16],
    umods: Option<&UmodBlock>,
) -> Vec<u8> {
    add_monster_full(guid, class_id, x, y, hp128, anim_mode, components, counts, umods, None, None)
}

struct AssignmentTables<'a> {
    counts: &'a [u8; 16],
    stats: &'a [StatSend],
}

impl monsters::AssignTables for AssignmentTables<'_> {
    fn comp_info(&self, _: MonsterClassId, component: usize) -> Option<u32> {
        self.counts.get(component).copied().map(u32::from)
    }

    fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
        self.stats.get(usize::from(stat)).map(|send| (send.param_bits, send.bits))
    }
}

/// Project the first sixteen base entries before filtering. The assignment writer sends the
/// low bits of the layer and value directly, without the state messages' signed clamp.
fn assignment_stats(list: &StatList, costs: &[StatSend]) -> Vec<SentStat> {
    list.stats.iter().take(16).filter_map(|&(key, value)| {
        let stat = (key >> 16) as u16;
        let send = costs.get(usize::from(stat))?;
        (send.send_other && send.bits != 0).then_some(SentStat { stat, param: key & 0xFFFF, value: value as u32 })
    }).collect()
}

/// Include optional modifiers, stored player owner and the direct property list.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_monster_full(
    guid: u32,
    class_id: u16,
    x: u16,
    y: u16,
    hp128: u8,
    anim_mode: u32,
    components: &[u8; 16],
    counts: &[u8; 16],
    umods: Option<&UmodBlock>,
    stored_owner: Option<u32>,
    properties: Option<(&StatList, &[StatSend])>,
) -> Vec<u8> {
    let nibble = match anim_mode {
        8 | 9 | mode::DEAD | mode::DEATH => anim_mode,
        _ => mode::NEUTRAL,
    };
    let unique = umods.filter(|u| u.merc || u.umods.first().is_some_and(|&first| first != 0)).map(|block| {
        let flags = block.monster_type;
        monsters::UniqueInfo {
            champion: flags & 4 != 0,
            unique: flags & 8 != 0,
            superunique: flags & 2 != 0,
            minion: flags & 0x10 != 0,
            ghostly: flags & 0x40 != 0,
            superunique_id: (flags & 2 != 0).then_some(monsters::SuperUniqueId(block.boss_no as u16)),
            umods: block.umods.iter().copied().take(9).take_while(|&id| id != 0).collect(),
            name_seed: block.name_seed,
            hireling_owner: block.hireling_owner.map(monsters::ServerUnitId),
        }
    });
    let tables = AssignmentTables { counts, stats: properties.map_or(&[], |(_, costs)| costs) };
    let stats = properties.map(|(list, costs)| assignment_stats(list, costs)).unwrap_or_default();
    // The encoder takes the absent stats flag as padding. An empty or fully filtered list
    // writes a second zero, which can extend the packet by one byte.
    let padding_bits = if stats.is_empty() { 1 + u32::from(properties.is_some()) } else { 0 };
    let assignment = monsters::AssignBits {
        mode: nibble as u8,
        components: components.iter().any(|&c| c != 0).then_some(*components),
        unique,
        stored_owner: stored_owner.map(|guid| guid & 0x8FFF_FFFF),
        stats,
        padding_bits,
        stop: monsters::AssignStop::Complete,
    };
    let bits = monsters::encode_assign_bits(MonsterClassId(class_id), &assignment, Some(&tables))
        .expect("assignment uses only known component and stat widths");
    ServerMessage::AssignNpc(s2c::AssignNpc { unit_id: guid, class_id, x, y, life: hp128, bits }).encode()
}

/// The nine-byte health update (0x0C) carries monster type 1, message type 0x13, hit class and
/// scaled life.
pub(crate) fn npc_health_update(guid: u32, last_hit_class: u8, hp128: u8, mon_type_0x100: bool) -> Vec<u8> {
    let mut hp = if hp128 > 1 { hp128 - 1 } else { hp128 };
    if mon_type_0x100 {
        hp |= 0x80;
    }
    let mut p = vec![0x0C, 0x01];
    p.extend_from_slice(&guid.to_le_bytes());
    p.push(0x13);
    p.push(last_hit_class);
    p.push(hp);
    p
}
