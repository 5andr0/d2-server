//! Native status follows each client's monster assignments. Finish the room changes and
//! equipment sync before reading stats, even when the initial reveal preceded the player.

use super::*;
use d2_gs::d2r::Event as NativeEvent;
use std::io;

const STAT_ITEM_FASTERATTACKRATE: u32 = 93;
const STAT_ITEM_FASTERCASTRATE: u32 = 105;

#[derive(Default)]
pub(super) struct View {
    pub(super) player: Option<UnitId>,
    assigned: BTreeMap<u32, Assignment>,
}

struct Assignment {
    slot: usize,
    sent: Option<(u8, u8)>,
    sent_speeds: Option<(i16, i16, i16)>,
}

fn base_plus_item_stat(unit: &Unit, id: u32) -> i32 {
    let base = unit.base_stats().get(&id).copied().unwrap_or(0);
    let item = unit.item_stats.get(&(id << 16)).copied().unwrap_or(0);
    base.wrapping_add(item)
}

fn clamp_i16(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

/// Base hireling speed stats (base + equipped items, excluding temporary buffs/debuffs):
/// `(attack_rate, ias, fcr)`.
pub(super) fn hireling_base_speeds(unit: &Unit) -> (i16, i16, i16) {
    (
        clamp_i16(base_plus_item_stat(unit, stat::ATTACKRATE)),
        clamp_i16(base_plus_item_stat(unit, STAT_ITEM_FASTERATTACKRATE)),
        clamp_i16(base_plus_item_stat(unit, STAT_ITEM_FASTERCASTRATE)),
    )
}

fn is_owned_hireling(ctx: &Ctx<'_>, unit: &Unit) -> bool {
    if !ctx.is_hireling(unit.id) {
        return false;
    }
    let Some(ai) = unit.ai.as_ref() else { return false };
    if ai.ai.owner_ex_guid == super::ai::NO_OWNER || ai.ai.owner_ex_type != UNIT_PLAYER {
        return false;
    }
    ctx.st
        .units
        .iter()
        .find(|u| {
            u.kind == UNIT_PLAYER
                && u.guid == ai.ai.owner_ex_guid
                && !ctx.st.combat.summon.freed.contains(&u.id)
        })
        .is_some_and(|owner| {
            ctx.st.combat.summon.owners_pet_type(owner.id, unit.guid)
                == super::combat::merc_load::PETTYPE_HIREABLE as i32
        })
}

impl View {
    pub(super) fn assign(&mut self, slot: usize, guid: u32) {
        // A fresh assignment replaces even an identical snapshot under a reused GUID.
        self.assigned.insert(guid, Assignment { slot, sent: None, sent_speeds: None });
    }

    fn sync(&mut self, ctx: &Ctx<'_>, index: usize, client: &mut Client) -> io::Result<()> {
        self.assigned.retain(|&guid, assignment| {
            let Some(unit) = ctx.st.units.get(assignment.slot) else { return false };
            unit.kind == UNIT_MONSTER
                && unit.guid == guid
                && unit.known_in_room(index)
                && unit.room.is_some_and(|room| client.room == Some(room) || client.adjacent_rooms.contains(&room))
        });
        let Some(player) = self.player else { return Ok(()) };
        if client.connection_state != STATE_IN_GAME || client.unit.is_none() || client.room.is_none() {
            return Ok(());
        }
        // Observer equipment and passives can change while the monster has no update link.
        for (&unit_id, assignment) in &mut self.assigned {
            let unit = &ctx.st.units[assignment.slot];
            let level = unit.stat(stat::LEVEL);
            let level = u8::try_from(level)
                .map_err(|_| io::Error::other(format!("monster {unit_id} level {level} outside u8")))?;
            let immunities = defense::monster_immunities(ctx, player, unit.id);
            if assignment.sent != Some((level, immunities)) {
                let packet = NativeEvent::MonsterStatus { unit_id, level, immunities }.encode()?;
                client.queue_packet(&packet);
                assignment.sent = Some((level, immunities));
            }
            if is_owned_hireling(ctx, unit) {
                let speeds @ (attack_rate, ias, fcr) = hireling_base_speeds(unit);
                if assignment.sent_speeds != Some(speeds) {
                    let packet = NativeEvent::HirelingSpeeds { unit_id, attack_rate, ias, fcr }.encode()?;
                    client.queue_packet(&packet);
                    assignment.sent_speeds = Some(speeds);
                }
            }
        }
        Ok(())
    }
}

impl Area {
    pub(crate) fn sync_monster_statuses(&mut self, game: &mut Game) -> io::Result<()> {
        if !self.st.rules.native_d2r {
            return Ok(());
        }
        let mut views = std::mem::take(&mut self.st.monster_views);
        let result = self.with_ctx(|ctx| {
            for (&index, view) in &mut views {
                view.sync(ctx, index, &mut game.clients[index])?;
            }
            Ok(())
        });
        self.st.monster_views = views;
        result
    }
}

#[cfg(test)]
#[path = "monster_status_tests.rs"]
mod tests;
