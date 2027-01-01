//! Player event 11 polls allied life and automap positions for the paired owners. Schedule the
//! first poll 250 frames after placement and repeat every 30 frames. Neither owner has pets to
//! report.

use std::{collections::BTreeMap, sync::Arc};

use crate::{
    item::{
        drop::quality,
        equip::{Wearer, body, check_equip_requirements},
        generate::{self, Item, flag, mode},
        ground::{Loot, LootData},
        pickup::PAGE_INVENTORY,
        runeword, socket,
        statlist::{Env, UnitRef, key, unit_type},
        stats::{charstats_env, player_graph, usable},
        tables::{ItemTables, Property, SKILLS_MEMBER, i16_at, item_type},
    },
    monster::live::{combat, stat},
    unit_timers::{TimerFamily, UnitTimer, mixed::UnitTimerQueue},
};
use d2_gs::d2gs::Position;
use d2_items::item_codec::{F_COMPACT, F_RUNEWORD, F_SOCKETED, MODE_EQUIP, MODE_SOCKETED, Quality};

use super::{
    CharacterSlot, CharacterValidation, CountedCharacterSections, DataSource, Peer, PeerReply,
    SavedPlayerItems, SavedStatSchema, ServerMessage, UnplacedPlayer, s2c,
};

const EVENT: u8 = 11;
const FIRST_DELAY: u32 = 250;
const PERIOD: u32 = 30;
// Send the automap position above this collision distance.
pub(crate) const AUTOMAP_DISTANCE: i32 = 0x32;
// Player width in subtiles.
const PLAYER_SIZE: i32 = 2;

/// One placed owner as the event callback reads it.
#[derive(Clone, Copy)]
pub(super) struct AutomapSubject {
    pub(super) peer: Peer,
    pub(super) unit_id: u32,
    pub(super) party_id: Option<u16>,
    /// Current life percentage, if known at admission.
    pub(super) life_percent: Option<i32>,
    pub(super) area: u16,
    pub(super) position: Position,
}

// A new cache entry has no level, forcing an update on the first check.
#[derive(Clone, Copy, Debug)]
struct PartyData {
    unit_id: u32,
    life_percent: i32,
    area: u16,
    skipped: u32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PartyLifeCache(Vec<PartyData>);

#[derive(Default)]
pub(super) struct PartyAutomap {
    item_data: Option<Arc<LootData>>,
    life_neutral_skills: Vec<bool>,
    timers: UnitTimerQueue<usize, ()>,
    // Seats placed since the last frame. Arm the poll from the placement frame or the supplied
    // ingress frame.
    placed: [Option<Option<u32>>; 2],
    // Seats whose event ran on this frame, for the frame's observation.
    fired: Option<(u32, [bool; 2])>,
    // Each recipient's own list, kept for the life of its player data.
    caches: [PartyLifeCache; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LifeSource {
    Saved,
    Equipment,
    Unknown,
}

// Static life modifiers and ordinary combat, resistance, resource and speed
// bonuses. Leave skill grants, auras, regeneration and timed effects unresolved.
fn static_modifier(id: u32) -> bool {
    const MAX_HP_PERCENT: u32 = 76;
    const HP_PER_LEVEL: u32 = 216;
    matches!(
        id,
        stat::VITALITY | stat::MAXHP | MAX_HP_PERCENT | HP_PER_LEVEL
            | stat::ENERGY | combat::cstat::MAXMANA | combat::cstat::MAXSTAMINA
            | 16..=28 | 31..=46 | 48..=66 | 75 | 77..=81
            | 89 | 93 | 96 | 99 | 102 | 105 | 214..=215 | 224..=225
    )
}

// An increase cannot disable gear that already meets its requirements without
// any bonuses. Check every equipped item and carried charm against the base stats.
fn attribute_increase(id: u32, value: i64) -> bool {
    matches!(id, stat::STRENGTH | stat::DEXTERITY) && value > 0
}

fn life_source(items: &SavedPlayerItems) -> LifeSource {
    let mut source = LifeSource::Saved;
    for record in &items.records {
        let item = &record.item;
        if record.parent.is_some() != (item.mode == MODE_SOCKETED)
            || (record.parent.is_some() && item.flags & (F_SOCKETED | F_RUNEWORD) != 0)
        {
            return LifeSource::Unknown;
        }
        if record.parent.is_some() || item.flags & F_SOCKETED != 0 {
            source = LifeSource::Equipment;
        }
        let Some(ext) = &item.ext else {
            if item.flags & F_COMPACT == 0 || item.flags & (F_SOCKETED | F_RUNEWORD) != 0 {
                return LifeSource::Unknown;
            }
            continue;
        };
        if ext.n_socketed > ext.sockets.unwrap_or(0)
            || (item.flags & F_RUNEWORD != 0 && ext.n_socketed == 0)
            || matches!(ext.quality, Quality::Other(_))
            || ext.lists.iter().flatten().any(|s| {
                s.param != 0
                    || !(static_modifier(s.id)
                        || (item.mode == MODE_EQUIP && attribute_increase(s.id, s.value)))
            })
        {
            return LifeSource::Unknown;
        }
        if !matches!(ext.quality, Quality::Normal(_)) || !ext.lists.iter().all(Vec::is_empty) {
            source = LifeSource::Equipment;
        }
    }
    source
}

// The private inventory has its own seeds. Only use table properties whose
// values are fixed and whose functions write ordinary layer-zero stats.
fn fixed_property(tables: &ItemTables, prop: Property) -> bool {
    let Some(row) = tables.affix.properties.get(prop.code as usize) else { return false };
    prop.min == prop.max
        && row.func(0) != 0
        && (0..7).take_while(|&k| row.func(k) != 0).all(|k| {
            let id = u32::from(row.stat(k));
            matches!(row.func(k), 1..=4 | 8)
                && (static_modifier(id) || attribute_increase(id, i64::from(prop.min)))
                && (id as usize) < tables.stat_costs.len()
        })
}

fn verified_sockets(tables: &ItemTables, parent: &Item) -> bool {
    if parent.flags & flag::SOCKETED == 0 {
        return parent.socketed.is_empty() && parent.flags & flag::RUNEWORD == 0;
    }
    let Some(row) = tables.item(parent.class_id) else { return false };
    let count = parent.stat(generate::stat::ITEM_NUMSOCKETS);
    let area = i32::from(row.inv_width()) * i32::from(row.inv_height());
    if !row.has_inv()
        || !(1..=area.min(6)).contains(&count)
        || (!parent.socketed.is_empty() && parent.flags & flag::IDENTIFIED == 0)
        || count > i32::from(generate::max_sock_count(tables, parent))
        || parent.socketed.len() > count as usize
    {
        return false;
    }
    // Completing a recipe without a saved list may roll new properties on load.
    // Neither the private seed nor the paired snapshot can establish that roll.
    if let Some(recipe) = runeword::calculate_runeword(tables, parent) {
        if parent.flags & flag::RUNEWORD == 0
            || recipe.string_id == 0
            || recipe.string_id != parent.prefixes[0]
            || !parent.mods.iter().any(|m| m.state == runeword::STATE_RUNEWORD && !m.stats.is_empty())
        {
            return false;
        }
    } else if parent.flags & flag::RUNEWORD != 0 {
        return false;
    }
    parent.socketed.iter().all(|child| {
        if !socket::is_socketable(tables, child) || child.flags & flag::IDENTIFIED == 0 {
            return false;
        }
        if !tables.is_a(child.class_id, item_type::GEM) && !tables.is_rune(child.class_id) {
            return child.flags & flag::COMPACT == 0 && child.quality != quality::SET
                && !child.mods.is_empty();
        }
        let Some(gem) = tables.gem_offsets.get(&child.class_id).and_then(|&i| tables.gems.get(i))
        else { return false };
        let kind = row.gem_apply_type();
        if child.version == 0 || child.flags & flag::COMPACT == 0 || kind > 2 || child.mods.is_empty() {
            return false;
        }
        let block = 0x30 * (1 + usize::from(kind));
        (0..3).map(|i| Property::at(gem, block + 16 * i))
            .take_while(|prop| prop.code >= 0)
            .all(|prop| fixed_property(tables, prop))
    })
}

// Validate the properties the graph will roll for the distinct equipped pieces.
// The pieces' individual bonus lists were already decoded from the save.
fn verified_sets(tables: &ItemTables, items: &[Item]) -> bool {
    let mut masks = BTreeMap::<usize, u32>::new();
    for item in items.iter().filter(|item| item.quality == quality::SET) {
        let Some(piece) = tables.sets.get(item.file_index as usize) else { return false };
        let set = i16_at(&piece.row, 0x2C) as usize;
        let index = i32::from(i16_at(&piece.row, 0x2E));
        let Some(def) = tables.set_defs.get(set) else { return false };
        if item.version == 0
            || piece.code != item.code
            || !(0..def.items_count).contains(&index)
            || !(1..=6).contains(&def.items_count)
            || piece.row[0x87] > 2
        {
            return false;
        }
        if item.mode == mode::EQUIPMENT {
            if matches!(item.body_loc, body::SWAP_RIGHT | body::SWAP_LEFT) {
                return false;
            }
            *masks.entry(set).or_default() |= 1 << index;
        }
    }
    masks.into_iter().all(|(set, mask)| {
        let def = &tables.set_defs[set];
        let count = mask.count_ones() as usize;
        let partial = 2 * count.min(def.items_count as usize - 1).saturating_sub(1);
        let full = count == def.items_count as usize;
        def.partial.iter().take(partial).filter(|p| p.code >= 0)
            .chain(def.full.iter().take_while(|p| full && p.code >= 0))
            .all(|&p| fixed_property(tables, p))
    })
}

fn verified_equipment(tables: &ItemTables, items: &[Item], wearer: &Wearer) -> bool {
    items.iter().all(|item| {
        if !verified_sockets(tables, item) {
            return false;
        }
        let charm = item.mode == mode::CONTAINER && item.page == PAGE_INVENTORY
            && tables.is_charm(item.class_id);
        if item.mode != mode::EQUIPMENT && !charm {
            return true;
        }
        if !usable(item) || !check_equip_requirements(tables, item, &item.socketed, wearer, false) {
            return false;
        }
        let Some(kind) = tables.item_type_row(item.item_type) else { return false };
        let quiver = i32::from(kind.quiver());
        let other = if item.body_loc == body::RIGHT_ARM { body::LEFT_ARM } else { body::RIGHT_ARM };
        quiver == 0 || items.iter().any(|paired| {
            paired.mode == mode::EQUIPMENT && paired.body_loc == other && tables.is_a(paired.class_id, quiver)
        })
    }) && verified_sets(tables, items)
}

/// Project static item bonuses on a private inventory. This must not spend any of the
/// paired game's item IDs, draw from its seed stream or queue inventory updates.
fn equipped_life_percent(
    data: &Arc<LootData>,
    items: &SavedPlayerItems,
    saved_list: &[u8],
    wearer: Wearer,
    guid: u32,
    base: &BTreeMap<u32, i32>,
) -> Option<i32> {
    let tables = &data.tables;
    let saved_stats = items.records.iter()
        .filter_map(|record| record.item.ext.as_ref())
        .flat_map(|ext| ext.lists.iter().flatten());
    for stat in saved_stats {
        tables.stat_costs.get(stat.id as usize)?;
    }
    let records: Vec<_> = items.records.iter().map(|record| record.item.clone()).collect();
    let mut loot = Loot::new(Arc::clone(data), 1);
    let inventory = loot.inventory(0);
    inventory.class_id = Some(wearer.class_id);
    inventory.expansion = wearer.expansion;
    let restored = loot.restore_carried(0, &records, 0);
    loot.end_frame();
    // The normal load may silently discard records that don't fit. Don't infer a bonus
    // from a partial restore, even when every surviving record round-trips.
    if restored.iter().map(|root| 1 + root.socketed.len()).sum::<usize>() != records.len()
        || restored.iter().any(|root| {
            items.records[root.record].parent.is_some()
                || root.socketed.iter().any(|&i| items.records[i].parent != Some(root.record))
        })
        || !loot.unported.is_empty()
        || !loot.restored_items_match(0, &restored, &records, saved_list)
    {
        return None;
    }
    let inventory = loot.inventory(0);
    if inventory.items.len() != restored.len()
        || !verified_equipment(tables, &inventory.items, &wearer)
    {
        return None;
    }
    let player = UnitRef { kind: unit_type::PLAYER, guid, class_id: wearer.class_id };
    let env = Env { charstats: charstats_env(&data.charstats), time: None, ..Env::default() };
    env.charstats.get(usize::try_from(wearer.class_id).ok()?)?;
    tables.stat_costs.get(stat::LEVEL as usize)?;
    let (graph, root) = player_graph(
        tables, &inventory.items, inventory.primary_weapon, &wearer, player, base, env,
    );
    let costs = &tables.stat_costs;
    let bonus = graph.bonuses(costs, root);
    // Loading restores current life after equipment. Truncate each Q8 value separately.
    let current = graph.base_stat(costs, root, stat::HITPOINTS, 0) >> 8;
    let bonus_q8 = bonus.get(&key(stat::MAXHP, 0)).copied().unwrap_or(0);
    let max = graph.base_stat(costs, root, stat::MAXHP, 0).wrapping_add(bonus_q8) >> 8;
    Some(if max == 0 { 0 } else { current.wrapping_mul(100) / max })
}

// A passive's formula can only write the listed targets. Its magnitude is
// irrelevant when every target is an unrelated stat with no outgoing operation.
fn life_neutral_skill(data: &LootData, skill: &combat::SkillRow) -> bool {
    if skill.aura() {
        return false;
    }
    if !skill.passive() {
        return matches!(skill.passivestate, -1 | 0);
    }
    if !(1..data.states_count).contains(&skill.passivestate) || skill.passivestat[0] < 0 {
        return false;
    }
    skill.passivestat.iter().take_while(|&&id| id >= 0).all(|&id| {
        matches!(id, 19 | 27 | 28 | 31 | 36..=46 | 96 | 329..=349 | 357..=358)
            && data.tables.stat_costs.get(id as usize).is_some_and(|cost| cost.op == 0)
    })
}

fn plain_skills(slot: &CharacterSlot, skills: &[s2c::SkillLevel]) -> bool {
    // Text-only skill catalogs lack passive flags. Basic attack has no passive.
    skills.iter().all(|skill| skill.skill == super::ATTACK)
        || slot.bootstrap.held_skills_are_plain(skills)
}

impl PartyAutomap {
    /// Only pairs with modifiers or possible passives need compiled item tables. Missing tables
    /// leave that player's life unknown without refusing admission.
    pub(super) fn prepare_items(
        &mut self,
        archives: &mut DataSource,
        slots: &[CharacterSlot; 2],
        validation: &CharacterValidation,
    ) {
        let mut equipment = false;
        let mut check_skills = false;
        for slot in slots {
            let Ok(load) = slot.validate_load(validation, super::NORMAL_DIFFICULTY, None, true)
            else { continue };
            let Some(items) = load.items else { continue };
            equipment |= life_source(&items) == LifeSource::Equipment;
            check_skills |= !items.records.is_empty()
                && !plain_skills(slot, &slot.bootstrap.base_skill_levels(load.sections.skill_ranks));
        }
        if !equipment && !check_skills {
            return;
        }
        let Ok(data) = LootData::load(archives) else { return };
        if check_skills
            && let Ok(Some(member)) = archives.read_gameplay(SKILLS_MEMBER)
            && let Ok(rows) = combat::tables::skill_rows(&member.bytes, &data.tables)
        {
            self.life_neutral_skills = rows.iter().map(|row| life_neutral_skill(&data, row)).collect();
        }
        self.item_data = Some(Arc::new(data));
    }

    pub(super) fn admission_life(
        &self,
        slot: &CharacterSlot,
        player: &UnplacedPlayer,
        schema: &SavedStatSchema,
        sections: &CountedCharacterSections<'_>,
        items: &SavedPlayerItems,
    ) -> Option<i32> {
        if !items.records.is_empty() {
            let neutral = plain_skills(slot, &player.base_skills)
                || player.base_skills.iter().all(|skill| {
                    skill.level > 0
                        && self.life_neutral_skills.get(usize::from(skill.skill)) == Some(&true)
                });
            if slot.save.status & super::DEAD_STATUS != 0 || !neutral {
                return None;
            }
        }
        match life_source(items) {
            LifeSource::Saved => return schema.life_percent(&sections.stats),
            LifeSource::Unknown => return None,
            LifeSource::Equipment => {}
        }
        schema.saved_vitals(&sections.stats)?;
        let data = self.item_data.as_ref()?;
        if slot.save.bytes[0x10] & 1 != 0 {
            // The paired owner does not replay a weapon switch.
            return None;
        }
        let stats = schema.inspect(&slot.save.bytes).ok()?;
        let base: BTreeMap<_, _> = stats
            .base_entries()
            .filter(|entry| entry.layer == 0)
            .map(|entry| (entry.id, entry.value))
            .collect();
        let wearer = Wearer {
            class_id: i32::from(slot.save.class_id),
            level: *base.get(&stat::LEVEL)?,
            strength: *base.get(&stat::STRENGTH)?,
            dexterity: *base.get(&stat::DEXTERITY)?,
            weapon_req_percent: 0,
            expansion: slot.save.is_expansion(),
        };
        let saved_list = slot.save.bytes.get(items.inventory.clone())?;
        equipped_life_percent(data, items, saved_list, wearer, player.unit_id.get(), &base)
    }

    /// Record placement of this seat's new player.
    pub(super) fn place(&mut self, seat: usize) {
        self.placed[seat] = Some(None);
    }

    /// Record placement during ingress at `game_frame`.
    pub(super) fn place_at(&mut self, seat: usize, game_frame: u32) {
        self.placed[seat] = Some(Some(game_frame));
    }

    /// The departed player's timers and party data go with its unit.
    pub(super) fn retire(&mut self, seat: usize) {
        self.timers.cancel(TimerFamily::Player, &seat, EVENT, 0);
        self.placed[seat] = None;
        self.caches[seat] = PartyLifeCache::default();
        if let Some((_, fired)) = &mut self.fired {
            fired[seat] = false;
        }
    }

    /// Arm new placements and run due events. Each run rearms its own chain.
    pub(super) fn advance(&mut self, frame: u32) -> std::io::Result<()> {
        let now = frame as i32;
        for seat in 0..2 {
            if let Some(base) = self.placed[seat].take() {
                let due = base.unwrap_or(frame).wrapping_add(FIRST_DELAY);
                self.timers
                    .schedule(now, due as i32, timer(seat))
                    .map_err(timer_error)?;
            }
        }
        let mut fired = [false; 2];
        let mut failure = None;
        self.timers
            .dispatch(now, |edits, due| {
                if due.kind != EVENT {
                    return;
                }
                fired[due.unit] = true;
                if let Err(error) =
                    edits.schedule(frame.wrapping_add(PERIOD) as i32, timer(due.unit))
                {
                    failure.get_or_insert(error);
                }
            })
            .map_err(timer_error)?;
        if let Some(error) = failure {
            return Err(timer_error(error));
        }
        self.fired = Some((frame, fired));
        Ok(())
    }

    /// Queue this frame's party records for each recipient whose event ran.
    pub(super) fn observe(
        &mut self,
        frame: u32,
        subjects: [Option<AutomapSubject>; 2],
        remaining: [usize; 2],
    ) -> Vec<PeerReply> {
        let fired = match self.fired.take() {
            Some((label, fired)) if label == frame => fired,
            _ => return Vec::new(),
        };
        let mut replies = Vec::new();
        for seat in 0..2 {
            let (true, Some(recipient), Some(ally)) = (fired[seat], subjects[seat], subjects[1 - seat])
            else {
                continue;
            };
            // Skip players without a party.
            let Some(party_id) = recipient.party_id else {
                continue;
            };
            let mut budget = remaining[seat];
            if budget == 0 {
                continue;
            }
            let shares_party = ally.party_id == Some(party_id);
            if shares_party
                && let Some(life_percent) = ally.life_percent
                && self.life_changed(seat, ally.unit_id, life_percent, ally.area)
            {
                replies.push(PeerReply {
                    to: recipient.peer.connection,
                    message: ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
                        is_player: 1,
                        life_percent: life_percent.min(0xffff) as u16,
                        unit_id: ally.unit_id as i32,
                        area: ally.area,
                    }),
                });
                budget -= 1;
            }
            if shares_party
                && budget != 0
                && collision_distance(recipient.position, ally.position) > AUTOMAP_DISTANCE
            {
                replies.push(PeerReply {
                    to: recipient.peer.connection,
                    message: ServerMessage::PartyAutomap(s2c::PartyAutomap {
                        unit_id: ally.unit_id,
                        x: u32::from(ally.position.x),
                        y: u32::from(ally.position.y),
                    }),
                });
            }
        }
        replies
    }

    // Check the life cache only after confirming shared membership.
    fn life_changed(&mut self, seat: usize, unit_id: u32, life_percent: i32, area: u16) -> bool {
        self.caches[seat].life_changed(unit_id, life_percent, area)
    }
}

impl PartyLifeCache {
    pub(crate) fn life_changed(&mut self, unit_id: u32, life_percent: i32, area: u16) -> bool {
        let cache = &mut self.0;
        let index = match cache.iter().position(|data| data.unit_id == unit_id) {
            Some(index) => index,
            None => {
                cache.push(PartyData {
                    unit_id,
                    life_percent: 0,
                    area: 0,
                    skipped: 0,
                });
                cache.len() - 1
            }
        };
        let data = &mut cache[index];
        if data.area != area {
            data.life_percent = life_percent;
            data.area = area;
            return true;
        }
        let delta = life_percent.wrapping_sub(data.life_percent);
        if delta == 0 {
            return false;
        }
        data.skipped += 1;
        if delta.unsigned_abs() > 8 || data.skipped > 6 {
            data.skipped = 0;
            data.life_percent = life_percent;
            return true;
        }
        false
    }
}

fn timer(seat: usize) -> UnitTimer<usize, Option<()>> {
    UnitTimer {
        family: TimerFamily::Player,
        unit: seat,
        kind: EVENT,
        arg1: 0,
        arg2: 0,
        callback: None,
    }
}

fn timer_error(error: impl std::fmt::Debug) -> std::io::Error {
    std::io::Error::other(format!("party automap event: {error:?}"))
}

/// Collision distance between the two players.
fn collision_distance(from: Position, to: Position) -> i32 {
    let gap = |a: u16, b: u16| (i32::from(a.abs_diff(b)) - PLAYER_SIZE).max(0);
    let dx = gap(from.x, to.x);
    let dy = gap(from.y, to.y);
    let sum = if dx <= dy { dx + dy * 2 } else { dy + dx * 2 };
    sum / 2
}

#[cfg(test)]
mod tests {
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    use super::*;

    const PEERS: [Peer; 2] = [
        Peer {
            identity: PeerIdentity(1),
            connection: ConnectionId(41),
        },
        Peer {
            identity: PeerIdentity(2),
            connection: ConnectionId(79),
        },
    ];

    fn subject(seat: usize, party: Option<u16>, life: i32, area: u16, x: u16) -> AutomapSubject {
        AutomapSubject {
            peer: PEERS[seat],
            unit_id: seat as u32 + 1,
            party_id: party,
            life_percent: Some(life),
            area,
            position: Position { x, y: 117 },
        }
    }

    fn run(
        automap: &mut PartyAutomap,
        frame: u32,
        subjects: [Option<AutomapSubject>; 2],
    ) -> Vec<(u64, Vec<u8>)> {
        automap.advance(frame).unwrap();
        automap
            .observe(frame, subjects, [8; 2])
            .into_iter()
            .map(|reply| (reply.to.0, reply.message.encode()))
            .collect()
    }

    fn life(to: usize, unit: u8, life: u16, area: u16) -> (u64, Vec<u8>) {
        let mut wire = vec![0x7f, 1];
        wire.extend_from_slice(&life.to_le_bytes());
        wire.extend_from_slice(&[unit, 0, 0, 0]);
        wire.extend_from_slice(&area.to_le_bytes());
        (PEERS[to].connection.0, wire)
    }

    #[test]
    fn passive_targets_must_be_known_and_independent_of_life_and_requirements() {
        use crate::item::{statlist::build_stat_costs, tables::ITEMSTATCOST_STRIDE};

        let mut data = LootData::new(ItemTables::synthetic(vec![], vec![], vec![]));
        data.states_count = 2;
        data.tables.stat_costs = build_stat_costs(&vec![vec![0; ITEMSTATCOST_STRIDE]; 32]);
        let mut row = combat::SkillRow {
            flags: 0x10,
            passivestate: 1,
            passivestat: std::array::from_fn(|k| [stat::TOHIT as i32].get(k).copied().unwrap_or(-1)),
            ..Default::default()
        };
        assert!(life_neutral_skill(&data, &row));
        for id in [stat::VITALITY, stat::MAXHP, stat::STRENGTH, stat::DEXTERITY, 337] {
            row.passivestat[1] = id as i32;
            assert!(!life_neutral_skill(&data, &row));
        }
        row.passivestat[1] = -1;
        data.tables.stat_costs[stat::TOHIT as usize].op = 1;
        assert!(!life_neutral_skill(&data, &row));
    }

    fn installed() -> Arc<LootData> {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
        let mut archives = DataSource::open_legacy(&root, true).unwrap();
        Arc::new(LootData::load(&mut archives).unwrap())
    }

    fn project(data: &Arc<LootData>, items: &[&Item], level: i32) -> Option<i32> {
        use crate::item::serialize::serialize_item_save;
        use d2_save::item_save::read_validated_player_items;

        let wearer = Wearer { class_id: 0, level, strength: 45, dexterity: 40, weapon_req_percent: 0, expansion: true };
        let base = BTreeMap::from([
            (stat::LEVEL, level), (stat::STRENGTH, wearer.strength), (stat::DEXTERITY, wearer.dexterity),
            (stat::HITPOINTS, 30 << 8), (stat::MAXHP, 40 << 8),
        ]);
        let mut list = b"JM".to_vec();
        list.extend_from_slice(&(items.len() as u16).to_le_bytes());
        for item in items {
            list.extend(serialize_item_save(&data.tables, item).unwrap());
        }
        list.extend_from_slice(b"JM\0\0");
        let saved = read_validated_player_items(&list, 0, data.item_save.as_ref().unwrap()).unwrap();
        if life_source(&saved) != LifeSource::Equipment {
            return None;
        }
        equipped_life_percent(data, &saved, &list[saved.inventory.clone()], wearer, 1, &base)
    }

    fn item(loot: &mut Loot, code: [u8; 4], body_loc: u8) -> Item {
        let mut map = crate::path::CollisionMap::default();
        let guid = loot.place(&mut map, code, (100, 100), 1, true, None).unwrap();
        let index = loot.find(guid).unwrap();
        let mut item = loot.take_from_ground(&mut map, index);
        item.mode = if body_loc == 0 { mode::SOCKETED } else { mode::EQUIPMENT };
        item.body_loc = body_loc;
        item.page = generate::PAGE_NONE;
        item.pos = (0, 0);
        item.flags = flag::IDENTIFIED;
        item.quality = quality::NORMAL;
        item.mods.clear();
        item
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn equipped_life_bonus_requires_a_complete_restore_and_an_active_item() {
        use crate::item::affix::ModList;

        let data = installed();
        let mut loot = Loot::new(Arc::clone(&data), 1);
        let mut cap = item(&mut loot, *b"cap ", 1);
        let mut bonus = ModList { flags: 0x40, ..Default::default() };
        bonus.add(stat::MAXHP, 0, 10 << 8);
        cap.mods = vec![bonus];
        let project = |items: &[&Item]| project(&data, items, 20);
        assert_eq!(project(&[&cap]), Some(60)); // 30 of 50
        // The second cap cannot occupy the same body slot.
        assert_eq!(project(&[&cap, &cap]), None);
        cap.mode = mode::CONTAINER;
        cap.body_loc = 0;
        cap.page = PAGE_INVENTORY;
        assert_eq!(project(&[&cap]), Some(75)); // 30 of 40
        cap.mods[0].add(stat::STRENGTH, 0, 5);
        assert_eq!(project(&[&cap]), None);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn equipped_set_life_counts_distinct_worn_pieces() {
        let data = installed();
        let mut loot = Loot::new(Arc::clone(&data), 1);
        let mut piece = |name: &[u8], loc| {
            let index = data.tables.sets.iter().position(|row| row.name == name).unwrap();
            let mut piece = item(&mut loot, data.tables.sets[index].code.to_le_bytes(), loc);
            piece.quality = quality::SET;
            piece.file_index = index as i32;
            piece
        };
        let furs = piece(b"Arctic Furs", 3);
        let mut belt = piece(b"Arctic Binding", 8);
        let mitts = piece(b"Arctic Mitts", 10);
        assert_eq!(project(&data, &[&furs], 20), Some(75));
        // With individual modifiers cleared, two pieces add only strength.
        // The third piece grants 50 life once for the set.
        assert_eq!(project(&data, &[&furs, &belt], 20), Some(75));
        assert_eq!(project(&data, &[&furs, &belt, &mitts], 20), Some(33));
        belt.mode = mode::CONTAINER;
        belt.body_loc = 0;
        belt.page = PAGE_INVENTORY;
        assert_eq!(project(&data, &[&furs, &belt, &mitts], 20), Some(75));
        belt.file_index = -1;
        assert_eq!(project(&data, &[&furs, &belt], 20), None);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn equipped_sockets_require_valid_fillers_and_preserve_saved_runeword_stats() {
        let mut data = installed();
        let mut loot = Loot::new(Arc::clone(&data), 1);
        let mut armor = item(&mut loot, *b"qui ", 3);
        generate::set_socket_count(&data.tables, &mut armor, 2);
        armor.socketed.push(item(&mut loot, *b"gcr ", 0));
        assert_eq!(project(&data, &[&armor], 20), Some(60)); // chipped ruby, +10 life
        armor.socketed[0].mode = mode::CONTAINER;
        assert_eq!(project(&data, &[&armor], 20), None);
        armor.socketed = vec![item(&mut loot, *b"r07 ", 0), item(&mut loot, *b"r05 ", 0)];
        assert_eq!(project(&data, &[&armor], 20), None); // recipe without a saved roll
        assert!(socket::roll_runeword(&data.tables, &mut armor));
        // Distinguish reading the saved list from rerolling the recipe on admission.
        let list = armor.mods.iter_mut().find(|m| m.state == runeword::STATE_RUNEWORD).unwrap();
        list.add(stat::MAXHP, 0, 20 << 8);
        assert_eq!(project(&data, &[&armor], 20), Some(50));
        assert_eq!(project(&data, &[&armor], 16), None); // Tal requires level 17.
        armor.socketed.reverse();
        assert_eq!(project(&data, &[&armor], 20), None);
        armor.socketed.reverse();
        drop(loot);
        let tal = armor.socketed[0].class_id;
        Arc::get_mut(&mut data).unwrap().tables.gem_offsets.remove(&tal);
        assert_eq!(project(&data, &[&armor], 20), None);
    }

    #[test]
    fn party_life_uses_the_low_word_with_an_upper_limit() {
        let mut automap = PartyAutomap::default();
        automap.place(0);
        automap.place(1);
        let pair = [Some(subject(0, Some(3), -2, 2, 10)), Some(subject(1, Some(3), 65536, 2, 11))];
        for frame in 0..250 {
            run(&mut automap, frame, pair);
        }
        assert_eq!(run(&mut automap, 250, pair), [life(0, 2, 65535, 2), life(1, 1, 65534, 2)]);
    }

    #[test]
    fn unknown_life_does_not_seed_the_cache_or_suppress_distant_positions() {
        let mut automap = PartyAutomap::default();
        automap.place(0);
        let mut ally = subject(1, Some(3), 0, 2, 63);
        ally.life_percent = None;
        let mut pair = [Some(subject(0, Some(3), 100, 2, 10)), Some(ally)];
        for frame in 0..250 {
            assert!(run(&mut automap, frame, pair).is_empty());
        }
        let position = (PEERS[0].connection.0, vec![0x90, 2, 0, 0, 0, 63, 0, 0, 0, 117, 0, 0, 0]);
        assert_eq!(run(&mut automap, 250, pair), [position.clone()]);
        pair[1].as_mut().unwrap().life_percent = Some(0);
        for frame in 251..280 {
            assert!(run(&mut automap, frame, pair).is_empty());
        }
        assert_eq!(run(&mut automap, 280, pair), [life(0, 2, 0, 2), position]);
    }

    #[test]
    fn placement_arms_at_250_and_each_run_rearms_at_30() {
        let mut automap = PartyAutomap::default();
        automap.place(0);
        let allied = [Some(subject(0, Some(3), 50, 2, 10)), Some(subject(1, Some(3), 50, 2, 12))];
        assert!(run(&mut automap, 100, allied).is_empty());
        automap.place(1);
        assert!(run(&mut automap, 101, allied).is_empty());
        for frame in 102..350 {
            assert!(run(&mut automap, frame, allied).is_empty(), "frame {frame}");
        }
        // Seat 0 first sees the ally's area. Seat 1 follows one frame later.
        assert_eq!(run(&mut automap, 350, allied), [life(0, 2, 50, 2)]);
        assert_eq!(run(&mut automap, 351, allied), [life(1, 1, 50, 2)]);
        // Unchanged life and area are quiet on the next poll.
        for frame in 352..=381 {
            assert!(run(&mut automap, frame, allied).is_empty(), "frame {frame}");
        }
    }

    #[test]
    fn life_gate_sends_area_changes_large_deltas_and_the_seventh_small_delta() {
        let mut automap = PartyAutomap::default();
        assert!(automap.life_changed(0, 2, 40, 2));
        assert!(!automap.life_changed(0, 2, 40, 2));
        assert!(automap.life_changed(0, 2, 49, 2));
        for _ in 0..6 {
            assert!(!automap.life_changed(0, 2, 45, 2));
        }
        assert!(automap.life_changed(0, 2, 45, 2));
        assert!(!automap.life_changed(0, 2, 45, 2));
        // The cached life follows only a sent value. A new level always sends.
        assert!(automap.life_changed(0, 2, 45, 3));
        // Each recipient keeps its own list.
        assert!(automap.life_changed(1, 1, 45, 3));
    }

    #[test]
    fn automap_position_needs_a_shared_party_and_collision_distance_above_fifty() {
        let mut automap = PartyAutomap::default();
        automap.place(0);
        automap.place(1);
        let far = [Some(subject(0, Some(3), 0, 2, 10)), Some(subject(1, Some(3), 0, 2, 63))];
        for frame in 0..250 {
            run(&mut automap, frame, far);
        }
        // dx 53 - 2 = 51: distance (0 + 102) / 2 = 51.
        let position = vec![0x90, 2, 0, 0, 0, 63, 0, 0, 0, 117, 0, 0, 0];
        let back: Vec<u8> = vec![0x90, 1, 0, 0, 0, 10, 0, 0, 0, 117, 0, 0, 0];
        assert_eq!(
            run(&mut automap, 250, far),
            [
                life(0, 2, 0, 2),
                (PEERS[0].connection.0, position.clone()),
                life(1, 1, 0, 2),
                (PEERS[1].connection.0, back.clone()),
            ]
        );
        for frame in 251..280 {
            run(&mut automap, frame, far);
        }
        // The position has no cache. A distance of exactly fifty is quiet.
        let edge = [Some(subject(0, Some(3), 0, 2, 10)), Some(subject(1, Some(3), 0, 2, 62))];
        assert!(run(&mut automap, 280, edge).is_empty());
        for frame in 281..310 {
            run(&mut automap, frame, far);
        }
        assert_eq!(
            run(&mut automap, 310, far),
            [
                (PEERS[0].connection.0, position.clone()),
                (PEERS[1].connection.0, back.clone()),
            ]
        );
        // Without a party the event only rearms.
        let solo = [Some(subject(0, None, 0, 2, 10)), Some(subject(1, None, 0, 2, 63))];
        for frame in 311..=340 {
            assert!(run(&mut automap, frame, solo).is_empty());
        }
        // The departed seat's chain is gone. The survivor keeps polling.
        automap.retire(1);
        let mut survivor = Vec::new();
        for frame in 341..=400 {
            survivor.extend(run(&mut automap, frame, far));
        }
        let to_survivor = (PEERS[0].connection.0, position);
        assert_eq!(survivor, [to_survivor.clone(), to_survivor]);
    }
}
