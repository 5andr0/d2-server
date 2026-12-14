//! Check melee hit results, host calls and final seeds.

use super::ai::UnitId;
use super::hit::{apply_percent, calculate_hit_check, HitHost, StateArgs};
use super::hit_vectors::HIT_VECTORS;
use crate::seed::Seed;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum HitCall {
    InMeleeRange {
        range: i32,
    },
    BlockRate {
        expansion: i32,
    },
    WeaponClass {
        arg3: i32,
        arg4: i32,
    },
    CheckMonsterType {
        kind: u16,
    },
    SetState {
        unit: i32,
        target: i32,
        skill: u32,
        level: i32,
        frames: i32,
        stat: u32,
        calc: i32,
        state: u32,
        callback: bool,
    },
}

pub(super) struct HitUnit {
    pub(super) kind: u32,
    pub(super) tag: u32,
    pub(super) mode: u32,
    pub(super) class_id: i32,
    pub(super) seed: (u32, u32),
    pub(super) stats: &'static [(u32, i32)],
    pub(super) unchecked: &'static [(u32, i32)],
    pub(super) defense: i32,
    pub(super) attack_rate: i32,
    pub(super) block_rate: i32,
    pub(super) moving: bool,
    pub(super) weapon_bonus: Option<i32>,
    pub(super) montype_bonus: &'static [(i16, i32)],
    pub(super) passive_block: i32,
    pub(super) weapon_class: u32,
    pub(super) uninterruptable: bool,
    pub(super) is_monster_unit: bool,
    pub(super) mon_type: i32,
    pub(super) type_check: &'static [u16],
    pub(super) marked_boss: bool,
    pub(super) merc: i32,
    pub(super) demon: bool,
    pub(super) undead: bool,
    pub(super) melee_range: i32,
}

pub(super) struct HitVector {
    pub(super) name: &'static str,
    pub(super) attacker: HitUnit,
    pub(super) defender: HitUnit,
    pub(super) can_attack: bool,
    pub(super) in_range: bool,
    pub(super) tohit_extra: i32,
    pub(super) extra_range: i32,
    pub(super) expansion: i32,
    pub(super) montype_equiv: &'static [(u32, i32)],
    pub(super) result: u16,
    pub(super) attacker_seed: (u32, u32),
    pub(super) defender_seed: (u32, u32),
    pub(super) calls: &'static [HitCall],
}

const ATTACKER: UnitId = 0;
const DEFENDER: UnitId = 1;

struct Host<'a> {
    v: &'a HitVector,
    seeds: [Seed; 2],
    calls: Vec<HitCall>,
}

impl Host<'_> {
    fn unit(&self, unit: UnitId) -> &HitUnit {
        match unit {
            ATTACKER => &self.v.attacker,
            DEFENDER => &self.v.defender,
            _ => panic!("unknown unit {unit}"),
        }
    }
}

fn lookup(table: &[(u32, i32)], stat: u32) -> i32 {
    table.iter().find(|(s, _)| *s == stat).map_or(0, |(_, v)| *v)
}

impl HitHost for Host<'_> {
    fn unit_type(&self, unit: UnitId) -> u32 {
        self.unit(unit).kind
    }
    fn unit_mode(&self, unit: UnitId) -> u32 {
        self.unit(unit).mode
    }
    fn prevent_heal_exempt(&self, unit: UnitId) -> bool {
        super::hit::LEGACY_PREVENT_HEAL_EXEMPT.contains(&self.unit(unit).class_id)
    }
    fn seed_mut(&mut self, unit: UnitId) -> &mut Seed {
        &mut self.seeds[unit as usize]
    }
    fn can_attack(&self, _: UnitId, _: UnitId) -> bool {
        self.v.can_attack
    }
    fn is_monster_unit(&self, unit: UnitId) -> bool {
        self.unit(unit).is_monster_unit
    }
    fn melee_range(&self, unit: UnitId) -> i32 {
        self.unit(unit).melee_range
    }
    fn in_melee_range(&mut self, _: UnitId, _: UnitId, range: i32) -> bool {
        self.calls.push(HitCall::InMeleeRange { range });
        self.v.in_range
    }
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32 {
        lookup(self.unit(unit).stats, stat)
    }
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32 {
        lookup(self.unit(unit).unchecked, stat)
    }
    fn defense(&mut self, unit: UnitId) -> i32 {
        self.unit(unit).defense
    }
    fn attack_rate(&self, unit: UnitId) -> i32 {
        self.unit(unit).attack_rate
    }
    fn block_rate(&mut self, unit: UnitId, expansion: i32) -> i32 {
        self.calls.push(HitCall::BlockRate { expansion });
        self.unit(unit).block_rate
    }
    fn in_moving_mode(&self, unit: UnitId) -> bool {
        self.unit(unit).moving
    }
    fn active_weapon_tohit_bonus(&self, unit: UnitId) -> Option<i32> {
        self.unit(unit).weapon_bonus
    }
    fn item_stat_bonus_values(&self, unit: UnitId, stat: u16) -> Vec<(i16, i32)> {
        assert_eq!(stat, 0xB3);
        self.unit(unit).montype_bonus.to_vec()
    }
    fn passive_weapon_block(&self, unit: UnitId) -> i32 {
        self.unit(unit).passive_block
    }
    fn weapon_class(&mut self, unit: UnitId, slot: i32, transform: i32) -> u32 {
        self.calls.push(HitCall::WeaponClass {
            arg3: slot,
            arg4: transform,
        });
        self.unit(unit).weapon_class
    }
    fn unit_state(&self, unit: UnitId, state: u32) -> bool {
        assert_eq!(state, super::hit::STATE_UNINTERRUPTABLE);
        self.unit(unit).uninterruptable
    }
    fn mon_type_equiv(&self, a: u32, b: i32) -> bool {
        self.v.montype_equiv.contains(&(a, b))
    }
    fn monstats_mon_type(&self, unit: UnitId) -> Option<i32> {
        let u = self.unit(unit);
        (u.kind == super::ai::UNIT_MONSTER).then_some(u.mon_type)
    }
    fn check_monster_type(&mut self, unit: UnitId, kind: u16) -> bool {
        self.calls.push(HitCall::CheckMonsterType { kind });
        self.unit(unit).type_check.contains(&kind)
    }
    fn unit_is_marked_boss(&self, unit: UnitId) -> bool {
        self.unit(unit).marked_boss
    }
    fn merc_type(&self, unit: UnitId) -> i32 {
        self.unit(unit).merc
    }
    fn is_demon(&self, unit: UnitId) -> bool {
        self.unit(unit).demon
    }
    fn is_undead(&self, unit: UnitId) -> bool {
        self.unit(unit).undead
    }
    fn set_state_with_expiry(&mut self, a: StateArgs) {
        let tag = |u: UnitId| self.unit(u).tag as i32;
        let call = HitCall::SetState {
            unit: tag(a.unit),
            target: tag(a.target),
            skill: a.skill,
            level: a.skill_level,
            frames: a.duration_frames,
            stat: a.stat,
            calc: a.skill_calc,
            state: a.state,
            callback: false,
        };
        self.calls.push(call);
    }
}

#[test]
fn impale_always_hit_preserves_the_attack_roll_and_skips_defenses() {
    use super::hit::{hit_flag, melee_hit_result};

    for name in [
        "zombie_vs_hero_seed0",
        "zombie_vs_walking_hero_block_full_rate",
        "zombie_vs_hero_dodge",
        "zombie_vs_hero_parry_class13",
        "zombie_vs_running_hero_blocks",
        "zombie_vs_hero_uninterruptable",
        "zombie_out_of_range",
        "zombie_cannot_attack",
        "hero_prevent_heal",
    ] {
        let v = HIT_VECTORS.iter().find(|v| v.name == name).unwrap();
        let initial = [Seed::from_words(v.attacker.seed.0, v.attacker.seed.1), Seed::from_words(v.defender.seed.0, v.defender.seed.1)];
        let mut host = Host { v, seeds: initial.clone(), calls: Vec::new() };
        let result = melee_hit_result(&mut host, ATTACKER, DEFENDER, Some(v.tohit_extra), v.extra_range, v.expansion, true);
        let expected = if !v.can_attack || !v.in_range {
            0
        } else if v.defender.uninterruptable {
            hit_flag::HIT
        } else {
            hit_flag::HIT | hit_flag::GET_HIT
        };
        assert_eq!(result, expected, "{name}");
        assert_eq!(host.seeds[0], Seed::from_words(v.attacker_seed.0, v.attacker_seed.1), "{name}");
        assert_eq!(host.seeds[1], initial[1], "{name}");
        assert!(!host.calls.iter().any(|c| matches!(c, HitCall::BlockRate { .. } | HitCall::WeaponClass { .. })));
        if name == "hero_prevent_heal" {
            assert!(host.calls.iter().any(|c| matches!(c, HitCall::SetState { .. })));
            // A natural miss still connects, without triggering Prevent Monster Heal.
            host.calls.clear();
            host.seeds[0] = Seed::from_words(0, 99);
            assert_ne!(melee_hit_result(&mut host, ATTACKER, DEFENDER, Some(0), 0, 1, true) & hit_flag::HIT, 0);
            assert!(!host.calls.iter().any(|c| matches!(c, HitCall::SetState { .. })));
        }
    }
}

#[test]
fn melee_hit_check_matches_recorded_vectors() {
    let mut failures = Vec::new();
    for v in HIT_VECTORS {
        let mut host = Host {
            v,
            seeds: [
                Seed::from_words(v.attacker.seed.0, v.attacker.seed.1),
                Seed::from_words(v.defender.seed.0, v.defender.seed.1),
            ],
            calls: Vec::new(),
        };
        let result = calculate_hit_check(&mut host, ATTACKER, DEFENDER, v.tohit_extra, v.extra_range, v.expansion);
        let attacker_seed = Seed::from_words(v.attacker_seed.0, v.attacker_seed.1);
        let defender_seed = Seed::from_words(v.defender_seed.0, v.defender_seed.1);
        if result != v.result
            || host.seeds[0] != attacker_seed
            || host.seeds[1] != defender_seed
            || host.calls != v.calls
        {
            failures.push(format!(
                "{}: result {result:#06x} want {:#06x}; seeds {:?} want {:?} {:?}; calls {:?} want {:?}",
                v.name, v.result, host.seeds, attacker_seed, defender_seed, host.calls, v.calls
            ));
        }
    }
    assert!(failures.is_empty(), "{} of {} vectors differ:\n{}", failures.len(), HIT_VECTORS.len(), failures.join("\n"));
}

/// Check small products, large operands and the 64-bit division fallback.
#[test]
fn apply_percent_follows_the_reference_overflow_paths() {
    assert_eq!(apply_percent(50, 30, 0), 0);
    assert_eq!(apply_percent(200, 15, 100), 30);
    assert_eq!(apply_percent(-200, 15, 100), -30);
    // value > 0x100000 and hundred <= value >> 4: divide first.
    assert_eq!(apply_percent(0x20_0001, 30, 100), (0x20_0001 / 100) * 30);
    // percent > 0x10000 and hundred <= percent >> 4: divide the percent first.
    assert_eq!(apply_percent(500, 0x2_0001, 100), (0x2_0001 / 100) * 500);
    // Neither shortcut applies: 64-bit product.
    assert_eq!(apply_percent(0x9_0000, 0x1_8000, 0x7FFF_FFFF), ((0x9_0000i64 * 0x1_8000) / 0x7FFF_FFFF) as i32);
}
