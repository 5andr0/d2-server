//! Blood Oath shares damage when resistance is resolved, before the hit is applied.

use super::*;
use crate::monster::defense::UNIT_EVENT_ABSORB_RESISTED_DAMAGE;

impl Ctx<'_> {
    pub(in crate::monster::live) fn blood_oath_transfer(&mut self, attacker: UnitId, owner: UnitId, hit: &mut Damage) {
        if self.mode_zero_death(owner) {
            return;
        }
        let row = self.skill_row(BLOOD_OATH);
        if !row.native || row.srvstfunc != 66 || row.passivestate <= 0 || row.pettype <= 0
            || row.auraevent[0] != UNIT_EVENT_ABSORB_RESISTED_DAMAGE as i32 || row.auraeventfunc[0] != 35
        {
            return;
        }
        // The passive state owns the event registration. Re-read bonuses at impact.
        let states = &self.u(owner).states;
        if !states.get(row.passivestate as u32) {
            return;
        }
        let Some(index) = states.by_state(row.passivestate as u32) else { return };
        let passive = &states.lists[index];
        let level = own_skill_level(self.st, self.u(owner), BLOOD_OATH)
            .unwrap_or_else(|| passive.base(aura::MODIFIERLIST_LEVEL));
        if passive.base(aura::MODIFIERLIST_SKILL) != BLOOD_OATH || level <= 0 {
            return;
        }
        let percent = self.skill_calc_value(owner, row.calc[0], BLOOD_OATH, level).clamp(0, 100);
        let amount = apply_percent(hit.dmg_total, percent, 100);
        let limit = self.skill_calc_value(owner, row.calc[1], BLOOD_OATH, level);
        if limit <= 0 || percent == 0 {
            return;
        }
        // Summoned demons occupy the first list in the pool, followed by bound monsters.
        let mut pets = self.demons(owner, &row);
        let bind = self.skill_row(skill_bind::BIND);
        if bind.native && bind.pettype > 0 && bind.pettype != row.pettype {
            if let Some(list) = self.st.combat.summon.pets.get(&owner).and_then(|lists| lists.get(bind.pettype as usize)) {
                pets.extend(list.pets.iter().filter_map(|&guid| self.find_monster(guid)).filter(|&pet| {
                    !self.mode_zero_death(pet) && self.u(pet).room.is_some()
                        && self.u(pet).stat(stat::HITPOINTS) > 0 && self.ai_owner(pet) == Some(owner)
                }));
            }
        }
        pets.truncate(limit as usize);
        if pets.is_empty() {
            return;
        }
        // Subtract the entire transfer before splitting it. Integer division discards
        // fractional remainders and a lethal share never refunds overkill to the owner.
        hit.dmg_total -= amount;
        let share = amount / pets.len() as i32;
        for pet in pets {
            let mut loss = Damage {
                dmg_total: share, hit_flags: 0x1000, result_flags: 0x4021, hit_class: hit.hit_class, ..Damage::default()
            };
            self.apply_damage_to_unit(attacker, pet, &mut loss, false);
            self.get_hit_calculation(attacker, pet, &mut loss);
            if loss.result_flags & 2 == 0 {
                self.send_pet_ally_info(owner, pet);
            }
        }
    }
}

