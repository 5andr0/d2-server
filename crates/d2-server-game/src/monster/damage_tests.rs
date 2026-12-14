//! Check outgoing damage, seed advancement and host calls.

use super::ai::{UnitId, UNIT_MONSTER};
use super::damage::{calculate_offensive_damage, Damage, DamageHost, ItemId};
use super::damage_vectors::DAMAGE_VECTORS;
use crate::seed::Seed;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DmgCall {
    RecalcWeapons { unit: u32, reset: i32 },
    ApplyWeapons { unit: u32, reset: i32 },
    SetStat { unit: u32, stat: u32, value: i32, layer: u16 },
    IsA { item_type: u32 },
    ItemBonus { kind: i32 },
    UnitEvent { kind: u32, target: u32, unit: u32 },
    Overlay { unit: u32, overlay: u32, arg: i32 },
}

pub(super) struct DmgWeapon {
    pub(super) blunt: bool,
    pub(super) handedness: i32,
    pub(super) str_bonus: i16,
    pub(super) dex_bonus: i16,
    pub(super) item_dmg: i32,
    pub(super) item_crit: i32,
}

pub(super) struct DmgUnit {
    pub(super) kind: u32,
    pub(super) tag: u32,
    pub(super) class_id: i32,
    pub(super) seed: (u32, u32),
    pub(super) stats: &'static [(u32, i32)],
    pub(super) unchecked: &'static [(u32, i32)],
    pub(super) alignment: i32,
    pub(super) merc: i32,
    pub(super) demon: bool,
    pub(super) undead: bool,
    pub(super) weapon: Option<DmgWeapon>,
    pub(super) mon_type: i32,
    pub(super) crit: u8,
    pub(super) montype_bonus: &'static [(i16, i32)],
}

pub(super) struct DmgVector {
    pub(super) name: &'static str,
    pub(super) attacker: DmgUnit,
    pub(super) target: DmgUnit,
    pub(super) input: Damage,
    pub(super) reset: i32,
    pub(super) scale: u8,
    pub(super) montype_equiv: &'static [(i32, i32)],
    pub(super) output: Damage,
    pub(super) seed: (u32, u32),
    pub(super) target_seed: (u32, u32),
    pub(super) calls: &'static [DmgCall],
}

const ATTACKER: UnitId = 0;
const TARGET: UnitId = 1;
/// The vectors' MonStats table has eight rows.
const MONSTATS_ROWS: i32 = 8;

struct Host<'a> {
    v: &'a DmgVector,
    seeds: [Seed; 2],
    calls: Vec<DmgCall>,
}

impl Host<'_> {
    fn unit(&self, unit: UnitId) -> &DmgUnit {
        match unit {
            ATTACKER => &self.v.attacker,
            TARGET => &self.v.target,
            _ => panic!("unknown unit {unit}"),
        }
    }
    /// Weapons are numbered by their owner.
    fn weapon(&self, item: ItemId) -> &DmgWeapon {
        self.unit(item).weapon.as_ref().expect("weapon")
    }
    fn monstats_row(&self, unit: UnitId) -> Option<&DmgUnit> {
        let u = self.unit(unit);
        (u.kind == UNIT_MONSTER && (0..MONSTATS_ROWS).contains(&u.class_id)).then_some(u)
    }
}

fn lookup(table: &[(u32, i32)], stat: u32) -> i32 {
    table.iter().find(|(s, _)| *s == stat).map_or(0, |(_, v)| *v)
}

impl DamageHost for Host<'_> {
    fn unit_type(&self, unit: UnitId) -> u32 {
        self.unit(unit).kind
    }
    fn seed_mut(&mut self, unit: UnitId) -> &mut Seed {
        &mut self.seeds[unit as usize]
    }
    fn recalc_dual_wield_weapon_stats(&mut self, unit: UnitId, reset: i32) {
        let unit = self.unit(unit).tag;
        self.calls.push(DmgCall::RecalcWeapons { unit, reset });
    }
    fn apply_equipped_weapon_stats(&mut self, unit: UnitId, reset: i32) {
        let unit = self.unit(unit).tag;
        self.calls.push(DmgCall::ApplyWeapons { unit, reset });
    }
    fn alignment(&self, unit: UnitId) -> i32 {
        self.unit(unit).alignment
    }
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32 {
        lookup(self.unit(unit).stats, stat)
    }
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32 {
        lookup(self.unit(unit).unchecked, stat)
    }
    fn set_unit_stat(&mut self, unit: UnitId, stat: u32, value: i32, layer: u16) {
        let unit = self.unit(unit).tag;
        self.calls.push(DmgCall::SetStat { unit, stat, value, layer });
    }
    fn is_demon(&self, unit: UnitId) -> bool {
        self.unit(unit).demon
    }
    fn is_undead(&self, unit: UnitId) -> bool {
        self.unit(unit).undead
    }
    fn merc_type(&self, unit: UnitId) -> i32 {
        self.unit(unit).merc
    }
    fn active_weapon(&self, unit: UnitId) -> Option<ItemId> {
        self.unit(unit).weapon.as_ref().map(|_| unit)
    }
    fn item_is_a(&mut self, _: UnitId, item: ItemId, item_type: u32) -> bool {
        self.calls.push(DmgCall::IsA { item_type });
        self.weapon(item).blunt && item_type == 57
    }
    fn item_stat_bonus_values(&self, unit: UnitId, stat: u16) -> Vec<(i16, i32)> {
        assert_eq!(stat, 0xB4);
        self.unit(unit).montype_bonus.to_vec()
    }
    fn mon_type_equiv(&self, a: i32, b: i32) -> bool {
        // Both type indices must fit the fixture's 16 MonType rows.
        (1..16).contains(&a) && (1..16).contains(&b) && self.v.montype_equiv.contains(&(a, b))
    }
    fn monstats_mon_type(&self, unit: UnitId) -> Option<i32> {
        self.monstats_row(unit).map(|u| u.mon_type)
    }
    fn monstats_crit(&self, unit: UnitId) -> Option<u8> {
        self.monstats_row(unit).map(|u| u.crit)
    }
    fn weapon_handedness(&self, unit: UnitId) -> i32 {
        self.weapon(unit).handedness
    }
    fn weapon_damage_bonuses(&mut self, unit: UnitId, item: ItemId) -> (i32, i32, i32) {
        let weapon = self.weapon(item);
        (i32::from(weapon.str_bonus), i32::from(weapon.dex_bonus), self.item_bonus_damage(unit, item, 1))
    }
    fn item_bonus_damage(&mut self, _: UnitId, item: ItemId, kind: i32) -> i32 {
        self.calls.push(DmgCall::ItemBonus { kind });
        let w = self.weapon(item);
        match kind {
            1 => w.item_dmg,
            2 => w.item_crit,
            _ => panic!("item bonus kind {kind}"),
        }
    }
    fn dispatch_unit_events(&mut self, kind: u32, target: UnitId, unit: UnitId, _: &mut Damage) {
        let (target, unit) = (self.unit(target).tag, self.unit(unit).tag);
        self.calls.push(DmgCall::UnitEvent { kind, target, unit });
    }
    fn set_overlay(&mut self, unit: UnitId, overlay: u32, arg: i32) {
        let unit = self.unit(unit).tag;
        self.calls.push(DmgCall::Overlay { unit, overlay, arg });
    }
}

#[test]
fn offensive_damage_matches_recorded_vectors() {
    let mut failures = Vec::new();
    for v in DAMAGE_VECTORS {
        let mut host = Host {
            v,
            seeds: [
                Seed::from_words(v.attacker.seed.0, v.attacker.seed.1),
                Seed::from_words(v.target.seed.0, v.target.seed.1),
            ],
            calls: Vec::new(),
        };
        let mut damage = v.input.clone();
        calculate_offensive_damage(&mut host, ATTACKER, TARGET, &mut damage, v.reset, v.scale);
        let seed = Seed::from_words(v.seed.0, v.seed.1);
        let target_seed = Seed::from_words(v.target_seed.0, v.target_seed.1);
        if damage != v.output || host.seeds[0] != seed || host.seeds[1] != target_seed || host.calls != v.calls {
            failures.push(format!(
                "{}:\n  got  {damage:?}\n  want {:?}\n  seeds {:?} want {seed:?} {target_seed:?}\n  calls {:?}\n  want  {:?}",
                v.name, v.output, host.seeds, host.calls, v.calls
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} vectors differ:\n{}",
        failures.len(),
        DAMAGE_VECTORS.len(),
        failures.join("\n")
    );
}
