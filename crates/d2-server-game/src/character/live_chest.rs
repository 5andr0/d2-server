//! Resolve [`ObjectRequest::ChestDrops`] and [`ObjectRequest::SparklyChestDrops`] using the
//! object's seed. Select an act, difficulty and tier A, B or C for the chest treasure class. Count
//! living party members in the same level for no-drop rolls.
//!
//! Ordinary chests can retry for magic loot. Only the first item of each roll counts, with
//! qualities 4 through 9 qualifying. Class 0x18d uses a separate sequence selected by a roll
//! modulo 10000.

use crate::egress::frame::{Game, NO_PARTY};
use crate::{
    item::{
        drop::quality,
        ground::{DropGame, Killer, Loot, Victim},
    },
    monster::live::{State, combat::death_tail::act_of_level},
    world::{generated::World, object_ops::{ObjectRequest, operate}},
};

/// Level endpoints for each act's chest tiers, from Blood Moor to Catacombs Level 4, Rocky Waste
/// to Duriel's Lair, Spider Forest to Durance of Hate Level 3, Outer Steppes to Chaos Sanctuary,
/// and Harrogath to Uber Tristram.
const ACT_LEVELS: [[i32; 2]; 5] = [[2, 37], [41, 73], [76, 102], [104, 108], [109, 136]];
/// Difficulty suffixes and tier letters in chest treasure class names.
const DIFFICULTY_SUFFIX: [&str; 3] = ["", " (N)", " (H)"];
const CHEST_COLUMN: [&str; 3] = ["A", "B", "C"];
/// Packed item codes for `'gld '`, `'hp3 '` and `'mp3 '`.
const GOLD: u32 = 0x2064_6c67;
const HEALING_POTION: u32 = 0x2033_7068;
const MANA_POTION: u32 = 0x2033_706d;
/// Object unit type and item bonuses for gold and magic finds.
const UNIT_OBJECT: i32 = 2;
const ITEM_GOLDBONUS: u32 = 79;
const ITEM_MAGICBONUS: u32 = 80;

/// One operated object's drop inputs.
struct Chest<'w, 'a> {
    world: &'w mut World<'a>,
    /// Collision map for finding and reserving drop positions.
    map: &'w mut crate::path::CollisionMap,
    game: DropGame,
    victim: Victim,
    attacker: Option<Killer>,
    /// Chest treasure class for this level, if available.
    treasure: Option<(usize, i32)>,
    /// Index of the object whose seed drives the rolls.
    unit: Option<usize>,
}

impl Chest<'_, '_> {
    /// Return the first item created by a chest roll.
    fn roll(&mut self, loot: &mut Loot, quality: i32) -> Option<usize> {
        let (treasure, tier) = self.treasure?;
        let seed = &mut self.world.population.units[self.unit?].seed;
        loot.roll_object_drops(self.map, &self.game, &self.victim, self.attacker.as_ref(), seed, treasure, quality, tier).first().copied()
    }

    /// Test the first item for magic or better quality. An empty roll returns `None`.
    fn roll_magic(&mut self, loot: &mut Loot, quality: i32) -> Option<bool> {
        let item = self.roll(loot, quality)?;
        Some((4..=9).contains(&loot.items[item].item.quality))
    }

    /// Drop the specified item code without forcing a quality.
    fn spawn(&mut self, loot: &mut Loot, code: u32) {
        let Some(class) = loot.data.tables.class_from_code(code) else { return };
        let Some(unit) = self.unit else { return };
        let seed = &mut self.world.population.units[unit].seed;
        loot.spawn_object_drop(self.map, &self.game, &self.victim, seed, class, quality::INVALID);
    }

    /// Roll `count` times at the requested quality. If `retry_magic` is set and no roll qualified,
    /// try up to ten more times, stopping at the first magic or better result.
    fn chest_drops(&mut self, loot: &mut Loot, count: u32, quality: i32, retry_magic: bool) {
        let mut magic = 0;
        for _ in 0..count {
            if self.roll_magic(loot, quality) == Some(true) {
                magic += 1;
            }
        }
        if retry_magic && magic == 0 {
            for _ in 0..10 {
                if self.roll_magic(loot, quality) == Some(true) {
                    break;
                }
            }
        }
    }

    /// Select the class 0x18d drop sequence from a roll modulo 10000.
    fn sparkly_drops(&mut self, loot: &mut Loot, roll: u32) {
        // Carry the 0xc80 loop's drop count into the final section.
        let mut dropped = 0;
        let single = match roll {
            0..200 => Some(quality::UNIQUE),
            200..600 => Some(quality::SET),
            600..0x4b0 => Some(quality::RARE),
            _ => None,
        };
        if let Some(forced) = single {
            // A magic-or-better first roll ends it; else one more roll of the quality.
            match self.roll_magic(loot, forced) {
                Some(true) => return,
                Some(false) => {
                    if self.roll_magic(loot, forced) == Some(true) {
                        return;
                    }
                }
                None => {}
            }
        } else if roll < 0xc80 {
            let (mut magic, mut attempts) = (0, 0);
            loop {
                if let Some(is_magic) = self.roll_magic(loot, quality::MAGIC) {
                    magic += i32::from(is_magic);
                    dropped += 1;
                }
                if magic >= 3 {
                    break;
                }
                attempts += 1;
                if attempts >= 10 {
                    break;
                }
            }
            if dropped != 0 {
                return;
            }
        } else if roll < 0x1838 {
            // Count magic or better rolls toward the target and lesser drops against the gold
            // allowance.
            let (mut magic, mut failures, mut attempts) = (0, 0, 0);
            loop {
                match self.roll_magic(loot, quality::MAGIC) {
                    Some(true) => magic += 1,
                    Some(false) => failures += 1,
                    None => {}
                }
                if magic >= 2 {
                    break;
                }
                attempts += 1;
                if attempts >= 10 {
                    break;
                }
            }
            if failures == 0 {
                if self.roll(loot, quality::INVALID).is_some() {
                    failures = 1;
                }
            } else if failures >= 7 {
                return;
            }
            for _ in 0..7 - failures {
                self.spawn(loot, GOLD);
            }
            return;
        }
        let mut count = dropped;
        for _ in 0..10 {
            match self.roll_magic(loot, quality::MAGIC) {
                Some(true) => break,
                Some(false) => count += 1,
                None => {}
            }
        }
        for _ in count..4 {
            self.roll(loot, quality::INVALID);
        }
        for code in [GOLD; 5].into_iter().chain([HEALING_POTION; 2]).chain([MANA_POTION; 2]) {
            self.spawn(loot, code);
        }
    }
}

/// Derive the tier from the area's monster level within the act's range, then select the treasure
/// class by difficulty, act and tier.
fn chest_treasure(world: &World<'_>, loot: &Loot, level: i32, difficulty: u8, expansion: bool) -> Option<(usize, i32)> {
    let monster_level = |level: i32| world.population.monster_level_for_difficulty(level, difficulty, expansion);
    let act = act_of_level(level).clamp(0, 4) as usize;
    let level_monsters = monster_level(level);
    let first = monster_level(ACT_LEVELS[act][0]);
    let span = ((monster_level(ACT_LEVELS[act][1]) - first).abs() + 1) / 3;
    let tier = if level_monsters < span + first {
        0
    } else if level_monsters >= first + span * 2 {
        2
    } else {
        1
    };
    let difficulty = usize::from(difficulty.min(2));
    let name = format!("Act {}{} Chest {}", act + 1, DIFFICULTY_SUFFIX[difficulty], CHEST_COLUMN[tier as usize]);
    Some((loot.data.tcs.find(&name)?, tier))
}

/// Count living party members in the player's level, including the player. Without a room or
/// party, count only the player if alive. Use the same life check as
/// [`crate::item::pickup::Picker::alive`].
fn living_party_in_level(world: &World<'_>, st: &State, game: &Game, client: usize) -> i32 {
    let alive = |client: usize| {
        st.units.iter().find(|unit| unit.client == Some(client)).is_some_and(|unit| crate::monster::live::dead_state::unit_alive(st, unit.id))
    };
    let level = |client: usize| {
        game.clients
            .get(client)
            .and_then(|c| c.room)
            .and_then(|room| world.local_room(room as usize))
            .map(|room| world.rooms[room].level)
    };
    let Some(own) = game.clients.get(client) else { return 1 };
    let Some(own_level) = level(client).filter(|_| own.party_id != NO_PARTY) else {
        return i32::from(alive(client));
    };
    (0..game.clients.len())
        .filter(|&other| game.clients[other].party_id == own.party_id && game.clients[other].unit.is_some())
        .filter(|&other| level(other) == Some(own_level) && alive(other))
        .count() as i32
}

/// Process chest drops for the player who operated the object. Leave other requests pending for
/// their handlers.
pub(super) fn object_drops(world: &mut World<'_>, st: &mut State, game: &Game) {
    let (drops, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut world.object_requests)
        .into_iter()
        .partition(|request| matches!(request, ObjectRequest::ChestDrops { .. } | ObjectRequest::SparklyChestDrops { .. }));
    world.object_requests = rest;
    if drops.is_empty() {
        return;
    }
    let Some(mut loot) = st.loot.take() else { return };
    let (difficulty, expansion) = (st.rules.difficulty, st.rules.expansion);
    // Sample at drop time so departures, revivals, and /players changes before a delayed opening take effect.
    let players = st.effective_drop_players();
    for request in drops {
        let (ObjectRequest::ChestDrops { guid, client, .. } | ObjectRequest::SparklyChestDrops { guid, client, .. }) = request else { continue };
        let Some(object) = world.object(guid).cloned() else { continue };
        let level = world.rooms[object.room].level;
        // Clamp the area's monster level to at least one.
        let item_level = world.population.monster_level_for_difficulty(level, difficulty, expansion).max(1);
        let attacker = client.and_then(|client| st.units.iter().find(|unit| unit.client == Some(client))).map(|player| Killer {
            is_player: true,
            magic_find: player.stat(ITEM_MAGICBONUS),
            gold_bonus: player.stat(ITEM_GOLDBONUS),
            quest_record: None,
        });
        let unit = world.population.units.iter().position(|unit| unit.kind == UNIT_OBJECT && unit.guid as u32 == guid);
        let treasure = chest_treasure(world, &loot, level, difficulty, expansion);
        let party_in_level = client.map_or(1, |client| living_party_in_level(world, st, game, client)).min(players.max(1));
        let victim_room = Some(world.global_room(object.room) as u32);
        let closed_non_ladder = st.closed_non_ladder();
        let mut chest = Chest {
            world: &mut *world,
            map: &mut st.map,
            game: DropGame {
                expansion,
                difficulty,
                player_count: players,
                party_in_level,
                closed_non_ladder,
            },
            victim: Victim {
                class_id: object.class,
                level: item_level,
                pos: (object.position[0], object.position[1]),
                room: victim_room,
                monstats_flags: [0; 4],
                treasure: [[0; 4]; 3],
                tc_quest_id: 0,
                tc_quest_cp: 0,
                kind: crate::item::drop::VictimKind::Normal,
                playercount: None,
                object: true,
            },
            attacker,
            treasure,
            unit,
        };
        let first = loot.items.len();
        match request {
            // Translate unspecified quality from -1 in the world to 0 in item generation.
            ObjectRequest::ChestDrops { count, quality, retry_magic, .. } => chest.chest_drops(&mut loot, count, quality.max(0), retry_magic),
            ObjectRequest::SparklyChestDrops { roll, .. } => chest.sparkly_drops(&mut loot, roll),
            _ => {}
        }
        // These callbacks roll before linking the opening animation. The host
        // flushes that animation after draining the deferred drop request.
        if matches!(
            object.shape.operate,
            operate::OPEN_CONTAINER | operate::OPEN_SPARKLY_CHEST | operate::OPEN_CHEST_SPAWN_MONSTER
                | operate::OPEN_BOSS_CHEST | operate::OPEN_UNLOCKED_CHEST | operate::TIMED_DESTRUCTIBLE
        ) {
            loot.mark_treasure_since(first, crate::egress::frame::link_mark(game));
        }
    }
    st.loot = Some(loot);
}
