//! Authoritative server gameplay hook points built on [`d2_mod::define_hooks!`].
//!
//! All hooks stay on a single relaxed-atomic fast path (`d2_mod::has_global_hooks() == false`)
//! when no mods are enabled, preserving bit-identical 1.14d gameplay and paired replay behavior.
//! Both native Rust [`d2_mod::ModPlugin`] crates and sandboxed `wasmi` Wasm mods can register
//! callbacks on these hook IDs by name and compose cleanly over standard 1.14d wire packets.

use d2_mod::{
    DispatchReport, HookPoint, LifecycleFrameTick, LifecycleFrameTickPayload, LifecycleWorldEnter,
    LifecycleWorldEnterPayload, LifecycleWorldLeave, LifecycleWorldLeavePayload, define_hooks,
};
use serde::{Deserialize, Serialize};

/// Payload for `server.drop.roll`, dispatched at the start of a treasure-class drop roll.
///
/// Returning [`d2_mod::HookFlow::Cancel`] suppresses the drop completely without drawing seeds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerDropRollPayload {
    pub treasure_class: u32,
    pub difficulty: u8,
    pub expansion: bool,
    pub magic_find: i32,
    pub forced_quality: i32,
    pub max_items: i32,
    pub extra_picks: i32,
}

/// Payload for `server.combat.hit`, dispatched after defensive reduction and before life loss.
///
/// Returning [`d2_mod::HookFlow::Cancel`] negates the hit before life or leech are applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCombatHitPayload {
    pub attacker_guid: u32,
    pub attacker_kind: u8,
    pub victim_guid: u32,
    pub victim_kind: u8,
    pub victim_class: i32,
    pub phys: i32,
    pub fire: i32,
    pub light: i32,
    pub cold: i32,
    pub mag: i32,
    pub pois: i32,
    pub dmg_total: i32,
    pub hit_flags: u32,
}

/// Payload for `server.unit.killed`, dispatched when kill experience is awarded.
///
/// Mods may scale `base_experience` or return [`d2_mod::HookFlow::Cancel`] to suppress XP gain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerUnitKilledPayload {
    pub attacker_guid: u32,
    pub killer_guid: u32,
    pub victim_guid: u32,
    pub victim_class: i32,
    pub victim_level: i32,
    pub base_experience: i32,
}

/// Payload for `server.skill.cast`, dispatched when a unit starts casting a skill.
///
/// Mods may adjust `skill_level` or return [`d2_mod::HookFlow::Cancel`] to refuse the cast.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSkillCastPayload {
    pub caster_guid: u32,
    pub caster_kind: u8,
    pub skill_id: i32,
    pub skill_level: i32,
    #[serde(default)]
    pub caster_x: i32,
    #[serde(default)]
    pub caster_y: i32,
}

/// Payload for `server.cube.transmute`, dispatched after a Horadric Cube recipe matches and
/// before outputs are generated.
///
/// Returning [`d2_mod::HookFlow::Cancel`] refuses the transmute cleanly without consuming inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCubeTransmutePayload {
    pub player_class: u8,
    pub player_level: i32,
    pub difficulty: u8,
    pub recipe_index: usize,
    pub input_codes: Vec<String>,
}

define_hooks! {
    /// Inspect, modify, or cancel a treasure-class drop roll before item generation.
    pub struct ServerDropRoll => "server.drop.roll" : ServerDropRollPayload;
    /// Inspect, scale, or cancel resolved combat hit damage before life loss.
    pub struct ServerCombatHit => "server.combat.hit" : ServerCombatHitPayload;
    /// Inspect, scale experience, or cancel kill experience on monster death.
    pub struct ServerUnitKilled => "server.unit.killed" : ServerUnitKilledPayload;
    /// Inspect, adjust effective skill level, or cancel a skill cast start.
    pub struct ServerSkillCast => "server.skill.cast" : ServerSkillCastPayload;
    /// Inspect or cancel a matched Horadric Cube recipe transmute before outputs spawn.
    pub struct ServerCubeTransmute => "server.cube.transmute" : ServerCubeTransmutePayload;
}

/// Complete catalog of server-authoritative gameplay hook IDs exported by `d2-server`.
pub const SERVER_HOOK_IDS: &[&str] = HOOK_IDS;

fn log_errors(report: &DispatchReport) {
    for err in &report.errors {
        eprintln!(
            "mod hook error in {} ({}): {}",
            err.plugin_id, err.hook_id, err.message
        );
    }
}

#[inline]
pub(crate) fn dispatch_drop_roll(payload: &mut ServerDropRollPayload) -> Option<DispatchReport> {
    if !d2_mod::has_global_hooks() {
        return None;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(ServerDropRoll::ID) {
        return None;
    }
    let report = hooks.dispatch::<ServerDropRoll>(payload);
    log_errors(&report);
    Some(report)
}

#[inline]
pub(crate) fn dispatch_combat_hit(payload: &mut ServerCombatHitPayload) -> Option<DispatchReport> {
    if !d2_mod::has_global_hooks() {
        return None;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(ServerCombatHit::ID) {
        return None;
    }
    let report = hooks.dispatch::<ServerCombatHit>(payload);
    log_errors(&report);
    Some(report)
}

#[inline]
pub(crate) fn dispatch_unit_killed(payload: &mut ServerUnitKilledPayload) -> Option<DispatchReport> {
    if !d2_mod::has_global_hooks() {
        return None;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(ServerUnitKilled::ID) {
        return None;
    }
    let report = hooks.dispatch::<ServerUnitKilled>(payload);
    log_errors(&report);
    Some(report)
}

#[inline]
pub(crate) fn dispatch_skill_cast(payload: &mut ServerSkillCastPayload) -> Option<DispatchReport> {
    if !d2_mod::has_global_hooks() {
        return None;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(ServerSkillCast::ID) {
        return None;
    }
    let report = hooks.dispatch::<ServerSkillCast>(payload);
    log_errors(&report);
    Some(report)
}

#[inline]
pub(crate) fn dispatch_cube_transmute(
    payload: &mut ServerCubeTransmutePayload,
) -> Option<DispatchReport> {
    if !d2_mod::has_global_hooks() {
        return None;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(ServerCubeTransmute::ID) {
        return None;
    }
    let report = hooks.dispatch::<ServerCubeTransmute>(payload);
    log_errors(&report);
    Some(report)
}

#[inline]
pub(crate) fn dispatch_world_enter(area_id: u32, act: u8, difficulty: u8) {
    if !d2_mod::has_global_hooks() {
        return;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(LifecycleWorldEnter::ID) {
        return;
    }
    let mut payload = LifecycleWorldEnterPayload {
        area_id,
        act,
        difficulty,
    };
    let report = hooks.dispatch::<LifecycleWorldEnter>(&mut payload);
    log_errors(&report);
}

#[inline]
pub(crate) fn dispatch_world_leave(area_id: u32) {
    if !d2_mod::has_global_hooks() {
        return;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(LifecycleWorldLeave::ID) {
        return;
    }
    let mut payload = LifecycleWorldLeavePayload { area_id };
    let report = hooks.dispatch::<LifecycleWorldLeave>(&mut payload);
    log_errors(&report);
}

#[inline]
pub(crate) fn dispatch_frame_tick(frame_index: u64) {
    if !d2_mod::has_global_hooks() {
        return;
    }
    let hooks = d2_mod::global_hooks();
    if !hooks.has_hooks(LifecycleFrameTick::ID) {
        return;
    }
    let mut payload = LifecycleFrameTickPayload {
        frame_index,
        dt_seconds: crate::tick::FRAME_MILLIS as f32 / 1_000.0,
    };
    let report = hooks.dispatch::<LifecycleFrameTick>(&mut payload);
    log_errors(&report);
}

/// Host `.txt` / compiled `.bin` table adapter backing `d2_gs::mod_packets::ModPacketTables`
/// for live S2C `0x9C`/`0x9D`, `0xAC`, `0xA8`, and `0xAA` bitstream decoding and re-encoding.
pub(crate) struct ServerModPacketTables {
    loot: std::sync::Arc<crate::item::ground::LootData>,
    component_counts: std::collections::HashMap<u16, [u8; 16]>,
}

impl ServerModPacketTables {
    pub(crate) fn new(
        loot: std::sync::Arc<crate::item::ground::LootData>,
        component_counts: std::collections::HashMap<u16, [u8; 16]>,
    ) -> Self {
        Self {
            loot,
            component_counts,
        }
    }
}

impl d2_tables::SaveTables for ServerModPacketTables {
    fn base(&self, code: [u8; 4]) -> Option<d2_tables::BaseColumns> {
        use crate::item::tables::item_type;
        let tables = &self.loot.tables;
        let class = tables.class_from_code(u32::from_le_bytes(code))?;
        let row = tables.item(class)?;
        Some(d2_tables::BaseColumns {
            armor: tables.class_is(class, item_type::ANY_ARMOR),
            weapon: tables.class_is(class, item_type::WEAPON),
            gold: tables.class_is(class, item_type::GOLD),
            stackable: row.stackable(),
            quest: row.quest(),
            quest_diff_check: row.quest_diff_check(),
            charm: tables.class_is(class, item_type::CHARM),
            body_part: tables.class_is(class, item_type::BODY_PART)
                && !tables.class_is(class, item_type::PLAYER_BODY_PART),
            scroll_or_book: tables.class_is(class, item_type::SCROLL)
                || tables.class_is(class, item_type::BOOK),
            advanced_stash_stackable: false,
        })
    }

    fn stat(&self, id: u16) -> Option<d2_tables::StatColumns> {
        let s = self.loot.tables.stat_save.get(usize::from(id))?;
        Some(d2_tables::StatColumns {
            save_bits: u32::from(s.save_bits),
            save_add: i64::from(s.save_add),
            save_param_bits: u32::try_from(s.save_param_bits).unwrap_or(0),
            csv_bits: 0,
            csv_param: 0,
            val_shift: u32::from(s.val_shift),
        })
    }
}

impl d2_gs::monsters::AssignTables for ServerModPacketTables {
    fn comp_info(&self, class: d2_gs::monsters::MonsterClassId, component: usize) -> Option<u32> {
        self.component_counts
            .get(&class.0)
            .and_then(|counts| counts.get(component))
            .map(|&v| u32::from(v))
    }

    fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
        let s = self.loot.tables.stat_save.get(usize::from(stat))?;
        Some((s.send_param_bits, s.send_bits))
    }
}

impl d2_gs::mod_packets::ModPacketTables for ServerModPacketTables {
    fn item_tables(&self) -> Option<&dyn d2_tables::SaveTables> {
        Some(self)
    }

    fn assign_tables(&self) -> Option<&dyn d2_gs::monsters::AssignTables> {
        Some(self)
    }

    fn state_stat_width(&self, stat: u16) -> Option<d2_gs::unit_states::SendWidth> {
        let s = self.loot.tables.stat_save.get(usize::from(stat))?;
        Some(d2_gs::unit_states::SendWidth {
            bits: s.send_bits,
            param_bits: s.send_param_bits,
            signed: s.flags & 2 != 0,
        })
    }
}
