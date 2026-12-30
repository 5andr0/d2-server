//! Player vitals output and periodic regeneration. Cache the last sent values per client to
//! suppress redundant updates.

use super::{queue::PacketQueue, writers};

/// Last vitals sent to this client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerBasics {
    pub skip_tick: i32,
    pub health: u16,
    pub mana: u16,
    pub stamina: u16,
    pub hp_regen: u8,
    pub mp_regen: u8,
    pub x: u16,
    pub y: u16,
    pub vx: u16,
    pub vy: u16,
    pub gold: u32,
    pub experience: u32,
}

/// Active health or mana potion effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PotionList {
    /// Contribution to life regeneration or mana recovery until this list expires or is
    /// removed.
    pub regen: i32,
    /// Frame when the potion effect expires.
    pub expire_frame: i32,
    /// The list stat and its `ItemStatCost.txt` send columns for the 0xA8 state packet.
    pub send: StateStat,
}

/// Encoding parameters for one state update stat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateStat {
    pub stat: u16,
    pub send_bits: u8,
    pub send_param_bits: u8,
    /// Item stat flag bit 1 selects signed values.
    pub signed: bool,
}

/// Health and mana potion states and their bits in [`PlayerVitals::state_gfx`].
pub const STATE_HEALTHPOT: u8 = 100;
pub const STATE_MANAPOT: u8 = 106;
pub const GFX_HEALTHPOT: u8 = 1;
pub const GFX_MANAPOT: u8 = 2;

/// The unit stats the vitals producer reads. Life, mana and stamina are 8.8 fixed point.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlayerVitals {
    pub hitpoints: i32,
    /// Life cap in 8.8 fixed point.
    pub max_life: i32,
    pub mana: i32,
    /// Mana cap in 8.8 fixed point.
    pub max_mana: i32,
    pub stamina: i32,
    /// Stamina cap in 8.8 fixed point.
    pub max_stamina: i32,
    pub gold: u32,
    pub experience: u32,
    /// Life regenerated per frame in 8.8 fixed point.
    pub hpregen: i32,
    pub manarecovery: i32,
    pub manarecoverybonus: i32,
    pub staminarecoverybonus: i32,
    pub last_sent_hp_pct: u8,
    /// Current position on the dynamic path.
    pub position: (u32, u32),
    /// SP1 coordinates when a dynamic path exists.
    pub path_sp1: Option<(u32, u32)>,
    pub health_pot: Option<PotionList>,
    pub mana_pot: Option<PotionList>,
    /// Potion state changes ([`GFX_HEALTHPOT`] and [`GFX_MANAPOT`]) pending until frame
    /// cleanup.
    pub state_gfx: u8,
    /// `CharStats.txt` `ManaRegen` of the class.
    pub charstats_mana_regen: Option<u8>,
    pub no_mana_regen: bool,
    pub mode: PlayerMode,
    /// Whether the death check prevents regeneration.
    pub dead: bool,
    pub god_mode: bool,
    /// The unit's base life regeneration while a states.txt `life` state is active, else 0.
    pub suppressed_hpregen: i32,
    /// Whether healing prevention stops positive life regeneration.
    pub prevent_heal: bool,
}

/// Animation modes with distinct stamina recovery rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayerMode {
    #[default]
    Neutral,
    TownNeutral,
    TownWalk,
    Walk,
    Other,
}

/// Scale a value by a ratio. Operand sizes determine whether division precedes multiplication,
/// which affects truncation.
pub fn apply_percent(value: i32, percent: i32, hundred: i32) -> i32 {
    if hundred == 0 {
        return 0;
    }
    if value > 0x10_0000 {
        if hundred <= value >> 4 {
            return (value / hundred).wrapping_mul(percent);
        }
    } else {
        if percent <= 0x1_0000 {
            return value.wrapping_mul(percent) / hundred;
        }
        if hundred <= percent >> 4 {
            return (percent / hundred).wrapping_mul(value);
        }
    }
    (i64::from(value) * i64::from(percent) / i64::from(hundred)) as i32
}

/// Projected life percentage from the active health potion, or zero without one.
pub fn hp_regen_percent(unit: &PlayerVitals, frame: i32) -> u8 {
    let max_hp = unit.max_life >> 8;
    match unit.health_pot {
        Some(pot) if max_hp != 0 => {
            let projected = (pot
                .regen
                .wrapping_mul(pot.expire_frame.wrapping_sub(frame))
                .wrapping_add(unit.hitpoints))
                >> 8;
            let pct = (projected.wrapping_mul(100) / max_hp) as u8;
            pct.min(100)
        }
        _ => 0,
    }
}

/// Projected mana percentage from the active mana potion, or zero without one.
pub fn mp_regen_percent(unit: &PlayerVitals, frame: i32) -> u8 {
    let Some(pot) = unit.mana_pot else { return 0 };
    if unit.max_mana == 0 {
        return 0;
    }
    let Some(mana_regen) = unit.charstats_mana_regen else {
        return 0;
    };
    let mut base = i32::from(mana_regen) * 0x19;
    if base == 0 {
        base = 0x1D4C;
    }
    let divisor = if unit.max_mana / base >= 1 {
        unit.max_mana / base
    } else {
        1
    };
    let per_frame = unit.manarecovery + (unit.manarecoverybonus + 100) * divisor / 100;
    let projected = pot
        .expire_frame
        .wrapping_sub(frame)
        .wrapping_mul(per_frame)
        .wrapping_add(unit.mana);
    let pct = (projected.wrapping_mul(100) / unit.max_mana) as u8;
    pct.min(100)
}

/// Return true for a completed evaluation, even when only the skip counter changed.
pub fn life_mana_stamina_location_update(
    basics: Option<&mut PlayerBasics>,
    unit: &PlayerVitals,
    frame: i32,
    force: bool,
    queue: &mut PacketQueue,
) -> bool {
    let Some(basics) = basics else { return false };
    let hp = unit.hitpoints;
    let max_hp = unit.max_life >> 8;
    if max_hp <= 0 {
        return false;
    }
    let diff = (i32::from(basics.health) - (hp >> 8)).abs();
    if !force {
        if diff * 100 / max_hp < 10 {
            return false;
        }
        if hp >> 8 == 0 && basics.health != 0 {
            return false;
        }
    }
    let (pos_x, pos_y) = unit.position;
    let (vel_x, vel_y) = match unit.path_sp1 {
        Some((sp_x, sp_y)) => (
            (pos_x as u8).wrapping_sub(sp_x as u8),
            (pos_y as u8).wrapping_sub(sp_y as u8),
        ),
        None => (0, 0),
    };
    let hpregen = hp_regen_percent(unit, frame);
    let mpregen = mp_regen_percent(unit, frame);
    let stamina = (unit.stamina >> 8) as u16;
    let life = (hp >> 8) as u16;
    let mana = (unit.mana >> 8) as u16;
    let x = pos_x as u16;
    let y = pos_y as u16;
    let mut sent = true;
    if basics.hp_regen == hpregen && basics.mp_regen == mpregen {
        if basics.health == life && basics.mana == mana {
            let mut skip = basics.stamina == stamina;
            if skip && basics.skip_tick > 3 {
                let moved_x = (i32::from(basics.x) - i32::from(x)).abs() >= 2;
                let moved_y = (i32::from(basics.y) - i32::from(y)).abs() >= 2;
                skip = !(moved_x || moved_y);
            }
            if skip {
                basics.skip_tick += 1;
                sent = false;
            } else {
                queue.queue(&writers::vitals_small(stamina, x, y, vel_x, vel_y));
            }
        } else {
            queue.queue(&writers::vitals_medium(
                life, mana, stamina, x, y, vel_x, vel_y,
            ));
        }
    } else {
        queue.queue(&writers::vitals_big(
            life, mana, stamina, hpregen, mpregen, x, y, vel_x, vel_y,
        ));
    }
    if sent {
        basics.x = x;
        basics.y = y;
        basics.vx = u16::from(vel_x);
        basics.vy = u16::from(vel_y);
        basics.skip_tick = 0;
    }
    if unit.gold != basics.gold {
        queue.queue(&writers::gold(unit.gold, basics.gold));
        basics.gold = unit.gold;
    }
    if unit.experience != basics.experience {
        queue.queue(&writers::experience(unit.experience, basics.experience));
        basics.experience = unit.experience;
    }
    basics.health = life;
    basics.stamina = stamina;
    basics.hp_regen = hpregen;
    basics.mana = mana;
    basics.mp_regen = mpregen;
    true
}

/// Force evaluation at ticker 10 with queued packets or at 20 even with an empty queue.
/// A completed evaluation resets the ticker.
pub fn send_player_vital_stats(
    room_ticker: &mut i32,
    basics: &mut PlayerBasics,
    unit: Option<&PlayerVitals>,
    frame: i32,
    queue: &mut PacketQueue,
) {
    let Some(unit) = unit else { return };
    let force = (queue.has_dispatch_head() && *room_ticker >= 10) || *room_ticker >= 0x14;
    if life_mana_stamina_location_update(Some(basics), unit, frame, force, queue) {
        *room_ticker = 0;
    }
}

/// Health change staged for delivery in 0xAB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StagedHealth {
    pub hp_pct128: u8,
}

/// Current life scaled to 128.
pub fn hp_percent128(unit: &PlayerVitals) -> u8 {
    let hp = unit.hitpoints >> 8;
    let max = unit.max_life >> 8;
    if max > 0 && hp < max {
        ((hp << 7) / max) as u8
    } else {
        0x80
    }
}

/// Stage 0xAB when life on a scale of 128 differs from the last sent value by more than 4.
/// Remove the health potion when life reaches its maximum.
pub fn regen_hp(unit: &mut PlayerVitals) -> Option<StagedHealth> {
    let regen = unit.hpregen.wrapping_sub(unit.suppressed_hpregen);
    if regen == 0 || (unit.prevent_heal && regen > 0) || (unit.god_mode && regen < 0) {
        return None;
    }
    let mut hp = unit.hitpoints.wrapping_add(regen);
    if hp > unit.max_life {
        hp = unit.max_life;
        // Removing the potion also removes its regeneration bonus and clears its state.
        if let Some(pot) = unit.health_pot.take() {
            unit.hpregen = unit.hpregen.wrapping_sub(pot.regen);
            unit.state_gfx |= GFX_HEALTHPOT;
        }
    }
    if hp < 0x100 {
        hp = 0x100;
    }
    unit.hitpoints = hp;
    let pct = hp_percent128(unit);
    let diff = (i32::from(unit.last_sent_hp_pct) - i32::from(pct)).abs();
    if diff > 4 {
        unit.last_sent_hp_pct = pct;
        return Some(StagedHealth { hp_pct128: pct });
    }
    None
}

/// Recover stamina according to the player's animation mode.
pub fn recover_stamina(unit: &mut PlayerVitals) {
    let current = unit.stamina as u32;
    let bonus = unit.staminarecoverybonus;
    let mut shift = 8;
    match unit.mode {
        PlayerMode::Neutral | PlayerMode::TownNeutral => {}
        PlayerMode::TownWalk => shift = 9,
        PlayerMode::Walk => {
            shift = 9;
            if current & 0xFFFF_FF00 == 0 {
                return;
            }
        }
        PlayerMode::Other => {
            if bonus < 1000 {
                return;
            }
        }
    }
    let max = unit.max_stamina;
    if current as i32 >= max {
        return;
    }
    let mut recover = max >> shift;
    if bonus != 0 {
        recover += recover * bonus / 100;
    }
    let mut stamina = current.wrapping_add(recover as u32) as i32;
    if stamina > max {
        stamina = max;
    }
    unit.stamina = stamina;
}

/// Regenerate mana only when the class has a `CharStats.txt` row.
pub fn regen_mana(unit: &mut PlayerVitals) {
    let recovery = unit.manarecovery;
    regen_mana_with_recovery(unit, recovery);
}

/// Flat recovery includes the potion contribution at the tick's place in the expiry queue.
pub(crate) fn regen_mana_with_recovery(unit: &mut PlayerVitals, recovery: i32) {
    let current = unit.mana;
    let max = unit.max_mana;
    let mut regen = 0;
    if !unit.no_mana_regen {
        let Some(mana_regen) = unit.charstats_mana_regen else {
            return;
        };
        let mut divisor = i32::from(mana_regen) * 25;
        if divisor == 0 {
            divisor = 7500;
        }
        let base = (max / divisor).max(1);
        regen = apply_percent(base, unit.manarecoverybonus + 100, 100);
    }
    regen += recovery;
    if max <= current && regen > 0 {
        if let Some(pot) = unit.mana_pot.take() {
            unit.manarecovery = unit.manarecovery.wrapping_sub(pot.regen);
            unit.state_gfx |= GFX_MANAPOT;
        }
    }
    if regen > max - current {
        regen = max - current;
    }
    if regen < -current {
        regen = -current;
    }
    if regen == 0 {
        return;
    }
    unit.mana += regen;
}

/// Event 0xC removes potion lists due at or before `frame` and clears their states.
pub fn remove_expired_stat_lists(unit: &mut PlayerVitals, frame: i32) {
    if frame == 0 {
        // Frame zero counts timeouts down instead.
        return;
    }
    if let Some(pot) = unit.health_pot
        && pot.expire_frame <= frame
    {
        unit.health_pot = None;
        unit.hpregen = unit.hpregen.wrapping_sub(pot.regen);
        unit.state_gfx |= GFX_HEALTHPOT;
    }
    if let Some(pot) = unit.mana_pot
        && pot.expire_frame <= frame
    {
        unit.mana_pot = None;
        unit.manarecovery = unit.manarecovery.wrapping_sub(pot.regen);
        unit.state_gfx |= GFX_MANAPOT;
    }
}

/// Send changed potion states in state order. Active states use 0xA8 with unit type, GUID, size
/// and state, then each transmitted stat's 9-bit ID, parameter and clamped value, ending with
/// 0x1FF. Cleared states use 0xA9 with unit type, GUID and state.
pub fn state_delta_packets(unit_type: u8, guid: u32, unit: &PlayerVitals) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    for (bit, state, list) in [(GFX_HEALTHPOT, STATE_HEALTHPOT, unit.health_pot), (GFX_MANAPOT, STATE_MANAPOT, unit.mana_pot)] {
        if unit.state_gfx & bit == 0 {
            continue;
        }
        let Some(list) = list else {
            let mut p = vec![0xA9, unit_type];
            p.extend_from_slice(&guid.to_le_bytes());
            p.push(state);
            packets.push(p);
            continue;
        };
        let mut bits = BitWriter::default();
        // A zero value is absent from the list. A stat with no send bits contributes no bytes,
        // even for its ID.
        if list.regen != 0 && list.send.send_bits > 0 {
            let send = list.send;
            bits.write(u32::from(send.stat), 9);
            if send.send_param_bits != 0 {
                bits.write(0, u32::from(send.send_param_bits));
            }
            bits.write(clamp_send_value(list.regen, send), u32::from(send.send_bits));
        }
        bits.write(0x1FF, 9);
        let body = bits.finish();
        let mut p = vec![0xA8, unit_type];
        p.extend_from_slice(&guid.to_le_bytes());
        p.push((body.len() + 8) as u8);
        p.push(state);
        p.extend_from_slice(&body);
        packets.push(p);
    }
    packets
}

/// Clamp to the stat's transmitted range unless the bit width is zero.
fn clamp_send_value(value: i32, send: StateStat) -> u32 {
    let bits = u32::from(send.send_bits);
    if bits == 0 {
        return 0;
    }
    if send.signed {
        let min = (-1i32).wrapping_shl(bits - 1);
        let max = 1i32.wrapping_shl(bits - 1).wrapping_sub(1);
        value.clamp(min, max) as u32
    } else {
        let max = 1u32.wrapping_shl(bits).wrapping_sub(1) as i32;
        if value <= 0 { 0 } else { value.min(max) as u32 }
    }
}

/// Write bits least significant first.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bit: usize,
}

impl BitWriter {
    fn write(&mut self, value: u32, count: u32) {
        for i in 0..count {
            if self.bit % 8 == 0 {
                self.bytes.push(0);
            }
            if i < 32 && value >> i & 1 != 0 {
                *self.bytes.last_mut().expect("pushed") |= 1 << (self.bit % 8);
            }
            self.bit += 1;
        }
    }

    /// Count every byte touched, including a partial final byte.
    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Player event 3 regenerates stats after the caller schedules it for the next frame.
pub fn periodic_stat_regen(unit: &mut PlayerVitals) -> Option<StagedHealth> {
    periodic_stat_regen_with(unit, recover_stamina_and_mana)
}

pub(crate) fn recover_stamina_and_mana(unit: &mut PlayerVitals) {
    recover_stamina(unit);
    regen_mana(unit);
}

pub(super) fn periodic_stat_regen_with(unit: &mut PlayerVitals, recover: impl FnOnce(&mut PlayerVitals)) -> Option<StagedHealth> {
    if unit.dead {
        return None;
    }
    let staged = regen_hp(unit);
    recover(unit);
    staged
}

#[cfg(test)]
mod regen_hp_tests {
    use super::*;

    fn unit(hpregen: i32) -> PlayerVitals {
        PlayerVitals { hitpoints: 100 << 8, max_life: 200 << 8, hpregen, ..Default::default() }
    }

    fn tick(mut unit: PlayerVitals) -> i32 {
        regen_hp(&mut unit);
        unit.hitpoints - (100 << 8)
    }

    #[test]
    fn life_state_suppresses_only_the_base_regeneration() {
        assert_eq!(tick(PlayerVitals { suppressed_hpregen: 30, ..unit(30) }), 0);
        assert_eq!(tick(PlayerVitals { suppressed_hpregen: 30, ..unit(50) }), 20);
        assert_eq!(tick(PlayerVitals { suppressed_hpregen: 30, ..unit(-50) }), -80);
        assert_eq!(tick(PlayerVitals { suppressed_hpregen: 30, ..unit(0) }), -30);
    }

    #[test]
    fn prevent_heal_stops_gains_and_keeps_drain() {
        assert_eq!(tick(PlayerVitals { prevent_heal: true, ..unit(40) }), 0);
        assert_eq!(tick(PlayerVitals { prevent_heal: true, ..unit(-40) }), -40);
        assert_eq!(tick(PlayerVitals { prevent_heal: true, god_mode: true, ..unit(-40) }), 0);
        assert_eq!(tick(unit(40)), 40);
    }
}
