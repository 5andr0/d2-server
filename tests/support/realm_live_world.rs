//! `serve-realm --live-world`: two characters join one realm game, run from the Rogue
//! Encampment into the generated Blood Moor, fight, pick up, drink, die and resurrect; the
//! saves the process writes carry the result into a restarted process.
//!
//! Once nearby rooms are active, the entrant receives 0x04 and everyone gets
//! the entrant's 0x5B. Death broadcasts the corpse (0x8E) and saves the player.
//! Resurrection sends the town spawn room (0x07) followed by a teleport (0x15).
//! A reload returns the character to town because saves retain only the act.
//!
//! Harness: every client action waits on server frames through the 0x6D/0x8F exchange (one
//! exchange per host frame), and every phase has an exchange budget instead of a clock.
//! The host stops when standard input ends (`--exit-on-input-end`).

use d2_items::{item_codec::{F_JUSTSAVED, MODE_BELT, MODE_EQUIP}};
use d2_save::{item_save::read_item_list, save_sections::CountedCharacterSections};
use d2_gs::{d2gs_messages::{FrameLen, s2c_frame_len}, monsters::{self, MonsterPacket}};
use d2_items::{items::{ItemBase, ItemLocation, ItemMode, decode_item_bits}};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use super::*;

include!("live_world_route.rs");
include!("series_town_route.rs");

/// The Blood Moor walk of the fights: `SERIES_START_TO_DEN`, which shares `LIVE_ROUTE`'s
/// waypoints from the moor border to [4632, 4643] and goes on east to the Den of Evil. On the
/// live seed the moor rooms within reach of `LIVE_ROUTE` hold no monsters; the population lies
/// east of x 4690, along this walk.
const MOOR_WALK: &[[u16; 2]] = SERIES_START_TO_DEN;
/// The first `MOOR_WALK` waypoint inside the Blood Moor (`LIVE_ROUTE_MOOR_FROM`'s cell).
const MOOR_WALK_FROM: usize = LIVE_ROUTE_MOOR_FROM;

#[path = "realm_live_world_item_spells.rs"]
mod item_spells;
#[path = "realm_live_world_baseskills.rs"]
mod baseskills;
#[path = "realm_live_world_healer_and_corpse.rs"]
mod healer_and_corpse;
#[path = "realm_live_world_socketing_and_inventory.rs"]
mod socketing_and_inventory;
#[path = "realm_live_world_quest_consumables.rs"]
mod quest_consumables;
#[path = "realm_live_world_pvp.rs"]
mod pvp;
#[path = "realm_live_world_departure.rs"]
mod departure;
#[path = "realm_live_world_npc.rs"]
mod npc;
#[path = "realm_live_world_cube.rs"]
mod cube;
#[path = "realm_live_world_trade.rs"]
mod trade;
#[path = "realm_live_world_npc_gamble_imbue.rs"]
mod npc_gamble_imbue;
#[path = "realm_live_world_act.rs"]
mod act;
#[path = "realm_live_world_maze.rs"]
mod maze;
#[path = "realm_live_world_maze_warps.rs"]
mod maze_warps;
#[path = "realm_live_world_objects.rs"]
mod objects;
#[path = "realm_live_world_act3.rs"]
mod act3;
#[path = "realm_live_world_act45.rs"]
mod act45;
#[path = "realm_live_world_act5_maze.rs"]
mod act5_maze;
#[path = "realm_live_world_side.rs"]
mod side;
#[path = "realm_live_world_act45_quests.rs"]
mod act45_quests;
#[path = "realm_live_world_npc_respec_cain.rs"]
mod npc_respec_cain;
#[path = "realm_live_world_respec.rs"]
mod respec;
#[path = "realm_live_world_cmds.rs"]
mod cmds;
#[path = "realm_live_world_social_packets.rs"]
mod social_packets;
#[path = "realm_live_world_quests.rs"]
mod quests;
#[path = "realm_live_world_multiact.rs"]
mod multiact;
#[path = "realm_live_world_acttravel.rs"]
mod acttravel;
#[path = "realm_live_world_difficulty.rs"]
mod difficulty;
#[path = "realm_live_world_ubers.rs"]
mod ubers;
#[path = "realm_live_world_polish.rs"]
mod polish;
#[path = "realm_live_world_barrel.rs"]
mod barrel;
#[path = "realm_live_world_latejoin.rs"]
mod latejoin;
#[path = "realm_live_world_series.rs"]
mod series;
#[path = "realm_live_world_objops.rs"]
mod objops;
#[path = "realm_live_world_aggro.rs"]
mod aggro;
#[path = "realm_live_world_shrine_effects.rs"]
mod shrine_effects;
#[path = "realm_live_world_gold.rs"]
mod gold;
#[path = "realm_live_world_walking_vitals.rs"]
mod walking_vitals;
#[path = "realm_live_world_deadaudit.rs"]
mod deadaudit;
#[path = "realm_live_world_multigame.rs"] mod multigame;
#[path = "realm_live_world_tcpip.rs"]
mod tcpip;
#[path = "realm_live_world_tcpip_party.rs"]
mod tcpip_party;
#[path = "realm_live_world_tcpip_worlds.rs"]
mod tcpip_worlds;
#[path = "realm_live_world_tcpip_faults.rs"]
mod tcpip_faults;
#[path = "realm_live_world_durability.rs"]
mod durability;
#[path = "realm_live_world_tcpip_quests.rs"]
mod tcpip_quests;

const ALPHA: CharacterFixture = CharacterFixture {
    name: "LiveAlpha",
    ..PRIMARY_CHARACTER
};
/// `sMerc` of ALPHA's save: flags (alive), seed, name index, Hireling.txt id 1 (an Act I
/// rogue of the expansion rows) and 5000 experience.
const HIRELING_RECORD: [u8; 16] = [
    0, 0, 0, 0, 0x34, 0x12, 0, 0, 3, 0, 1, 0, 0x88, 0x13, 0, 0,
];
const BETA: CharacterFixture = CharacterFixture {
    name: "LiveBeta",
    ..SECONDARY_CHARACTER
};
/// Base stats, life, mana, stamina (1/256 units) and level 1: a durable fighter.
const ALPHA_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 1),
];
/// One point of life out of four: the first hit kills.
const BETA_STATS: &[(u32, u32)] = &[
    (0, 25),
    (1, 15),
    (2, 20),
    (3, 25),
    (6, 1 << 8),
    (7, 4 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 1),
];
const STAT_LIFE: u32 = 6;
const STAT_EXPERIENCE: u32 = 13;
const STAT_GOLD: u32 = 14;
const UNIT_MONSTER: u32 = 1;
const UNIT_ITEM: u32 = 4;
const UNIT_OBJECT: u32 = 2;
/// Town portal class in `objects.txt`.
const TOWN_PORTAL: u16 = 0x3b;
/// Sound IDs for casting the scroll and entering the portal.
const SOUND_CAST: u16 = 7;
const SOUND_ENTER: u16 = 8;
/// Temporary state after portal travel.
const STATE_JUST_PORTALED: u8 = 102;
/// Exchange budget of each portal step.
const PORTAL_BUDGET: u32 = 250;
/// The largest distance a player can cover between two own-position reports, from a strict
/// upper bound of the host time between them (see [`Stamp`]).
///
/// Frames: the host's `TickGate` runs a frame per 40 ms of its clock and carries at most one
/// frame of backlog, so `millis / 40 + 2` frames fit in `millis`; one more frame and 32 ms
/// cover coarse clocks. A speed of 9 << 8 times a Q12 unit vector allows at most
/// 9/16 of a cell per axis per frame, plus rounding at both reported positions.
///
/// The exchange count cannot bound this: a descheduled test client lets any number of frames
/// pass inside one exchange. A slow client only widens this bound, it never fails a run.
fn max_step(millis: u128) -> i32 {
    let frames = (millis + 32) / 40 + 3;
    (frames * 9 / 16) as i32 + 2
}
/// Exchange budgets (one host frame each).
const WAYPOINT_BUDGET: u32 = 250;
const FIGHT_BUDGET: u32 = 9_000;
const HUNT_GIVE_UP: u32 = 300;
/// The farthest ground item the first seat picks after its kill (subtiles).
const PICK_REACH: i32 = 10;
/// Both processes use the same `--game-seed` to keep monster placement, AI
/// decisions and drops repeatable within the fight budget.
/// `D2_SERVER_TEST_LIVE_SEED` overrides it for a survey of other seeds. The forced seed is also
/// the map word every act is built from, and the fixed routes of the act tests are laid on map
/// seed 3 (`COMMITTED_MAP_SEED`).
const LIVE_GAME_SEED: u32 = 3;

fn live_game_seed() -> u32 {
    env::var("D2_SERVER_TEST_LIVE_SEED").ok().map_or(LIVE_GAME_SEED, |seed| seed.parse().expect("a u32 seed"))
}

fn item_tables(data: &Path) -> ItemSaveTables {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let [stat_cost, item_types, weapons, armor, misc] =
        ["itemstatcost", "itemtypes", "weapons", "armor", "misc"].map(|name| {
            let path = format!(r"data\global\excel\{name}.txt");
            let bytes = archives.read(&path).unwrap().unwrap().bytes;
            Table::parse(name, &bytes)
        });
    ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc).unwrap()
}

fn belt_potion(x: u32) -> Item {
    Item {
        flags: F_COMPACT | F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_BELT,
        ground: None,
        body_loc: 0,
        x,
        y: 0,
        page: 0,
        ear: None,
        code: *b"hp1 ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    }
}

/// A level-1 realm save with `stats` and the player list `items`.
fn live_save(
    character: CharacterFixture,
    stats: &[(u32, u32)],
    items: &[Item],
    tables: &ItemSaveTables,
) -> Vec<u8> {
    let (mut bytes, skill_start) = character.save(false);
    let records: Vec<CharStat> = stats
        .iter()
        .map(|&(id, value)| CharStat {
            id,
            param: 0,
            value,
        })
        .collect();
    let encoded = encode_stats(&records, make_save_file_rules::vanilla_stat_width).unwrap();
    bytes.splice(STATS_OFFSET..skill_start, encoded);
    bytes[0x2b] = 1;
    if !items.is_empty() {
        let at = bytes
            .windows(8)
            .rposition(|window| window == b"JM\0\0JM\0\0")
            .expect("empty player and corpse lists");
        let mut list = b"JM".to_vec();
        list.extend_from_slice(&u16::try_from(items.len()).unwrap().to_le_bytes());
        for item in items {
            write_item(&mut list, item, tables).unwrap();
        }
        bytes.splice(at..at + 4, list);
    }
    finalize_character_save(&mut bytes);
    bytes
}

/// Set the secondary bank of NPC introductions for normal difficulty.
fn with_npc_intros(mut bytes: Vec<u8>, secondary_intros: u64) -> Vec<u8> {
    // The NPC section ends at the stats: two banks of three 8-byte difficulty records.
    let normal = STATS_OFFSET - 3 * 8;
    bytes[normal..normal + 8].copy_from_slice(&secondary_intros.to_le_bytes());
    finalize_character_save(&mut bytes);
    bytes
}

/// Normal-difficulty quest words a live save starts with, so a record read at the wrong offset
/// differs: the Burial Grounds completed in this game (completed and just completed) and the
/// Tools of the Trade completed.
const SEEDED_QUEST_WORDS: [(usize, u16); 2] = [(2, 0x2001), (3, 0x0001)];

/// The normal-difficulty quest record of a save (after `Woo!`, its version and size).
fn saved_quest_record(save: &[u8]) -> Vec<u8> {
    let block = save.windows(4).position(|magic| magic == b"Woo!").expect("the quest block");
    save[block + 10..][..96].to_vec()
}

/// Sets `words` in the normal-difficulty quest record of a save.
fn with_quest_words(mut bytes: Vec<u8>, words: &[(usize, u16)]) -> Vec<u8> {
    let block = bytes.windows(4).position(|magic| magic == b"Woo!").expect("the quest block") + 10;
    for &(quest, word) in words {
        bytes[block + 2 * quest..][..2].copy_from_slice(&word.to_le_bytes());
    }
    finalize_character_save(&mut bytes);
    bytes
}

/// Loading the first 42 quest words clears the just-completed and cannot-complete
/// flags and sets bit 15 for pending rewards.
fn restored_quest_record(saved: &[u8]) -> Vec<u8> {
    let mut restored = saved.to_vec();
    for word in restored.chunks_exact_mut(2).take(42) {
        let flags = u16::from_le_bytes([word[0], word[1]]);
        let mut next = flags & !((1 << 13) | (1 << 14));
        if flags & (1 << 1) != 0 {
            next |= 1 << 15;
        }
        word.copy_from_slice(&next.to_le_bytes());
    }
    restored
}

/// The Act I introduction packet lists Akara and Kashya after the act byte,
/// in act order (0x94, 0x9A, 0x96, 0x93, 0x9B, 0x109). Unused slots hold 0xFFFF.
fn act1_intro_frame() -> Vec<u8> {
    let mut frame = vec![0x91, 0, 0x94, 0, 0x9b, 0];
    frame.resize(26, 0xff);
    frame
}

/// The parameterless stats and the player list codes of a written save.
fn saved_state(bytes: &[u8], tables: &ItemSaveTables) -> (BTreeMap<u32, u32>, Vec<([u8; 4], u32)>) {
    let sections =
        CountedCharacterSections::parse(bytes, make_save_file_rules::vanilla_stat_width).unwrap();
    let stats = sections
        .stats
        .iter()
        .filter(|stat| stat.param == 0)
        .map(|stat| (stat.id, stat.value))
        .collect();
    let mut at = sections.items_offset;
    let items = read_item_list(bytes, &mut at, tables)
        .unwrap()
        .iter()
        .map(|item| (item.code, item.mode))
        .collect();
    (stats, items)
}

/// Reads `width` bits starting at bit `offset`, least significant bit first.
fn lsb_bits(bytes: &[u8], offset: usize, width: usize) -> u32 {
    (0..width)
        .map(|bit| u32::from((bytes[(offset + bit) / 8] >> ((offset + bit) % 8)) & 1) << bit)
        .sum()
}

fn distance(a: [i32; 2], b: [i32; 2]) -> i32 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}

/// A walk over the wilderness that does not give up at the first obstacle: short run orders
/// (the run's path search covers a limited distance), a step aside when standing still, an
/// attack on a monster that holds the hero in place, and, when the hero gets no closer, a walk
/// back along its own trail (known walkable ground) before the next hop leaves at another angle.
#[derive(Default)]
struct Walker {
    attempts: u32,
    best: Option<(i32, u32)>,
    around: usize,
    asides: usize,
    hop: Option<[i32; 2]>,
    back: Option<[i32; 2]>,
    /// Attack a monster that holds the hero in place. Off while room gold is collected: a kill
    /// drops treasure-class items (gold among them) next to the room piles.
    fight: bool,
}

impl Walker {
    const AROUND: [[i32; 2]; 9] = [[0, 0], [0, 10], [10, 0], [0, -10], [-10, 0], [10, 10], [-10, 10], [10, -10], [-10, -10]];
    const ASIDE: [[i32; 2]; 8] = [[0, 8], [8, 0], [0, -8], [-8, 0], [8, 8], [-8, 8], [8, -8], [-8, -8]];

    /// One order toward `goal` (at most one packet); true once within `reach`.
    fn step(&mut self, hero: &mut Seat, goal: [i32; 2], reach: i32) -> bool {
        let Some(pos) = hero.position() else { return false };
        let left = distance(pos, goal);
        if left <= reach {
            return true;
        }
        self.attempts += 1;
        match self.best {
            Some((best, _)) if left < best => self.best = Some((left, self.attempts)),
            None => self.best = Some((left, self.attempts)),
            Some((_, since)) if self.attempts - since >= 40 => {
                self.around += 1;
                self.best = Some((left, self.attempts));
                self.back = hero.trail.len().checked_sub(8).map(|index| hero.trail[index]);
                self.hop = None;
            }
            Some(_) => {}
        }
        let blocker = hero
            .monsters
            .iter()
            .filter(|(_, monster)| monster.alive && distance(pos, monster.at) <= 2)
            .map(|(&guid, _)| guid)
            .next();
        if self.fight
            && hero.idle >= 6
            && let Some(blocker) = blocker
        {
            hero.attack_blocker(blocker);
        } else if hero.idle >= 10 {
            let aside = Self::ASIDE[self.asides % Self::ASIDE.len()];
            hero.run_to([pos[0] + aside[0], pos[1] + aside[1]]);
            self.asides += 1;
            self.hop = None;
            hero.idle = 0;
        } else if let Some(back) = self.back {
            if hero.approach(back, 3) {
                self.back = None;
            }
        } else {
            let target = if left <= 12 {
                goal
            } else if let Some(hop) = self.hop
                && distance(pos, hop) > 3
                && hero.idle < 4
            {
                hop
            } else {
                let delta = [goal[0] - pos[0], goal[1] - pos[1]];
                let scale = delta[0].abs().max(delta[1].abs()).max(1);
                let offset = Self::AROUND[self.around % Self::AROUND.len()];
                [pos[0] + delta[0] * 15 / scale + offset[0], pos[1] + delta[1] * 15 / scale + offset[1]]
            };
            self.hop = Some(target);
            hero.approach(target, 3);
        }
        false
    }
}

/// Keep 0x03 legs within 0x32 on each axis, allowing for movement since the last sample.
const RUN_LEG: i32 = 40;

/// The most exchanges an own 0x95 / 0x96 can take to report a move or a stop. The forced update
/// comes every 10 or 20 frames, and with unchanged life, mana and stamina it skips four of them
/// before it reports a position two cells away on either axis; one exchange takes at least one
/// frame.
const OWN_REPORT_GAP: u32 = 5 * 20 + 10;

/// The cells next to the player that a blocked order steps to, one more per failed retry.
const SIDE_STEPS: [[i32; 2]; 8] = [[1, 0], [0, 1], [-1, 0], [0, -1], [1, 1], [-1, 1], [-1, -1], [1, -1]];

/// Exchanges a side step runs before the blocked order is sent again: a step of one cell, also
/// diagonal, takes fewer frames, and one exchange takes at least one frame.
const SIDE_STEP_HOLD: u32 = 8;

/// Join and resurrection start at the encampment's group-0 marker. A player's
/// center sets collision bit 0x1000, included in the 0x1c09 placement mask, so
/// a second player lands on a nearby free cell when the marker is occupied.
fn near_town_start(at: [i32; 2]) -> bool {
    distance(at, cell(LIVE_TOWN_START)) <= 2
}

fn cell(at: [u16; 2]) -> [i32; 2] {
    at.map(i32::from)
}

/// One whole server frame; `None` at a clean end of the stream.
fn next_frame(wire: &mut impl Read) -> Option<Vec<u8>> {
    let mut buffer = Vec::new();
    loop {
        match s2c_frame_len(&buffer) {
            FrameLen::Complete(size) if buffer.len() == size => return Some(buffer),
            FrameLen::Unsupported => panic!("unsupported server frame {buffer:02x?}"),
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
        assert!(buffer.len() < 1 << 16, "unbounded server frame");
        let mut byte = [0];
        match wire.read(&mut byte) {
            Ok(0) if buffer.is_empty() => return None,
            Ok(0) => panic!("server stream ended inside {buffer:02x?}"),
            Ok(_) => buffer.push(byte[0]),
            Err(error) => panic!("server stream stopped after {buffer:02x?}: {error}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sample {
    /// A position report (vitals, own 0x0F, 0x15 without the teleport flag, own 0x59).
    At([i32; 2]),
    /// 0x15 with the teleport flag: the next reports may start elsewhere.
    Warp([i32; 2]),
}

#[derive(Clone, Copy, Debug)]
struct Monster {
    at: [i32; 2],
    alive: bool,
    /// The MonStats row of the 0xAC.
    class: u16,
}

impl Monster {
    fn living_mode(mode: u8) -> bool {
        !matches!(mode, monsters::mode::DEATH | monsters::mode::DEAD)
    }

    fn observe_mode(&mut self, packet: &MonsterPacket) {
        // A shaman can raise a Fallen in view without a new assignment. A queued
        // life message carries no mode, so it leaves the last observation intact.
        if let Some(&mode) = packet.modes().first() {
            self.alive = Self::living_mode(mode);
        }
    }
}

#[test]
fn a_revived_monster_can_be_hunted_again_without_a_new_assignment() {
    use d2_gs::d2gs::Position;
    use monsters::{Life128, ServerUnitId, UnitRef};

    let id = ServerUnitId(1);
    let position = Position { x: 100, y: 100 };
    let mut monster = Monster { at: [100, 100], alive: true, class: 19 };
    let action = |action| MonsterPacket::Action { id, action, position, mode_data: 0, hit_class: 0 };
    // Both Death and Dead remove the target. Revival can first appear as
    // Skill1, a return to Neutral or an attack on another unit.
    for revival in [
        MonsterPacket::ActionAt { id, action: 0x0C, target: position, mode_data: 0, hit_class: 0, position },
        MonsterPacket::Stop { id, position, life: Life128(128) },
        MonsterPacket::TargetActionAt {
            id, action: 0x0A, target: UnitRef { unit_type: 0, id: ServerUnitId(2) }, mode_data: 0, position,
        },
    ] {
        monster.observe_mode(&action(8));
        assert!(!monster.alive);
        monster.observe_mode(&action(9));
        assert!(!monster.alive);
        monster.observe_mode(&MonsterPacket::UnitLife { unit: UnitRef { unit_type: monsters::UNIT_MONSTER, id }, life: 128 });
        assert!(!monster.alive);
        monster.observe_mode(&revival);
        assert!(monster.alive);
    }
}

/// A scripted client and the state it has learned from the wire.
struct Seat {
    name: &'static str,
    wire: Inbound<TcpStream>,
    guid: Option<u32>,
    samples: Vec<Sample>,
    ready: bool,
    exchanges: u32,
    next_swing: u32,
    /// Exchanges since the own position last changed.
    idle: u32,
    /// The own positions walked, one per 3 subtiles moved: the way back to the patrol route.
    trail: Vec<[i32; 2]>,
    monsters: BTreeMap<u32, Monster>,
    ground: BTreeMap<u32, ([u8; 4], [i32; 2])>,
    /// Items the stream placed on this player: code and mode.
    owned: BTreeMap<u32, ([u8; 4], ItemMode)>,
    /// (opcode, item GUID) of every item message after the join.
    item_events: Vec<(u8, u32)>,
    /// Complete 0x9C and 0x9D frames after join, including cube actions and pages.
    item_messages: Vec<Vec<u8>>,
    corpses: Vec<u32>,
    /// The 0x5B rows: player GUID and the exchange that carried it.
    joined: BTreeMap<u32, u32>,
    /// The exchange that carried the own 0x04.
    ready_at: Option<u32>,
    others_created: BTreeSet<u32>,
    others_moved: BTreeSet<u32>,
    areas: BTreeSet<u8>,
    attributes: Vec<(u8, u32)>,
    order: Option<([i32; 2], u32)>,
    /// The own position the last order was sent from.
    order_from: Option<[i32; 2]>,
    /// Side steps in a row for the same blocked order.
    misses: u32,
    /// The exchange until which a side step runs; the blocked order follows it.
    side_step: Option<u32>,
    /// The opcodes of the last frames, for failure reports.
    recent: VecDeque<u8>,
    /// The opcode and exchange of each sample.
    sources: Vec<(u8, u32)>,
    /// The time bounds of each sample.
    stamps: Vec<Stamp>,
    /// Experience gains (0x1A..=0x1C) sent with vitals.
    experience_gains: u32,
    /// When the outstanding 0x6D was written.
    ping_sent: Instant,
    /// When the 0x6D of the last 0x8F read was written.
    floor: Instant,
    /// The opcodes read before the 0x04 (the JoinAct load).
    join_ops: Vec<u8>,
    /// Quest records from 0x28, including type, GUID and 96 record bytes.
    quest_records: Vec<Vec<u8>>,
    /// 0x51 objects: class and subtile.
    objects: BTreeMap<u32, (u16, [i32; 2])>,
    /// Object interaction byte from 0x51. Holds the shrine ID or chest flags (0x80 locks it).
    object_interact: BTreeMap<u32, u8>,
    /// The 0x0A of objects and of other players, in order.
    objects_removed: Vec<u32>,
    players_removed: Vec<u32>,
    /// Other players' 0x59, in order.
    player_creates: Vec<u32>,
    /// Player 0x2C: unit GUID and sound.
    sounds: Vec<(u32, u16)>,
    /// 0x7C: the item GUID of each scroll cast.
    item_casts: Vec<u32>,
    /// Player 0x10: the moving player and its target unit.
    to_targets: Vec<(u32, u32)>,
    /// 0xA7 / 0xA8 / 0xA9 of player units: opcode, GUID and state.
    states: Vec<(u8, u32, u8)>,
    /// Complete pet assignment frames (0x81).
    pet_params: Vec<Vec<u8>>,
    /// 0x9E / 0x9F / 0xA0 hireling stats: stat, unit GUID and value.
    merc_stats: Vec<(u8, u32, u32)>,
    /// NPC dialogue (0x27) with unit type, GUID and the first entry's string ID.
    npc_infos: Vec<(u8, u32, u16)>,
    /// Act NPC introduction flags (0x91).
    npc_intros: Vec<Vec<u8>>,
    /// Whole 0x22, 0x3E, 0x3F and 0x7D frames (item stats, cursor icon, broken state).
    item_frames: Vec<Vec<u8>>,
    /// Size byte of each 0x3E and the 0x00 frames from padding its buffer to 34 bytes.
    stat_padding: Vec<(u8, usize)>,
    /// Monster 0x2C: unit GUID and sound.
    monster_sounds: Vec<(u32, u16)>,
    /// 0x8E frames: assign, owner GUID, corpse GUID.
    corpse_assigns: Vec<(bool, u32, u32)>,
    /// Object 0x0E: GUID and animation mode.
    object_states: Vec<(u32, u32)>,
    /// Whole 0x5A, 0x75, 0x8B, 0x8C and 0x8D frames (events, roster, relationships, parties).
    relations: Vec<Vec<u8>>,
    /// Compact player ears of 0x9C / 0x9D: item GUID, class, level and name.
    ears: Vec<(u32, u8, u8, Vec<u8>)>,
    /// NPC transaction (0x2A) with trade type, result, unit GUID and gold.
    transactions: Vec<(u8, u8, u32, u32)>,
    /// Hireling list start (0x4F) as an empty row, followed by names and seeds (0x4E).
    hire_rows: Vec<Option<(u16, u32)>>,
    /// Hireling name and revival cost (0x9B).
    revive_costs: Vec<(u16, u32)>,
    /// Whole 0x9C frames of action 0x0B (an item in a store or gamble screen).
    shop: Vec<Vec<u8>>,
    /// Whole 0x77, 0x78, 0x79, 0x7B, 0x92, 0x9C and 0x9D frames (trade, hotkey and item messages).
    trade_frames: Vec<Vec<u8>>,
    /// Item GUID removed from a store or gamble screen by 0x9C action 0x0C.
    shop_removals: Vec<u32>,
    /// Item acceptance (0x58) with NPC GUID and UI type.
    item_accepts: Vec<(u32, u8)>,
    /// Cursor item removal (0x42) with unit type and player GUID.
    cursor_clears: Vec<(u8, u32)>,
    /// Whole 0x77 (UI/stash), 0x60 (portal destination), and 0x26 (chat/hover) frames.
    object_frames: Vec<Vec<u8>>,
    /// Skill level (0x21) as `(unit_type, remove, unit_id, skill, base_level, bonus_level)`.
    skill_updates: Vec<(u8, u8, u32, u16, u8, u8)>,
    /// Skill selection (0x23) as `(unit_type, unit_id, left, skill, owner)`.
    set_skills: Vec<(u8, u32, bool, u16, u32)>,
    /// Player position (0x15) as `(unit_id, [x, y], reassign)`.
    reassigns: Vec<(u32, [i32; 2], u8)>,
    /// 0xA7 / 0xA8 / 0xA9 of monster units: `(opcode, guid, state)`.
    monster_states: Vec<(u8, u32, u8)>,
    /// Unit health (0xAB) as `(unit_type, guid, hp128)`.
    unit_health: Vec<(u8, u32, u8)>,
    /// NPC health (0x0C) as `(guid, hp_byte & 0x7F)`.
    monster_hits: Vec<(u32, u8)>,
    /// NPC arrivals (0xAC) in order as `(guid, class, [x, y])`.
    monster_assigns: Vec<(u32, u16, [i32; 2])>,
    /// 0x51 object mode (`object_param`) by GUID.
    object_modes: BTreeMap<u32, u8>,
    /// Object 0x0E with the exchange that carried it: GUID, mode, exchange.
    object_state_frames: Vec<(u32, u32, u32)>,
    /// Own life (whole points) of each 0x18 / 0x95, with the exchange that carried it.
    lives: Vec<(u32, u32)>,
    /// Player hits (0x0D) with unit GUID, hit class, life byte and exchange.
    player_hits: Vec<(u32, u8, u8, u32)>,
    /// Room reveals (0x07) with area and origin in tiles.
    room_origins: BTreeSet<(u8, [u16; 2])>,
    /// 0x63 waypoint menus: the waypoint GUID of each.
    waypoint_menus: Vec<u32>,
    /// Visible type-5 warps from 0x09, excluding 0x0A removals, by class and subtile.
    warps: BTreeMap<u32, (u8, [i32; 2])>,
    /// Every frame read while set, whole and in order.
    log: Option<Vec<Vec<u8>>>,
    /// Whole 0xB3 frames: the parts of the saves an open game returns.
    returned: Vec<Vec<u8>>,
}

/// The host time bounds of one report, on the test's monotonic clock.
///
/// `floor`: the report followed the 0x8F of a 0x6D written at `floor` in the stream, so the
/// host flushed it, with the position of a frame after that 0x6D's dispatch, no earlier.
/// `received`: the host produced it no later. So the host time between two reports is at
/// most the second's `received` minus the first's `floor`.
#[derive(Clone, Copy, Debug)]
struct Stamp {
    floor: Instant,
    received: Instant,
}

impl Seat {
    fn new(name: &'static str, wire: Inbound<TcpStream>) -> Self {
        Self {
            name,
            wire,
            guid: None,
            samples: Vec::new(),
            ready: false,
            exchanges: 0,
            next_swing: 0,
            idle: 0,
            trail: Vec::new(),
            monsters: BTreeMap::new(),
            ground: BTreeMap::new(),
            owned: BTreeMap::new(),
            item_events: Vec::new(),
            item_messages: Vec::new(),
            corpses: Vec::new(),
            joined: BTreeMap::new(),
            ready_at: None,
            others_created: BTreeSet::new(),
            others_moved: BTreeSet::new(),
            areas: BTreeSet::new(),
            attributes: Vec::new(),
            order: None,
            order_from: None,
            misses: 0,
            side_step: None,
            recent: VecDeque::new(),
            sources: Vec::new(),
            stamps: Vec::new(),
            experience_gains: 0,
            ping_sent: Instant::now(),
            floor: Instant::now(),
            join_ops: Vec::new(),
            quest_records: Vec::new(),
            objects: BTreeMap::new(),
            object_interact: BTreeMap::new(),
            objects_removed: Vec::new(),
            players_removed: Vec::new(),
            player_creates: Vec::new(),
            sounds: Vec::new(),
            item_casts: Vec::new(),
            to_targets: Vec::new(),
            states: Vec::new(),
            pet_params: Vec::new(),
            merc_stats: Vec::new(),
            npc_infos: Vec::new(),
            npc_intros: Vec::new(),
            item_frames: Vec::new(),
            stat_padding: Vec::new(),
            monster_sounds: Vec::new(),
            corpse_assigns: Vec::new(),
            object_states: Vec::new(),
            relations: Vec::new(),
            ears: Vec::new(),
            transactions: Vec::new(),
            hire_rows: Vec::new(),
            revive_costs: Vec::new(),
            shop: Vec::new(),
            trade_frames: Vec::new(),
            shop_removals: Vec::new(),
            item_accepts: Vec::new(),
            cursor_clears: Vec::new(),
            object_frames: Vec::new(),
            skill_updates: Vec::new(),
            set_skills: Vec::new(),
            reassigns: Vec::new(),
            monster_states: Vec::new(),
            unit_health: Vec::new(),
            monster_hits: Vec::new(),
            monster_assigns: Vec::new(),
            object_modes: BTreeMap::new(),
            object_state_frames: Vec::new(),
            lives: Vec::new(),
            player_hits: Vec::new(),
            room_origins: BTreeSet::new(),
            waypoint_menus: Vec::new(),
            warps: BTreeMap::new(),
            log: None,
            returned: Vec::new(),
        }
    }

    /// The hireling GUIDs of every 0x81 this client read.
    fn hirelings(&self) -> BTreeSet<u32> {
        self.pet_params.iter().map(|p| u32::from_le_bytes(p[8..12].try_into().unwrap())).collect()
    }

    fn position(&self) -> Option<[i32; 2]> {
        self.samples.last().map(|sample| match *sample {
            Sample::At(at) | Sample::Warp(at) => at,
        })
    }

    fn sample(&mut self, sample: Sample) {
        let before = self.position();
        self.samples.push(sample);
        self.sources.push((self.recent.back().copied().unwrap_or(0), self.exchanges));
        self.stamps.push(Stamp { floor: self.floor, received: Instant::now() });
        if self.position() != before {
            self.idle = 0;
        }
    }

    fn send(&mut self, packet: &[u8]) {
        self.wire.write_all(packet).unwrap();
    }

    fn run_to(&mut self, at: [i32; 2]) {
        let mut packet = vec![0x03];
        packet.extend_from_slice(&(at[0] as u16).to_le_bytes());
        packet.extend_from_slice(&(at[1] as u16).to_le_bytes());
        self.send(&packet);
        self.order = Some((at, self.exchanges));
        self.order_from = self.position();
    }

    /// Runs toward `at`; true once within `reach`, or within `reach + 1` once a whole
    /// [`OWN_REPORT_GAP`] passed without a new own position. A new order goes out when the target moved
    /// or the player stood still for a few frames after the last order (a hit or a blocked
    /// path ended it). A target beyond `RUN_LEG` on either axis is run to in legs:
    /// the host rejects 0x01 and 0x03 targets more than 0x32 away on either axis
    /// and replies with a 0x15 position correction.
    ///
    /// The path of an order can start with a straight segment that cuts a blocked corner; the
    /// move then collides and the player stays on its cell, however often the order is sent
    /// again. When an order sent from the current own position is due again with the same
    /// target after a whole [`OWN_REPORT_GAP`] without a new own position (so the player stands
    /// within a cell of that position), the player first steps to a neighbouring cell
    /// ([`SIDE_STEPS`], the next one on each further miss) and the order follows from there.
    fn approach(&mut self, at: [i32; 2], reach: i32) -> bool {
        let Some(position) = self.position() else {
            return false;
        };
        if distance(position, at) <= reach {
            self.side_step = None;
            return true;
        }
        // After a whole report gap without a new own position the player stands within a cell
        // of its last report on each axis: unchanged stamina keeps a smaller move unreported.
        if self.idle >= OWN_REPORT_GAP && distance(position, at) <= reach + 1 {
            self.side_step = None;
            return true;
        }
        let leg = [0, 1].map(|axis| position[axis] + (at[axis] - position[axis]).clamp(-RUN_LEG, RUN_LEG));
        if let Some(until) = self.side_step {
            if self.exchanges < until {
                return false;
            }
            self.side_step = None;
            self.run_to(leg);
            return false;
        }
        let stale = match self.order {
            None => true,
            Some((target, issued)) if leg != at => {
                // A leg is renewed once it is mostly run, or when the path ended early.
                distance(position, target) <= RUN_LEG / 2 || distance(target, leg) > RUN_LEG || (self.exchanges - issued >= 6 && self.idle >= 4)
            }
            Some((target, issued)) => {
                distance(target, at) > 2 || (self.exchanges - issued >= 6 && self.idle >= 4)
            }
        };
        if stale {
            let blocked = self.order.is_some_and(|(target, _)| target == leg)
                && self.order_from == Some(position)
                && self.idle >= OWN_REPORT_GAP;
            if blocked {
                let [dx, dy] = SIDE_STEPS[self.misses as usize % SIDE_STEPS.len()];
                self.misses += 1;
                let mut packet = vec![0x03];
                packet.extend_from_slice(&((position[0] + dx) as u16).to_le_bytes());
                packet.extend_from_slice(&((position[1] + dy) as u16).to_le_bytes());
                self.send(&packet);
                self.side_step = Some(self.exchanges + SIDE_STEP_HOLD);
            } else {
                self.misses = 0;
                self.run_to(leg);
            }
        }
        false
    }

    /// Repeating an attack before its action frame restarts the swing. When
    /// clearing a route without a nearby observer, leave time for the damage
    /// marker even when the nearest blocker changes.
    fn attack_blocker(&mut self, guid: u32) -> bool {
        if self.exchanges < self.next_swing {
            return false;
        }
        self.attack(UNIT_MONSTER, guid);
        self.next_swing = self.exchanges + 20;
        true
    }

    fn attack(&mut self, unit_type: u32, guid: u32) {
        let mut packet = vec![0x06];
        packet.extend_from_slice(&unit_type.to_le_bytes());
        packet.extend_from_slice(&guid.to_le_bytes());
        self.send(&packet);
    }

    fn dead(&self) -> bool {
        self.guid.is_some_and(|guid| self.corpses.contains(&guid))
    }

    /// Nearest living monster outside the encampment, excluding town NPCs and animals.
    fn nearest_monster(&self, skip: &BTreeSet<u32>) -> Option<(u32, Monster)> {
        let position = self.position()?;
        let [x0, y0, x1, y1] = LIVE_TOWN_BOX;
        let in_town = |[x, y]: [i32; 2]| (x0..x1).contains(&x) && (y0..y1).contains(&y);
        self.monsters
            .iter()
            .filter(|(guid, monster)| monster.alive && !skip.contains(guid) && !in_town(monster.at))
            .min_by_key(|(guid, monster)| (distance(position, monster.at), **guid))
            .map(|(guid, monster)| (*guid, *monster))
    }

    /// Sends the 0x6D exchange (written by [`exchange`]) and reads through its 0x8F.
    fn drain(&mut self) {
        let before = self.position();
        loop {
            let frame = next_frame(&mut self.wire)
                .unwrap_or_else(|| panic!("{}: server closed the stream", self.name));
            if self.handle(&frame) {
                break;
            }
        }
        self.exchanges += 1;
        if self.position() == before {
            self.idle += 1;
        }
        self.note_trail();
    }

    /// Adds the own position to the trail once it is 3 subtiles from the last trail cell.
    fn note_trail(&mut self) {
        if let Some(position) = self.position()
            && self.trail.last().is_none_or(|&last| distance(last, position) >= 3)
        {
            self.trail.push(position);
        }
    }

    /// Reads frames until the stream ends.
    fn drain_to_end(&mut self) -> Vec<Vec<u8>> {
        self.wire
            .get_mut()
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut frames = Vec::new();
        while let Some(frame) = next_frame(&mut self.wire) {
            self.handle(&frame);
            frames.push(frame);
        }
        frames
    }

    /// Updates the view from one frame; true for the 0x8F of an exchange.
    fn handle(&mut self, frame: &[u8]) -> bool {
        let word = |at: usize| u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
        if frame == [0x00] && matches!(self.recent.back(), Some(0x3E | 0x00)) {
            if let Some(last) = self.stat_padding.last_mut() {
                last.1 += 1;
            }
        }
        if frame[0] == 0x3E && frame.len() >= 2 {
            self.stat_padding.push((frame[1], 0));
        }
        if self.recent.len() == 48 {
            self.recent.pop_front();
        }
        self.recent.push_back(frame[0]);
        if let Some(log) = self.log.as_mut() {
            log.push(frame.to_vec());
        }
        if !self.ready {
            self.join_ops.push(frame[0]);
        }
        if matches!(frame[0], 0x77 | 0x78 | 0x79 | 0x7B | 0x92 | 0x9C | 0x9D) {
            self.trade_frames.push(frame.to_vec());
        }
        if frame[0] == 0xB3 {
            self.returned.push(frame.to_vec());
        }
        match frame[0] {
            0x04 if frame.len() == 1 => {
                self.ready = true;
                self.ready_at.get_or_insert(self.exchanges);
            }
            0x81 if frame.len() == 20 => self.pet_params.push(frame.to_vec()),
            0x2A if frame.len() == 15 => self.transactions.push((frame[1], frame[2], word(7), word(11))),
            0x4E if frame.len() == 7 => self.hire_rows.push(Some((u16::from_le_bytes([frame[1], frame[2]]), word(3)))),
            0x4F if frame.len() == 1 => self.hire_rows.push(None),
            0x9B if frame.len() == 7 => self.revive_costs.push((u16::from_le_bytes([frame[1], frame[2]]), word(3))),
            0x9C if frame.len() > 8 && frame[1] == 0x0B => self.shop.push(frame.to_vec()),
            0x9C if frame.len() > 8 && frame[1] == 0x0C => self.shop_removals.push(word(4)),
            0x58 if frame.len() == 7 => self.item_accepts.push((word(1), frame[5])),
            0x42 if frame.len() == 6 => self.cursor_clears.push((frame[1], word(2))),
            0x21 if frame.len() == 12 => self.skill_updates.push((
                frame[1],
                frame[2],
                word(3),
                u16::from_le_bytes([frame[7], frame[8]]),
                frame[9],
                frame[10],
            )),
            0x23 if frame.len() == 13 => self.set_skills.push((
                frame[1],
                word(2),
                frame[6] != 0,
                u16::from_le_bytes([frame[7], frame[8]]),
                word(9),
            )),
            0x91 if frame.len() == 26 => self.npc_intros.push(frame.to_vec()),
            0x9E if frame.len() == 7 => self.merc_stats.push((frame[1], word(2), u32::from(frame[6]))),
            0x9F if frame.len() == 8 => {
                self.merc_stats.push((frame[1], word(2), u32::from(u16::from_le_bytes([frame[6], frame[7]]))));
            }
            0xA0 if frame.len() == 10 => self.merc_stats.push((frame[1], word(2), word(6))),
            0x27 if frame.len() >= 12 => {
                self.npc_infos.push((frame[1], word(2), u16::from_le_bytes([frame[10], frame[11]])));
            }
            0x0A if frame.len() == 6 => {
                let (unit_type, guid) = (u32::from(frame[1]), word(2));
                if unit_type == UNIT_MONSTER {
                    self.monsters.remove(&guid);
                } else if unit_type == UNIT_ITEM {
                    self.ground.remove(&guid);
                    self.item_events.push((0x0A, guid));
                } else if unit_type == UNIT_OBJECT {
                    self.objects.remove(&guid);
                    self.object_interact.remove(&guid);
                    self.objects_removed.push(guid);
                } else if unit_type == 0 {
                    self.players_removed.push(guid);
                } else if unit_type == 5 {
                    self.warps.remove(&guid);
                }
            }
            0x09 if frame.len() == 11 && frame[1] == 5 => {
                let xy = [u16::from_le_bytes([frame[7], frame[8]]), u16::from_le_bytes([frame[9], frame[10]])];
                self.warps.insert(word(2), (frame[6], cell(xy)));
            }
            0x51 if frame.len() == 14 => {
                if let Ok(ServerMessage::WorldObject(object)) = ServerMessage::decode(frame) {
                    self.objects.insert(object.unit_id, (object.object, cell([object.x, object.y])));
                    self.object_modes.insert(object.unit_id, object.object_param);
                    self.object_interact.insert(object.unit_id, object.interact_type);
                }
            }
            0x2C if frame.len() == 8 && frame[1] == 0 => {
                self.sounds.push((word(2), u16::from_le_bytes([frame[6], frame[7]])));
            }
            0x2C if frame.len() == 8 && u32::from(frame[1]) == UNIT_MONSTER => {
                self.monster_sounds.push((word(2), u16::from_le_bytes([frame[6], frame[7]])));
            }
            0x7C if frame.len() == 6 => self.item_casts.push(word(2)),
            0x5A | 0x65 | 0x75 | 0x8B | 0x8C | 0x8D => self.relations.push(frame.to_vec()),
            0x22 | 0x3E | 0x3F | 0x7D => self.item_frames.push(frame.to_vec()),
            0x77 | 0x60 | 0x26 => self.object_frames.push(frame.to_vec()),
            0x0E if frame.len() == 12 && u32::from(frame[1]) == UNIT_OBJECT => {
                self.object_states.push((word(2), word(8)));
                self.object_state_frames.push((word(2), word(8), self.exchanges));
            }
            0x0D if frame.len() == 13 && frame[1] == 0 => {
                self.player_hits.push((word(2), frame[6], frame[12], self.exchanges));
            }
            0x63 if frame.len() == 21 => self.waypoint_menus.push(u32::from_le_bytes(frame[1..5].try_into().unwrap())),
            0x10 if frame.len() == 16 && frame[1] == 0 => self.to_targets.push((word(2), word(8))),
            0xA7 | 0xA9 if frame.len() == 7 && frame[1] == 0 => self.states.push((frame[0], word(2), frame[6])),
            0xA8 if frame.len() > 7 && frame[1] == 0 => self.states.push((0xA8, word(2), frame[7])),
            0xA7 | 0xA9 if frame.len() == 7 && u32::from(frame[1]) == UNIT_MONSTER => {
                self.monster_states.push((frame[0], word(2), frame[6]));
            }
            0xA8 if frame.len() > 7 && u32::from(frame[1]) == UNIT_MONSTER => {
                self.monster_states.push((0xA8, word(2), frame[7]));
            }
            0x0C if frame.len() == 9 && u32::from(frame[1]) == UNIT_MONSTER => {
                self.monster_hits.push((word(2), frame[8] & 0x7F));
            }
            0x8E if frame.len() == 10 => {
                self.corpses.push(word(2));
                self.corpse_assigns.push((frame[1] != 0, word(2), word(6)));
            }
            // op, unit type, unit id, terminate type, then the 96-byte record.
            0x28 if frame.len() == 103 => self.quest_records.push(frame[7..103].to_vec()),
            0x1A if frame.len() == 2 => self.experience_gains += 1,
            0x1B if frame.len() == 3 => self.experience_gains += 1,
            0x1C if frame.len() == 5 => self.experience_gains += 1,
            0x19 if frame.len() == 2 => {
                // The vitals pass's small gold raise: the client adds it to its gold.
                let gold = self.attributes.iter().rev().find(|&&(id, _)| u32::from(id) == STAT_GOLD).map_or(0, |&(_, value)| value);
                self.attributes.push((STAT_GOLD as u8, gold.wrapping_add(u32::from(frame[1]))));
            }
            0x1D if frame.len() == 3 => self.attributes.push((frame[1], u32::from(frame[2]))),
            0x1E if frame.len() == 4 => self
                .attributes
                .push((frame[1], u32::from(u16::from_le_bytes([frame[2], frame[3]])))),
            0x1F if frame.len() == 6 => self.attributes.push((frame[1], word(2))),
            0x18 | 0x95 | 0x96 => {
                // Decode the two vitals packet layouts.
                let x_bit = match (frame[0], frame.len()) {
                    (0x18, 15) => 67,
                    (0x95, 13) => 53,
                    (0x96, 9) => 23,
                    _ => return false,
                };
                if frame[0] != 0x96 {
                    self.lives.push((lsb_bits(frame, 8, 15), self.exchanges));
                }
                let at = [
                    lsb_bits(frame, x_bit, 16) as i32,
                    lsb_bits(frame, x_bit + 16, 16) as i32,
                ];
                if at != [0, 0] {
                    self.sample(Sample::At(at));
                }
            }
            0x67..=0x6D | 0xAB | 0xAC => {
                if frame[0] == 0xAB && frame.len() == 7 {
                    self.unit_health.push((frame[1], word(2), frame[6]));
                } else if frame[0] == 0x69 && frame.len() == 12 && frame[5] == 3 {
                    // A hit reaction stores hp128 - 1 in the low byte of the first parameter.
                    let hp128 = (frame[10] & 0x7F).saturating_add(1).min(128);
                    self.monster_hits.push((word(1), hp128));
                } else if frame[0] == 0x6D && frame.len() == 10 && frame[9] < 128 {
                    self.monster_hits.push((word(1), frame[9]));
                }
                let Ok(Some((packet, _))) = monsters::decode(frame) else {
                    return false;
                };
                if !packet.is_monster() {
                    return false;
                }
                let guid = packet.unit_id().0;
                let at = match &packet {
                    MonsterPacket::Assign(assign) => {
                        let alive = Monster::living_mode(assign.mode());
                        let at = [i32::from(assign.position.x), i32::from(assign.position.y)];
                        self.monsters.insert(guid, Monster { at, alive, class: assign.class.0 });
                        self.monster_assigns.push((guid, assign.class.0, at));
                        return false;
                    }
                    MonsterPacket::Move { position, .. }
                    | MonsterPacket::MoveToTarget { position, .. }
                    | MonsterPacket::Action { position, .. }
                    | MonsterPacket::ActionAt { position, .. }
                    | MonsterPacket::TargetActionAt { position, .. }
                    | MonsterPacket::Stop { position, .. } => {
                        Some([i32::from(position.x), i32::from(position.y)])
                    }
                    _ => None,
                };
                if let Some(monster) = self.monsters.get_mut(&guid) {
                    if let Some(at) = at {
                        monster.at = at;
                    }
                    monster.observe_mode(&packet);
                }
            }
            0x9C | 0x9D => {
                let (guid, owner, bits) = match ServerMessage::decode(frame) {
                    Ok(ServerMessage::ItemWorld(item)) => (item.item_id, None, item.bits),
                    Ok(ServerMessage::ItemOwned(item)) => {
                        (item.item_id, Some(item.owner_id), item.bits)
                    }
                    _ => return false,
                };
                self.item_events.push((frame[0], guid));
                self.item_messages.push(frame.to_vec());
                let decoded = decode_item_bits(&bits);
                if let Some(ItemBase::Ear { class, level, name }) = &decoded.base {
                    self.ears.push((guid, *class, *level, name.clone()));
                }
                let Some(ItemBase::Code(code)) = decoded.base else {
                    return false;
                };
                match (decoded.mode, decoded.location) {
                    (
                        Some(ItemMode::OnGround | ItemMode::Dropping),
                        Some(ItemLocation::Ground { x, y }),
                    ) => {
                        self.ground.insert(guid, (code.0, cell([x, y])));
                        self.owned.remove(&guid);
                    }
                    (Some(mode @ (ItemMode::Stored | ItemMode::InBelt | ItemMode::Equip)), _)
                        if owner.is_none() || owner == self.guid =>
                    {
                        self.owned.insert(guid, (code.0, mode));
                        self.ground.remove(&guid);
                    }
                    _ => {}
                }
            }
            _ => match ServerMessage::decode(frame) {
                Ok(ServerMessage::Motion(ServerMotion::Pong { .. })) => {
                    self.floor = self.ping_sent;
                    return true;
                }
                Ok(ServerMessage::CreatePlayer(player)) => {
                    // The corpse shares the owner's name, so only the first matching 0x59 identifies the player.
                    let named = player.name.split(|&byte| byte == 0).next() == Some(self.name.as_bytes());
                    if named && self.guid.is_none_or(|guid| guid == player.unit_id) {
                        // The load's own 0x59 carries the unplaced unit at (0, 0).
                        self.guid = Some(player.unit_id);
                        if [player.x, player.y] != [0, 0] {
                            self.sample(Sample::At(cell([player.x, player.y])));
                        }
                    } else {
                        self.others_created.insert(player.unit_id);
                        self.player_creates.push(player.unit_id);
                    }
                }
                Ok(ServerMessage::PlayerJoined(player)) => {
                    self.joined.entry(player.unit_id).or_insert(self.exchanges);
                }
                Ok(ServerMessage::PlayerMove(motion)) if motion.unit_type == 0 => {
                    if Some(motion.unit_id) == self.guid {
                        self.sample(Sample::At(cell([motion.x, motion.y])));
                    } else {
                        self.others_moved.insert(motion.unit_id);
                    }
                }
                Ok(ServerMessage::Reassign(reassign)) if reassign.unit_type == 0 => {
                    let at = cell([reassign.x, reassign.y]);
                    self.reassigns.push((reassign.unit_id, at, reassign.reassign));
                    if Some(reassign.unit_id) == self.guid {
                        self.sample(if reassign.reassign == 0 {
                            Sample::At(at)
                        } else {
                            Sample::Warp(at)
                        });
                    }
                }
                Ok(ServerMessage::RoomAdd(room)) => {
                    self.areas.insert(room.area);
                    self.room_origins.insert((room.area, [room.x, room.y]));
                }
                _ => {}
            },
        }
        false
    }

    /// No own-position report moves farther from the previous one than a run could
    /// ([`max_step`]), except across a teleport.
    fn assert_no_jumps(&self, phase: &str) {
        let mut previous: Option<([i32; 2], Stamp)> = None;
        for (index, sample) in self.samples.iter().enumerate() {
            let stamp = self.stamps[index];
            match *sample {
                Sample::Warp(at) => previous = Some((at, stamp)),
                Sample::At(at) => {
                    if let Some((before, then)) = previous {
                        let scale = env::var("D2_SERVER_TIME_SCALE")
                            .ok()
                            .and_then(|v| v.trim().parse::<u128>().ok())
                            .filter(|&n| n >= 1)
                            .unwrap_or(1);
                        let millis = stamp.received.saturating_duration_since(then.floor).as_millis().saturating_mul(scale);
                        assert!(
                            distance(before, at) <= max_step(millis),
                            "{} {phase}: position jumped from {before:?} to {at:?} within {millis} ms (report {index}): {:?}",
                            self.name,
                            self.samples[index.saturating_sub(4)..(index + 4).min(self.samples.len())]
                                .iter()
                                .zip(&self.sources[index.saturating_sub(4)..])
                                .collect::<Vec<_>>()
                        );
                    }
                    previous = Some((at, stamp));
                }
            }
        }
    }

    fn summary(&self) -> String {
        format!(
            "{}: guid {:?} at {:?}, {} exchanges, {} experience gains, {} monsters (alive at {:?}), ground {:?}, owned {:?}, corpses {:?}, areas {:?}, recent {:02x?}",
            self.name,
            self.guid,
            self.position(),
            self.exchanges,
            self.experience_gains,
            self.monsters.len(),
            self.monsters.values().filter(|monster| monster.alive).map(|monster| monster.at).collect::<Vec<_>>(),
            self.ground
                .values()
                .map(|(code, at)| (String::from_utf8_lossy(code).into_owned(), *at))
                .collect::<Vec<_>>(),
            self.owned
                .values()
                .map(|(code, mode)| (String::from_utf8_lossy(code).into_owned(), *mode))
                .collect::<Vec<_>>(),
            self.corpses,
            self.areas,
            self.recent
        )
    }
}

/// One host frame for every seat: each writes 0x6D, then each reads through its 0x8F.
fn exchange(seats: &mut [&mut Seat]) {
    for seat in seats.iter_mut() {
        seat.ping_sent = Instant::now();
        seat.send(&ADMISSION_PING);
    }
    for seat in seats.iter_mut() {
        seat.drain();
    }
}

/// Exchanges until `seen` holds for `observer`, at most `budget` host frames, and returns either
/// way (the caller asserts). Each seat's 0x6D/0x8F round trip is its own read boundary, so a
/// packet the host sends both seats in one frame can reach the observer an exchange after the
/// actor saw it.
fn until_observed(actor: &mut Seat, observer: &mut Seat, budget: u32, seen: impl Fn(&Seat) -> bool) {
    for _ in 0..budget {
        if seen(observer) {
            return;
        }
        exchange(&mut [&mut *actor, &mut *observer]);
    }
}

/// Exchanges until every seat reported 0x04 and its first placed position.
fn until_ready(seats: &mut [&mut Seat]) {
    for _ in 0..200 {
        if seats.iter().all(|seat| seat.ready && seat.position().is_some()) {
            return;
        }
        exchange(seats);
    }
    panic!(
        "no 0x04: {:?}",
        seats.iter().map(|seat| seat.summary()).collect::<Vec<_>>()
    );
}

/// Both seats run the route; the trailing seat starts a few waypoints later.
fn run_route(alpha: &mut Seat, beta: &mut Seat) {
    let mut next = [0_usize, 0_usize];
    let mut spent = [0_u32, 0_u32];
    let lag = 3;
    while next.iter().any(|&index| index < LIVE_ROUTE_MOOR_FROM + 2) {
        for (index, seat) in [&mut *alpha, &mut *beta].into_iter().enumerate() {
            if next[index] >= LIVE_ROUTE_MOOR_FROM + 2 || seat.dead() {
                next[index] = next[index].max(LIVE_ROUTE_MOOR_FROM + 2);
                continue;
            }
            if index == 1 && next[1] + lag > next[0] && next[0] < LIVE_ROUTE_MOOR_FROM + 2 {
                continue;
            }
            let target = cell(LIVE_ROUTE[next[index]]);
            spent[index] += 1;
            if seat.approach(target, 2) {
                next[index] += 1;
                spent[index] = 0;
            }
            assert!(
                spent[index] < WAYPOINT_BUDGET,
                "waypoint {} {target:?} not reached: {}",
                next[index],
                seat.summary()
            );
        }
        exchange(&mut [alpha, beta]);
    }
}

#[derive(Debug, PartialEq)]
enum AlphaTask {
    Hunt,
    /// The ground item and the exchange count when the pick began.
    Pick(u32, u32),
    Drink(u32, usize),
    Done,
}

#[derive(Debug, PartialEq)]
enum BetaTask {
    Hunt,
    DeathSave,
    /// The sample and attribute counts when 0x41 went out.
    Resurrect(usize, usize),
    Done,
}

/// The first seat hunts until a kill and a dropped item, picks the item up and drinks a belt
/// potion; the second walks into the monsters, dies, waits for its death save and resurrects.
#[allow(clippy::too_many_arguments)]
fn fight(
    alpha: &mut Seat,
    beta: &mut Seat,
    redis: &mut FixtureStore,
    beta_key: &str,
    beta_seeded: &[u8],
    tables: &ItemSaveTables,
) -> (u32, [u8; 4]) {
    let mut alpha_task = AlphaTask::Hunt;
    let mut beta_task = BetaTask::Hunt;
    let mut route = [MOOR_WALK_FROM + 2; 2];
    let mut forward = [true; 2];
    // The trail a patrol walks back holds the fight's chases only, not the run from the town.
    alpha.trail.clear();
    beta.trail.clear();
    let mut hunted: [Option<(u32, u32)>; 2] = [None, None];
    // The hireling of a save is an ally, not prey.
    let allies: BTreeSet<u32> = alpha.hirelings().union(&beta.hirelings()).copied().collect();
    let mut skip: [BTreeSet<u32>; 2] = [allies.clone(), allies];
    let mut kills = 0_u32;
    let mut picked = None;
    let mut used_from = None;
    // Ground items a pick gave up on (another seat's drop behind an obstacle).
    let mut unreachable: BTreeSet<u32> = BTreeSet::new();
    let potion = alpha
        .owned
        .iter()
        .find(|(_, (code, mode))| code == b"hp1 " && *mode == ItemMode::InBelt)
        .map(|(guid, _)| *guid)
        .expect("the saved belt potion at the load");
    for _ in 0..FIGHT_BUDGET {
        // The first seat.
        match alpha_task {
            AlphaTask::Hunt => {
                let target = hunted[0]
                    .map(|(guid, _)| guid)
                    .filter(|guid| alpha.monsters.get(guid).is_some_and(|m| m.alive));
                if let Some((guid, _)) = hunted[0]
                    && target.is_none()
                    && alpha.monsters.get(&guid).is_some_and(|m| !m.alive)
                {
                    kills += 1;
                }
                if target.is_none() {
                    hunted[0] = alpha
                        .nearest_monster(&skip[0])
                        .filter(|(_, m)| distance(alpha.position().unwrap(), m.at) <= 40)
                        .map(|(guid, _)| (guid, alpha.exchanges));
                }
                // The own kill drops next to the seat; a far item can lie behind an obstacle
                // that the straight run toward it never passes.
                let item = alpha
                    .ground
                    .iter()
                    .filter(|(guid, (code, at))| {
                        code != b"gld " && !unreachable.contains(guid) && distance(alpha.position().unwrap(), *at) <= PICK_REACH
                    })
                    .min_by_key(|(guid, (_, at))| (distance(alpha.position().unwrap(), *at), **guid))
                    .map(|(guid, _)| *guid);
                // The seats share no party, so experience distinguishes this seat's kill from the other's.
                if alpha.experience_gains > 0
                    && let Some(item) = item
                {
                    alpha_task = AlphaTask::Pick(item, alpha.exchanges);
                } else if let Some((guid, since)) = hunted[0] {
                    let at = alpha.monsters.get(&guid).map_or([0, 0], |m| m.at);
                    if alpha.exchanges - since > HUNT_GIVE_UP || !alpha.monsters.contains_key(&guid) {
                        skip[0].insert(guid);
                        hunted[0] = None;
                    } else if alpha.approach(at, 3) {
                        alpha.attack_blocker(guid);
                    }
                } else {
                    patrol(alpha, &mut route[0], &mut forward[0]);
                }
            }
            AlphaTask::Pick(item, since) => {
                if alpha.exchanges - since > HUNT_GIVE_UP && !alpha.owned.contains_key(&item) {
                    unreachable.insert(item);
                    alpha_task = AlphaTask::Hunt;
                } else if let Some(&(code, _)) = alpha.owned.get(&item) {
                    picked = Some(code);
                    alpha_task = AlphaTask::Drink(potion, alpha.item_events.len());
                    alpha.send(&use_belt(potion));
                } else if let Some(&(_, at)) = alpha.ground.get(&item) {
                    if alpha.approach(at, 2) && alpha.exchanges % 8 == 0 {
                        let mut packet = vec![0x16];
                        packet.extend_from_slice(&UNIT_ITEM.to_le_bytes());
                        packet.extend_from_slice(&item.to_le_bytes());
                        packet.extend_from_slice(&0_u32.to_le_bytes());
                        alpha.send(&packet);
                    }
                } else {
                    // Somebody else's item now, or gone: hunt on.
                    alpha_task = AlphaTask::Hunt;
                }
            }
            AlphaTask::Drink(potion, from) => {
                if alpha.item_events[from..].iter().any(|&(_, guid)| guid == potion) {
                    used_from = Some(from);
                    alpha_task = AlphaTask::Done;
                }
            }
            AlphaTask::Done => {}
        }
        // The second seat.
        match beta_task {
            BetaTask::Hunt => {
                if beta.dead() {
                    beta_task = BetaTask::DeathSave;
                } else {
                    let target = hunted[1]
                        .filter(|(guid, _)| beta.monsters.get(guid).is_some_and(|m| m.alive));
                    // Rooms bordering town have flag 0x800000 and no monsters. The nearest
                    // targets can be more than 40 subtiles from the patrol.
                    if target.is_none() {
                        hunted[1] = beta
                            .nearest_monster(&skip[1])
                            .filter(|(_, m)| distance(beta.position().unwrap(), m.at) <= 80)
                            .map(|(guid, _)| (guid, beta.exchanges));
                    }
                    if let Some((guid, since)) = hunted[1] {
                        let at = beta.monsters.get(&guid).map_or([0, 0], |m| m.at);
                        if beta.exchanges - since > HUNT_GIVE_UP || !beta.monsters.contains_key(&guid) {
                            skip[1].insert(guid);
                            hunted[1] = None;
                        } else if beta.approach(at, 2) {
                            beta.attack_blocker(guid);
                        }
                    } else {
                        patrol(beta, &mut route[1], &mut forward[1]);
                    }
                }
            }
            BetaTask::DeathSave => {
                // The death save has no life left.
                if let Some(written) = redis.get(beta_key)
                    && written != beta_seeded
                    && saved_state(&written, tables).0.get(&STAT_LIFE).copied().unwrap_or(0) == 0
                {
                    beta.send(&[0x41]);
                    beta_task = BetaTask::Resurrect(beta.samples.len(), beta.attributes.len());
                }
            }
            BetaTask::Resurrect(samples, attributes) => {
                if beta.samples[samples..].iter().any(|sample| matches!(*sample, Sample::Warp(at) if near_town_start(at))) {
                    // Resurrection restores maximum life (0x1D..=0x1F).
                    assert!(
                        beta.attributes[attributes..].iter().any(|&(id, value)| u32::from(id) == STAT_LIFE && value > 0),
                        "resurrect life: {:?}",
                        &beta.attributes[attributes..]
                    );
                    beta_task = BetaTask::Done;
                }
            }
            BetaTask::Done => {}
        }
        if alpha_task == AlphaTask::Done && beta_task == BetaTask::Done {
            assert!(used_from.is_some());
            eprintln!(
                "live world fight: seed {}, {} exchanges, {kills} kills, picked {:?}",
                live_game_seed(),
                alpha.exchanges,
                picked.map(|code| String::from_utf8_lossy(&code).into_owned())
            );
            return (kills, picked.unwrap());
        }
        exchange(&mut [alpha, beta]);
    }
    panic!(
        "fight budget spent (seed {}): {alpha_task:?} {beta_task:?}, {kills} kills, hunted {hunted:?}, skipped {skip:?}, route {route:?}\n{}\n{}",
        live_game_seed(),
        alpha.summary(),
        beta.summary()
    );
}

const PATROL_SPACING: i32 = 8;
const PATROL_REACH: i32 = 2;

/// A chase can rejoin the walk several waypoints away. Keep a normal leg in progress
/// (eight cells plus the arrival tolerance and one unreported cell). Otherwise head
/// for the nearest local waypoint instead of cutting across terrain to the old one.
fn patrol_waypoint(position: [i32; 2], index: usize) -> Option<usize> {
    let nearest = (MOOR_WALK_FROM..MOOR_WALK.len())
        .filter(|&i| distance(position, cell(MOOR_WALK[i])) <= PATROL_SPACING)
        .min_by_key(|&i| {
            let [x, y] = cell(MOOR_WALK[i]);
            (x - position[0]).pow(2) + (y - position[1]).pow(2)
        })?;
    if distance(position, cell(MOOR_WALK[index])) <= PATROL_SPACING + PATROL_REACH + 1 {
        Some(index)
    } else {
        Some(nearest)
    }
}

#[test]
fn moor_patrol_rejoins_locally_after_a_chase_and_keeps_the_next_leg() {
    let old = MOOR_WALK_FROM + 5;
    let local = MOOR_WALK_FROM + 12;
    let [x, y] = cell(MOOR_WALK[local]);
    // Outside the walk, retrace the chase. At its edge, resume here from either direction.
    assert_eq!(patrol_waypoint([x, y - 9], old), None);
    assert_eq!(patrol_waypoint([x, y - 8], old), Some(local));
    assert_eq!(patrol_waypoint([x, y - 8], local + 5), Some(local));
    // The previous waypoint is still closer just after advancing the patrol.
    assert_eq!(patrol_waypoint([x - 3, y], local + 1), Some(local + 1));
    assert_eq!(patrol_waypoint([x + 3, y], local - 1), Some(local - 1));
}

/// Walk the Blood Moor route back and forth while no monster is in reach. Away
/// from the route, retrace the chase over known walkable ground.
fn patrol(seat: &mut Seat, index: &mut usize, forward: &mut bool) {
    let Some(position) = seat.position() else { return };
    if let Some(waypoint) = patrol_waypoint(position, *index) {
        *index = waypoint;
    } else {
        while seat.trail.last().is_some_and(|&point| distance(point, position) < 3) {
            seat.trail.pop();
        }
        if let Some(&back) = seat.trail.last() {
            seat.approach(back, 1);
            return;
        }
    }
    if seat.approach(cell(MOOR_WALK[*index]), PATROL_REACH) {
        if *forward && *index + 1 == MOOR_WALK.len() {
            *forward = false;
        } else if !*forward && *index == MOOR_WALK_FROM {
            *forward = true;
        }
        *index = if *forward { *index + 1 } else { *index - 1 };
    }
}

/// The subtile distance from a level arrival within which [`hop_until_monster`] looks.
const MONSTER_REACH: i32 = 200;
/// The exchanges [`hop_until_monster`] may spend hopping out.
const HOP_BUDGET: u32 = 1500;

/// Which rooms around an arrival hold monsters follows the game stream at their population, so
/// a level's population can lie beyond the rooms in view of the arrival. Hops toward the
/// farthest object or revealed room centre (a 0x07 origin and half an outdoor room) within
/// `reach` of the arrival, each hop revealing the rooms beyond it, until an alive monster is in
/// view within `reach`, then walks the hops back to the arrival. `step` runs one exchange.
/// Returns whether a monster came into view.
fn hop_until_monster(seat: &mut Seat, reach: i32, budget: u32, mut step: impl FnMut(&mut Seat)) -> bool {
    let origin = seat.position().expect("placed");
    let in_view = |seat: &Seat| seat.monsters.values().any(|m| m.alive && distance(m.at, origin) <= reach);
    let mut hops = vec![origin];
    let mut seen = BTreeSet::new();
    let mut spent = 0;
    let found = loop {
        if in_view(seat) {
            break true;
        }
        let here = seat.position().expect("placed");
        let objects = seat.objects.values().map(|&(_, at)| at);
        let rooms = seat.room_origins.iter().map(|&(_, [x, y])| [i32::from(x) * 5 + 20, i32::from(y) * 5 + 20]);
        let next = objects
            .chain(rooms)
            .filter(|at| !seen.contains(at) && distance(*at, origin) <= reach && distance(*at, here) >= 12)
            .max_by_key(|&at| (distance(at, origin), at));
        let Some(at) = next else { break false };
        seen.insert(at);
        seat.order = None;
        let mut ticks = 0;
        while !seat.approach(at, 4) && ticks < 120 && !in_view(seat) && spent < budget {
            step(seat);
            ticks += 1;
            spent += 1;
        }
        hops.push(seat.position().expect("placed"));
        if spent >= budget {
            break in_view(seat);
        }
    };
    eprintln!("hop from {origin:?}: monster in view {found} after {spent} exchanges, hops {hops:?}");
    for &back in hops.iter().rev() {
        seat.order = None;
        let mut ticks = 0;
        while !seat.approach(back, 2) && ticks < 120 {
            step(seat);
            ticks += 1;
        }
    }
    found
}

fn town_portal_scroll(x: u32, y: u32) -> Item {
    Item { mode: MODE_STORED, page: 1, x, y, code: *b"tsc ", ..belt_potion(0) }
}

/// A Town Portal scroll in belt slot `x`.
fn belt_town_portal_scroll(x: u32) -> Item {
    Item { code: *b"tsc ", ..belt_potion(x) }
}

/// Using a belt scroll with 0x26 casts Town Portal at the player's coordinates,
/// just like targeting that position with 0x20.
fn belt_town_portal(alpha: &mut Seat, beta: &mut Seat) {
    let alpha_guid = alpha.guid.expect("the own 0x59");
    let scroll = alpha
        .owned
        .iter()
        .find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::InBelt)
        .map(|(&guid, _)| guid)
        .expect("the belt's Town Portal scroll");
    let cast_at = alpha.position().expect("placed");
    assert!(!in_town(cast_at), "the cast stands in the Blood Moor: {}", alpha.summary());
    let known: BTreeSet<u32> = alpha.objects.keys().copied().collect();
    let casts = alpha.item_casts.len();
    let sounds = alpha.sounds.iter().filter(|&&sound| sound == (alpha_guid, SOUND_CAST)).count();
    alpha.send(&use_belt(scroll));
    let mut spent = 0;
    let field = loop {
        exchange(&mut [&mut *alpha, &mut *beta]);
        let field = alpha
            .objects
            .iter()
            .filter(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && !in_town(*at))
            .map(|(&guid, &(_, at))| (guid, at))
            .next();
        if let Some(field) = field {
            break field;
        }
        spent += 1;
        assert!(spent < PORTAL_BUDGET, "no field portal from the belt scroll: {}", alpha.summary());
    };
    assert!(distance(field.1, cast_at) <= 8, "the field portal {field:?} beside the caster at {cast_at:?}");
    assert_eq!(alpha.item_casts[casts..], [scroll], "the 0x7C of the belt scroll");
    let sounds_after = alpha.sounds.iter().filter(|&&sound| sound == (alpha_guid, SOUND_CAST)).count();
    assert_eq!(sounds_after, sounds + 1, "the cast sound: {:?}", alpha.sounds);
    // Consuming a belt item sends a 0x9C belt removal.
    assert_eq!(alpha.item_events.last(), Some(&(0x9C, scroll)), "the belt removal: {:?}", alpha.item_events);
    until_observed(alpha, beta, PORTAL_BUDGET, |beta| beta.objects.contains_key(&field.0));
    assert!(beta.objects.contains_key(&field.0), "the observer sees the field portal: {}", beta.summary());
}

/// Use an item at the target subtile (0x20).
fn use_item_at(guid: u32, at: [i32; 2]) -> Vec<u8> {
    let mut packet = vec![0x20];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet.extend_from_slice(&(at[0] as u32).to_le_bytes());
    packet.extend_from_slice(&(at[1] as u32).to_le_bytes());
    packet
}

/// Interact with an object (0x13).
fn interact_object(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x13];
    packet.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

/// Travel closes the current dialogue before the menu request. The item field
/// carries the destination level for this action.
fn choose_npc_travel(seat: &mut Seat, npc_id: u32, destination: u8) {
    seat.send(&ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id: npc_id }).encode());
    seat.send(&ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: u32::from(destination) }).encode());
}

fn in_town([x, y]: [i32; 2]) -> bool {
    let [x0, y0, x1, y1] = LIVE_TOWN_BOX;
    (x0..x1).contains(&x) && (y0..y1).contains(&y)
}

/// A second player watches a Town Portal round trip from the Blood Moor.
///
/// Using the scroll (0x20) creates a portal beside the caster (0x51, class 0x3B)
/// and its pair in town. The cast plays sound 7 and sends 0x7C before removing
/// the scroll with 0x9D. A distant interaction (0x13) makes the caster walk to
/// the portal, visible to the observer as 0x10. Arrival teleports the caster
/// to town (0x15, sound 8) and starts a 0x4B-frame cooldown. Returning places
/// the caster beside the field portal and removes both portals with 0x0A.
fn portal_round_trip(alpha: &mut Seat, beta: &mut Seat) {
    let alpha_guid = alpha.guid.expect("the own 0x59");
    let scroll = alpha
        .owned
        .iter()
        .find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::Stored)
        .map(|(&guid, _)| guid)
        .expect("the saved Town Portal scroll");
    let cast_at = alpha.position().expect("placed");
    assert!(!in_town(cast_at), "the cast stands in the Blood Moor: {}", alpha.summary());
    let known: BTreeSet<u32> = alpha.objects.keys().copied().collect();
    alpha.send(&use_item_at(scroll, cast_at));
    let mut spent = 0;
    let field = loop {
        exchange(&mut [&mut *alpha, &mut *beta]);
        let field = alpha
            .objects
            .iter()
            .filter(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && !in_town(*at))
            .map(|(&guid, &(_, at))| (guid, at))
            .next();
        if let Some(field) = field {
            break field;
        }
        spent += 1;
        assert!(spent < PORTAL_BUDGET, "no field portal: {}", alpha.summary());
    };
    assert!(distance(field.1, cast_at) <= 8, "the field portal {field:?} beside the caster at {cast_at:?}");
    assert_eq!(alpha.item_casts, [scroll], "the 0x7C of the scroll");
    assert!(alpha.sounds.contains(&(alpha_guid, SOUND_CAST)), "the cast sound: {:?}", alpha.sounds);
    assert!(alpha.item_events.contains(&(0x9D, scroll)), "ItemModeConsumeItem's 0x9D: {:?}", alpha.item_events);
    until_observed(alpha, beta, PORTAL_BUDGET, |beta| beta.objects.contains_key(&field.0));
    assert!(beta.objects.contains_key(&field.0), "the observer sees the field portal: {}", beta.summary());

    // Step toward town, then send 0x13 from outside interaction range to trigger a walk.
    let back = cell(LIVE_ROUTE[LIVE_ROUTE_MOOR_FROM - 1]);
    let mut spent = 0;
    while !alpha.approach(back, 1) {
        exchange(&mut [&mut *alpha, &mut *beta]);
        spent += 1;
        assert!(spent < PORTAL_BUDGET, "no step back: {}", alpha.summary());
    }
    for _ in 0..4 {
        exchange(&mut [&mut *alpha, &mut *beta]);
    }
    let warps = |seat: &Seat| seat.samples.iter().filter(|sample| matches!(sample, Sample::Warp(_))).count();
    let warps_before = warps(alpha);
    let intros_before = alpha.npc_intros.len();
    alpha.send(&interact_object(field.0));
    let mut spent = 0;
    while warps(alpha) == warps_before {
        exchange(&mut [&mut *alpha, &mut *beta]);
        spent += 1;
        assert!(spent < PORTAL_BUDGET, "the field portal did not take the walker: {}", alpha.summary());
    }
    let Some(Sample::Warp(arrival)) = alpha.samples.iter().rev().find(|sample| matches!(sample, Sample::Warp(_))).copied() else {
        unreachable!()
    };
    assert!(in_town(arrival), "the field portal leads into the encampment: {arrival:?}");
    assert!(
        beta.to_targets.contains(&(alpha_guid, field.0)),
        "the observer sees the walk to the portal (0x10): {:?} / {}",
        beta.to_targets,
        beta.summary()
    );
    for _ in 0..4 {
        exchange(&mut [&mut *alpha, &mut *beta]);
    }
    assert!(alpha.sounds.contains(&(alpha_guid, SOUND_ENTER)), "the entry sound: {:?}", alpha.sounds);
    // Entering the encampment sends the NPC introductions (0x91).
    assert_eq!(alpha.npc_intros[intros_before..], [act1_intro_frame()], "the town re-entry's 0x91");
    assert!(beta.npc_intros.is_empty(), "the observer gets no 0x91: {:02x?}", beta.npc_intros);
    assert!(
        alpha.states.iter().any(|&(op, guid, state)| op != 0xA9 && guid == alpha_guid && state == STATE_JUST_PORTALED),
        "STATE_just_portaled: {:?}",
        alpha.states
    );
    let town = alpha
        .objects
        .iter()
        .find(|(guid, (class, at))| *class == TOWN_PORTAL && **guid != field.0 && in_town(*at))
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("the town portal: {}", alpha.summary()));

    // The town portal back into the Blood Moor; the pair closes behind the walker.
    let warps_before = warps(alpha);
    alpha.send(&interact_object(town));
    let mut spent = 0;
    while warps(alpha) == warps_before {
        exchange(&mut [&mut *alpha, &mut *beta]);
        spent += 1;
        assert!(spent < PORTAL_BUDGET, "the town portal did not take the walker: {}", alpha.summary());
    }
    let Some(Sample::Warp(back_at)) = alpha.samples.iter().rev().find(|sample| matches!(sample, Sample::Warp(_))).copied() else {
        unreachable!()
    };
    assert!(!in_town(back_at) && distance(back_at, field.1) <= 8, "back beside the field portal {field:?}: {back_at:?}");
    // The portal cooldown expires after 0x4B frames.
    for _ in 0..90 {
        exchange(&mut [&mut *alpha, &mut *beta]);
    }
    for seat in [&*alpha, &*beta] {
        assert!(
            seat.objects_removed.contains(&field.0) && !seat.objects.contains_key(&field.0),
            "{} sees the field portal close: {}",
            seat.name,
            seat.summary()
        );
    }
    assert!(alpha.objects_removed.contains(&town), "the town portal closes: {}", alpha.summary());
    assert!(
        alpha.states.iter().any(|&(op, guid, state)| op == 0xA9 && guid == alpha_guid && state == STATE_JUST_PORTALED),
        "STATE_just_portaled ends: {:?}",
        alpha.states
    );
    // The observer loses the walker on departure (0x0A) and sees the return (0x59).
    let gone = beta.players_removed.iter().position(|&guid| guid == alpha_guid);
    assert!(gone.is_some(), "the observer's 0x0A of the walker: {:?}", beta.players_removed);
    assert!(
        beta.player_creates.iter().filter(|&&guid| guid == alpha_guid).count() >= 2,
        "the observer's 0x59 of the returning walker: {:?}",
        beta.player_creates
    );
    assert!(beta.sounds.contains(&(alpha_guid, SOUND_ENTER)), "the observer hears the return: {:?}", beta.sounds);
    eprintln!(
        "portal round trip: field {field:?}, arrival {arrival:?}, back {back_at:?}, beta removed {:?}, beta creates {:?}, alpha states {:?}, beta sounds {:?}",
        beta.players_removed, beta.player_creates, alpha.states, beta.sounds
    );
}

fn use_belt(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x26];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet.extend_from_slice(&0_u32.to_le_bytes());
    packet.extend_from_slice(&0_u32.to_le_bytes());
    packet
}

/// Close the host's input and wait for its orderly exit, then check its status.
///
/// Final heartbeat and fleet writes take several store round trips, which can
/// be slow under load. The 120-second limit guards against a hung host.
fn stop(mut server: Host, phase: &str) {
    drop(server.child.stdin.take());
    let started = Instant::now();
    while server.child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(120) {
        thread::sleep(Duration::from_millis(10));
    }
    eprintln!("live world {phase}: host exited {:?} after its input ended", started.elapsed());
    server.finish();
}

/// Entering state 4 queues the entrant's 0x04 and the 0x5B join rows in the
/// same frame. An exchange ends at the
/// 0x8F of its 0x6D, which ingress queues ahead of the frame's own output, and the two seats'
/// 0x6D can reach different frames, so a frame's output lands in an exchange of either side of
/// that boundary: the seated client reads the row within one exchange of the entrant's 0x04
/// (the seats exchange in lockstep since the entrant connected, so their counters differ by a
/// constant).
fn assert_same_flush_membership(seated: &Seat, entrant: &Seat, entrant_guid: u32) {
    let offset = seated.exchanges - entrant.exchanges;
    let ready = entrant.ready_at.expect("the entrant's 0x04");
    assert_eq!(entrant.joined.get(&entrant_guid), Some(&ready), "own row with the 0x04: {}", entrant.summary());
    let row = seated.joined.get(&entrant_guid).copied().expect("the seated client's row");
    assert!(
        row.abs_diff(ready + offset) <= 1,
        "the seated client's row (exchange {row}) with the entrant's 0x04 (exchange {}): {} / {}",
        ready + offset,
        seated.summary(),
        entrant.summary()
    );
}

/// On leave (0x69), the host sends 0xB0 directly before flushing pending unit
/// updates and state commands 0x05 and 0x06.
///
/// During JoinAct, the hireling's 0x27 precedes quest packets 0x5E, 0x28 and
/// 0x29. The pet list (0x81) follows the owner's 0x5B. The hireling then
/// appears beside the owner with stats in 0x9E, 0x9F and 0xA0.
fn assert_hireling_load(seat: &Seat, owner: u32, phase: u32) {
    let ops = &seat.join_ops;
    let quest_join = ops.windows(3).position(|o| o == [0x5e, 0x28, 0x29]).expect("quest join");
    let level = ops.iter().position(|&op| op == 0x27).unwrap_or_else(|| panic!("phase {phase}: no 0x27 in {ops:02x?}"));
    assert!(level < quest_join && !ops.contains(&0x81), "phase {phase}: load order {ops:02x?}");
    let [params] = seat.pet_params.as_slice() else { panic!("one 0x81: {:02x?}", seat.pet_params) };
    let word = |at: usize| u32::from_le_bytes(params[at..at + 4].try_into().unwrap());
    let merc = word(8);
    assert_eq!(params[1], 7, "PETTYPE_hireable");
    assert_eq!(word(4), owner, "the owner GUID");
    assert_eq!(word(12), 0x1234, "the saved seed");
    assert_eq!(seat.npc_infos.first(), Some(&(1, merc, 0x0d7c)), "MercApplyLevelStats' message");
    let stats: BTreeMap<u8, u32> = seat.merc_stats.iter().filter(|s| s.1 == merc).map(|s| (s.0, s.2)).collect();
    eprintln!("live world phase {phase}: hireling {merc} stats {stats:?}");
    assert_eq!(stats.get(&0x0d), Some(&5000), "the saved experience: {:?}", seat.merc_stats);
    for stat in [0x0c, 0x00, 0x02, 0x07, 0x06, 0x1f, 0x1e, 0x15, 0x16, 0x27, 0x29, 0x2b, 0x2d] {
        assert!(stats.contains_key(&stat), "SendMercPackets stat {stat:#x}: {:?}", seat.merc_stats);
    }
    let unit = seat.monsters.get(&merc).unwrap_or_else(|| panic!("phase {phase}: the hireling unit {merc} not assigned: {}", seat.summary()));
    assert!(unit.alive, "a living hireling");
    let at = seat.position().expect("own position");
    assert!(distance(at, unit.at) <= 4, "PetsTeleportToRoom onto the player: {at:?} {:?}", unit.at);
}

fn leave(seat: &mut Seat) {
    seat.send(&[0x69]);
    let frames = seat.drain_to_end();
    let opcodes: Vec<u8> = frames.iter().map(|frame| frame[0]).collect();
    let terminal = opcodes.iter().rposition(|&opcode| opcode == 0xb0);
    assert!(
        terminal.is_some_and(|at| at + 2 < opcodes.len()) && opcodes.ends_with(&[0x05, 0x06]),
        "{} leave: {opcodes:02x?}",
        seat.name
    );
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_world_plays_two_characters_through_the_blood_moor_across_a_restart() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let first_gsid = (nonce & 0x3fff_ffff) + 0x4000_0000;
    let first_sequence = (nonce.rotate_left(7) & 0xffff_ff00).max(256);
    let first_game_id = 52_000 + ((nonce >> 8) % 3_000) as u16;
    let account_a = format!("lwa{nonce:08x}");
    let account_b = format!("lwb{nonce:08x}");
    let key = |account: &str, name: &str| format!("realmd:char:{account}:{name}");
    let alpha_key = key(&account_a, ALPHA.name);
    let beta_key = key(&account_b, BETA.name);
    // NPC introduction bits for Akara (2) and Kashya (4).
    let mut alpha_save = with_npc_intros(live_save(ALPHA, ALPHA_STATS, &[belt_potion(0), belt_potion(1)], &tables), 0x14);
    alpha_save[0xaf..0xbf].copy_from_slice(&HIRELING_RECORD);
    // A saved hireling requires an item list after the corpse block's `jf` marker.
    // A missing list fails the load with 0x16 (0xB4 reason 0x0A).
    let jf = alpha_save.windows(4).rposition(|window| window == b"jfkf").expect("the expansion tail") + 2;
    alpha_save.splice(jf..jf, *b"JM\0\0");
    let alpha_save = with_quest_words(alpha_save, &SEEDED_QUEST_WORDS);
    let beta_save = live_save(BETA, BETA_STATS, &[], &tables);
    redis.seed(&alpha_key, &alpha_save);
    redis.seed(&format!("realmd:charver:{account_a}/{}", ALPHA.name), b"11");
    redis.seed(&beta_key, &beta_save);
    redis.seed(&format!("realmd:charver:{account_b}/{}", BETA.name), b"12");
    let member_a = RealmMember {
        character: ALPHA,
        account: &account_a,
        level: 1,
    };
    let member_b = RealmMember {
        character: BETA,
        account: &account_b,
        level: 1,
    };
    let changes = [(1, 1, member_a), (1, 2, member_b)];

    let mut phase_alpha_items = Vec::new();
    let mut phase_alpha_quests: Vec<u8> = Vec::new();
    for phase in 0..2_u32 {
        let gsid = first_gsid + phase;
        let game_id = first_game_id + phase as u16;
        let mut sequence = first_sequence + 8 * phase;
        let server_key = format!("realmd:gs:{gsid:x}");
        let queue = format!("realmd:gsq:{gsid:x}");
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"])
            .arg(&data)
            .args(["--listen", "127.0.0.1:0", "--store"])
            .arg(store.to_string())
            .arg("--gsid")
            .arg(gsid.to_string())
            .arg("--game-id")
            .arg(game_id.to_string())
            .args([
                "--game-count",
                "1",
                "--seats",
                "2",
                "--write-saves",
                "--live-world",
                "--exit-on-input-end",
                "--game-seed",
            ])
            .arg(live_game_seed().to_string())
            .stdin(Stdio::piped());
        let (server, address) = Host::spawn(command);
        let heartbeat = await_realm("live-world game server registration", || {
            redis.get(&server_key)
        });
        assert_eq!(heartbeat, realm_heartbeat(address, 0, false));
        let mut create = vec![0, 1, 0, 0];
        create.extend_from_slice(format!("Live{phase}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
        sequence += 1;
        let mut offer = |redis: &mut FixtureStore, character: CharacterFixture, account: &str| {
            let mut join = u32::from(game_id).to_le_bytes().repeat(2);
            join.extend_from_slice(character.name.as_bytes());
            join.push(0);
            join.extend_from_slice(account.as_bytes());
            join.extend_from_slice(b"\0\0");
            let reply = redis.request(&queue, 0x21, sequence, &join);
            assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
            sequence += 1;
        };

        offer(&mut redis, ALPHA, &account_a);
        let mut alpha = Seat::new(ALPHA.name, ready_realm_character(address, game_id, ALPHA));
        if phase == 0 {
            assert_realm_membership(&mut redis, game_id, &changes[..1], false);
        }
        send_join_act(&mut alpha.wire);
        until_ready(&mut [&mut alpha]);
        assert_eq!(alpha.position(), Some(cell(LIVE_TOWN_START)), "{}", alpha.summary());
        assert_eq!(alpha.areas.iter().copied().collect::<Vec<_>>(), [1], "JoinAct in the encampment");
        let alpha_guid = alpha.guid.expect("the own 0x59");
        // Character and hireling data precede 0x5E, 0x28 (type 6, player record)
        // and 0x29. The handshake (0x0B) and portal flags (0x5F) follow.
        eprintln!("live world phase {phase}: join opcodes {:02x?}", alpha.join_ops);
        let quest_join = alpha.join_ops.windows(3).position(|ops| ops == [0x5e, 0x28, 0x29]);
        assert!(
            quest_join.is_some_and(|at| alpha.join_ops[..at].contains(&0x94)
                && alpha.join_ops[..at].iter().all(|&op| !matches!(op, 0x0b | 0x5f))),
            "quest join packets around the load: {:02x?}",
            alpha.join_ops
        );
        // The owner's 0x81 follows its own 0x5B in the 0x04 frame.
        for _ in 0..40 {
            if !alpha.pet_params.is_empty() {
                break;
            }
            exchange(&mut [&mut alpha]);
        }
        assert_hireling_load(&alpha, alpha_guid, phase);
        let join_record = alpha.quest_records.first().cloned().expect("the join's 0x28");
        if phase == 0 {
            assert_eq!(join_record, restored_quest_record(&saved_quest_record(&alpha_save)), "the quest record at the join");
        }
        let mut join_items: Vec<([u8; 4], ItemMode)> = alpha.owned.values().copied().collect();
        join_items.sort_by_key(|&(code, mode)| (code, mode as u8));
        alpha.item_events.clear();

        if phase == 1 {
            // The restarted process loads what the first one saved.
            assert_eq!(join_items, phase_alpha_items, "items after the restart");
            // The join's 0x28 shows the restored quest record saved by the first process.
            assert_eq!(join_record, restored_quest_record(&phase_alpha_quests), "the quest record after the restart");
            alpha.assert_no_jumps("rejoin");
            leave(&mut alpha);
            stop(server, "rejoin");
            break;
        }

        offer(&mut redis, BETA, &account_b);
        let mut beta = Seat::new(BETA.name, ready_realm_character(address, game_id, BETA));
        assert_realm_membership(&mut redis, game_id, &changes[..2], false);
        send_join_act(&mut beta.wire);
        until_ready(&mut [&mut alpha, &mut beta]);
        let beta_guid = beta.guid.expect("the own 0x59");
        // Alpha occupies the spawn marker (collision bit 0x1000).
        assert!(beta.position().is_some_and(near_town_start) && beta.position() != alpha.position(), "{}", beta.summary());
        // Entering state 4 sends the new player's 0x5B to the seated client.
        exchange(&mut [&mut alpha, &mut beta]);
        assert!(alpha.joined.contains_key(&beta_guid), "{}", alpha.summary());
        assert!(beta.joined.contains_key(&beta_guid), "{}", beta.summary());
        assert_same_flush_membership(&alpha, &beta, beta_guid);
        // Placement sets the room before the first update, so joining causes no
        // level change and sends no NPC introductions (0x91).
        assert!(alpha.npc_intros.is_empty(), "no 0x91 at the join: {:02x?}", alpha.npc_intros);
        assert!(beta.npc_intros.is_empty(), "no 0x91 at the join: {:02x?}", beta.npc_intros);
        let intros_before_walk = alpha.npc_intros.len();

        run_route(&mut alpha, &mut beta);
        assert_eq!(alpha.npc_intros.len(), intros_before_walk, "leaving the town sends no 0x91");
        assert!(alpha.areas.contains(&2), "the run reveals Blood Moor rooms: {}", alpha.summary());
        assert!(!alpha.monsters.is_empty(), "the Blood Moor population: {}", alpha.summary());
        // Each player sees the other's movement in the room.
        assert!(alpha.others_created.contains(&beta_guid), "{}", alpha.summary());
        assert!(beta.others_moved.contains(&alpha_guid), "{}", beta.summary());

        let (kills, picked) = fight(&mut alpha, &mut beta, &mut redis, &beta_key, &beta_save, &tables);
        assert!(kills > 0 && alpha.experience_gains > 0);
        alpha.assert_no_jumps("play");
        beta.assert_no_jumps("play");

        leave(&mut beta);
        leave(&mut alpha);
        stop(server, "play");

        let alpha_saved = redis.get(&alpha_key).unwrap();
        assert_eq!(alpha_saved[0xaf..0xbf], HIRELING_RECORD, "the saved hireling record");
        // Saving uses the quest record for the current difficulty (normal).
        phase_alpha_quests = saved_quest_record(&alpha_saved);
        assert_eq!(Some(&phase_alpha_quests), alpha.quest_records.last(), "the live quest record saved (join {join_record:02x?})");
        let (alpha_stats, alpha_items) = saved_state(&alpha_saved, &tables);
        assert!(
            alpha_stats.get(&STAT_EXPERIENCE).copied().unwrap_or(0) > 0,
            "experience of {kills} kills ({} gains) saved: {alpha_stats:?}",
            alpha.experience_gains
        );
        // The two saved belt potions less the one drunk, plus the picked item (gold piles are
        // not items; a picked potion may join the belt).
        let mut codes: Vec<[u8; 4]> = alpha_items.iter().map(|(code, _)| *code).collect();
        codes.sort();
        let mut expected = vec![*b"hp1 ", picked];
        expected.sort();
        assert_eq!(codes, expected, "picked {:?}, one of two belt potions drunk", String::from_utf8_lossy(&picked));
        assert!(
            alpha_items.iter().any(|(code, mode)| code == b"hp1 " && *mode == MODE_BELT),
            "the undrunk potion stays in the belt: {alpha_items:?}"
        );
        let (beta_stats, _) = saved_state(&redis.get(&beta_key).unwrap(), &tables);
        assert_eq!(beta_stats.get(&STAT_LIFE).copied(), Some(4 << 8), "resurrected life saved");
        phase_alpha_items = alpha_items
            .iter()
            .map(|&(code, mode)| {
                let mode = match mode {
                    MODE_BELT => ItemMode::InBelt,
                    MODE_EQUIP => ItemMode::Equip,
                    _ => ItemMode::Stored,
                };
                (code, mode)
            })
            .collect();
        phase_alpha_items.sort_by_key(|&(code, mode)| (code, mode as u8));
    }
}

/// `serve-character --live-world`: the realm's live game for two local saves, on the real
/// `Area`. It replaces the scripted `--world-walk` host: both characters join the generated
/// encampment, run into the Blood Moor while each observes the other, leave, and a restarted
/// process admits the save written at departure.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_walks_two_saves_into_the_blood_moor_and_readmits_the_rewritten_save() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let alpha_path = dir.path().join("LiveAlpha.d2s");
    let beta_path = dir.path().join("LiveBeta.d2s");
    // NPC introduction bits for Akara (2) and Kashya (4).
    let alpha_save = with_quest_words(
        with_npc_intros(
            live_save(ALPHA, ALPHA_STATS, &[belt_potion(0), town_portal_scroll(0, 0), belt_town_portal_scroll(1)], &tables),
            0x14,
        ),
        &SEEDED_QUEST_WORDS,
    );
    fs::write(&alpha_path, &alpha_save).unwrap();
    // A durable observer: the Blood Moor population must not end the walk.
    fs::write(&beta_path, live_save(BETA, ALPHA_STATS, &[], &tables)).unwrap();

    let mut saved_quests: Vec<u8> = Vec::new();
    for phase in 0..2_u32 {
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-character", "--live-world", "--data-dir"])
            .arg(&data)
            .arg("--save")
            .arg(&alpha_path)
            .arg("--peer-save")
            .arg(&beta_path)
            .arg("--game-hash")
            .arg(GAME_HASH.to_string())
            .arg("--game-token")
            .arg(GAME_TOKEN.to_string())
            .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
            .arg(live_game_seed().to_string())
            .stdin(Stdio::piped());
        let (server, address) = Host::spawn(command);
        let mut alpha = Seat::new(ALPHA.name, ready_saved_character(address, false, false, ALPHA));
        send_join_act(&mut alpha.wire);
        until_ready(&mut [&mut alpha]);
        assert_eq!(alpha.position(), Some(cell(LIVE_TOWN_START)), "{}", alpha.summary());
        assert_eq!(alpha.areas.iter().copied().collect::<Vec<_>>(), [1], "JoinAct in the encampment");
        let alpha_guid = alpha.guid.expect("the own 0x59");
        let join_record = alpha.quest_records.first().cloned().expect("the join's 0x28");
        if phase == 0 {
            assert_eq!(join_record, restored_quest_record(&saved_quest_record(&alpha_save)), "the quest record at the join");
        }
        let mut owned: Vec<[u8; 4]> = alpha.owned.values().map(|&(code, _)| code).collect();
        owned.sort();
        // The first process consumed both scrolls; the restart loads the potion alone.
        let expected: &[[u8; 4]] = if phase == 0 { &[*b"hp1 ", *b"tsc ", *b"tsc "] } else { &[*b"hp1 "] };
        assert_eq!(owned, expected, "the saved items");

        if phase == 1 {
            // Restore the quest record written at departure.
            assert_eq!(join_record, restored_quest_record(&saved_quests), "the quest record after the restart");
            alpha.assert_no_jumps("rejoin");
            leave(&mut alpha);
            stop(server, "character rejoin");
            break;
        }

        let mut beta = Seat::new(BETA.name, ready_saved_character(address, false, false, BETA));
        send_join_act(&mut beta.wire);
        until_ready(&mut [&mut alpha, &mut beta]);
        let beta_guid = beta.guid.expect("the own 0x59");
        assert_ne!(alpha_guid, beta_guid);
        // Alpha occupies the spawn marker (collision bit 0x1000).
        assert!(beta.position().is_some_and(near_town_start) && beta.position() != alpha.position(), "{}", beta.summary());
        // Entering state 4 sends the new player's 0x5B to the seated client.
        exchange(&mut [&mut alpha, &mut beta]);
        assert!(alpha.joined.contains_key(&beta_guid), "{}", alpha.summary());
        assert!(beta.joined.contains_key(&beta_guid), "{}", beta.summary());
        assert_same_flush_membership(&alpha, &beta, beta_guid);
        // Placement sets the room before the first update, so joining causes no
        // level change and sends no NPC introductions (0x91).
        assert!(alpha.npc_intros.is_empty(), "no 0x91 at the join: {:02x?}", alpha.npc_intros);
        assert!(beta.npc_intros.is_empty(), "no 0x91 at the join: {:02x?}", beta.npc_intros);
        let intros_before_walk = alpha.npc_intros.len();

        run_route(&mut alpha, &mut beta);
        assert_eq!(alpha.npc_intros.len(), intros_before_walk, "leaving the town sends no 0x91");
        for seat in [&alpha, &beta] {
            assert!(seat.areas.contains(&2), "the run reveals Blood Moor rooms: {}", seat.summary());
            assert!(!seat.dead(), "{}", seat.summary());
        }
        // On the live seed the moor rooms in view of the route's end hold no monsters (see
        // `MOOR_WALK`); the fight of `realm_live_world_plays_two_characters_through_the_blood_moor_across_a_restart`
        // meets the population.
        assert!(alpha.others_created.contains(&beta_guid), "{}", alpha.summary());
        assert!(beta.others_moved.contains(&alpha_guid), "{}", beta.summary());
        alpha.assert_no_jumps("walk");
        beta.assert_no_jumps("walk");

        portal_round_trip(&mut alpha, &mut beta);
        alpha.assert_no_jumps("portal");
        beta.assert_no_jumps("portal");
        belt_town_portal(&mut alpha, &mut beta);
        alpha.assert_no_jumps("belt portal");
        beta.assert_no_jumps("belt portal");

        leave(&mut beta);
        leave(&mut alpha);
        stop(server, "character walk");

        let written = fs::read(&alpha_path).unwrap();
        assert_ne!(written, alpha_save, "the departure rewrote the save in place");
        saved_quests = saved_quest_record(&written);
        assert_eq!(Some(&saved_quests), alpha.quest_records.last(), "the live quest record saved");
        let (_, items) = saved_state(&written, &tables);
        assert_eq!(items.iter().map(|(code, _)| *code).collect::<Vec<_>>(), [*b"hp1 "]);
    }
}
