//! Player and item skill ownership during pet limit updates.

use super::inventory_moves::{carry, equipped, loot_area};
use super::*;
use crate::item::{affix, drop::quality, generate::mode as item_mode, stats};

const HYDRA: i32 = 62;
const RAVEN: i32 = 221;
const OAK_SAGE: i32 = 226;

fn player(class: i32) -> Area {
    let (mut area, _) = loot_area(&[]);
    let unit = &mut area.st.units[0];
    unit.class = class;
    unit.class_id = class;
    unit.room = Some(1);
    unit.set(stat::LEVEL, 90);
    unit.set(stat::STRENGTH, 200);
    unit.set(stat::DEXTERITY, 200);
    area
}

fn equip_unique(area: &mut Area, name: &[u8], slot: u8) -> u32 {
    let loot = area.st.loot.as_mut().unwrap();
    let data = std::sync::Arc::clone(&loot.data);
    let (index, row) = data.tables.uniques.iter().enumerate().find(|(_, r)| r.name == name).unwrap();
    let guid = carry(loot, &row.code.to_le_bytes(), |item| {
        equipped(slot)(item);
        item.mods.clear();
        item.quality = quality::UNIQUE;
        item.file_index = index as i32;
        affix::apply_affix_stats(&data.tables, item, 3, None);
    });
    let player = area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    stats::sync_player(&mut area.st, player, 0);
    guid
}

fn list(area: &Area, skill: i32) -> &summon::PetList {
    &area.st.combat.summon.pets[&0][shared().rules.skills[skill as usize].pettype as usize]
}

impl Area {
    pub(crate) fn equip_cranebeak(&mut self) -> u32 {
        equip_unique(self, b"Cranebeak", 4)
    }

    /// Run the charged cast's summon and payment handlers at two nearby points.
    pub(crate) fn cast_cranebeak_ravens(&mut self, player: UnitId, axe: u32) -> [u32; 2] {
        let before = item_charges::charged_node(&self.st, player, RAVEN, axe).unwrap();
        let (x, y) = self.st.units[player as usize].pos;
        let pet_type = self.st.combat.rules.as_ref().unwrap().skills[RAVEN as usize].pettype as usize;
        let guids = self.with_ctx(|ctx| {
            ctx.st.combat.current_skill.insert(player, RAVEN);
            ctx.st.combat.current_owner.insert(player, (RAVEN, axe));
            let level = skill_level(ctx.st, ctx.u(player), RAVEN);
            assert_eq!(level, 8);
            [x + 3, x + 4].map(|tx| {
                ctx.st.combat.sorc.cursor.insert(player, (tx, y));
                assert!(ctx.druid_do(player, RAVEN, level));
                ctx.calculate_mana_use(player, RAVEN, level);
                *ctx.st.combat.summon.pets[&player][pet_type].pets.last().unwrap()
            })
        });
        assert_ne!(guids[0], guids[1]);
        assert_eq!(self.st.combat.summon.pets[&player][pet_type].pets, guids);
        assert_eq!(item_charges::charged_node(&self.st, player, RAVEN, axe).unwrap().charges, before.charges - 2);
        guids
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn equipment_alone_sets_single_and_full_pet_limits() {
    // Ravenlore grants a Druid skill. Dragonscale grants Hydra to a Paladin.
    for (class, name, slot, skill, cap) in [
        (5, b"Ravenlore".as_slice(), 1, RAVEN, 5),
        (3, b"Dragonscale".as_slice(), 5, HYDRA, 99),
    ] {
        let mut area = player(class);
        equip_unique(&mut area, name, slot);
        assert!(!area.st.combat.skill_levels.contains_key(&0));
        area.with_ctx(|ctx| ctx.update_pet_max(0, skill));
        assert_eq!(list(&area, skill).max, cap);
        area.with_ctx(|ctx| ctx.recalc_pet_limits(0));
        assert_eq!(list(&area, skill).max, cap);

        area.st.loot.as_mut().unwrap().inventory(0).items[0].mode = item_mode::CONTAINER;
        stats::sync_player(&mut area.st, 0, 0);
        area.with_ctx(|ctx| ctx.recalc_pet_limits(0));
        assert_eq!(list(&area, skill).max, 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charged_raven_cast_keeps_the_learned_limit_separate() {
    let mut area = player(5);
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.classes.extend(summon_tests::summon_classes().rules.iter().cloned());
    summon_tests::install_monstats(&mut area);
    area.st.combat.skill_levels.insert(0, [(RAVEN, 1)].into());
    let axe = area.equip_cranebeak();
    let [_, second] = area.cast_cranebeak_ravens(0, axe);
    // The learned entry trims immediately, before the charged entry raises the cap again.
    area.with_ctx(|ctx| ctx.recalc_pet_limits(0));
    assert_eq!(list(&area, RAVEN).pets, [second]);
    assert_eq!(list(&area, RAVEN).max, 5);
    area.with_ctx(|ctx| ctx.update_pet_max(0, RAVEN));
    assert_eq!(list(&area, RAVEN).max, 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn depleting_one_oak_sage_item_excludes_other_charges_until_full_refresh() {
    let mut area = player(0);
    let ring = equip_unique(&mut area, b"Nature's Peace", 6);
    let other = equip_unique(&mut area, b"Wisp", 7);
    let charges = item_charges::charged_node(&area.st, 0, OAK_SAGE, ring).unwrap().charges;
    area.with_ctx(|ctx| ctx.recalc_pet_limits(0));
    assert_eq!(list(&area, OAK_SAGE).max, 1);
    area.with_ctx(|ctx| {
        for _ in 0..charges {
            ctx.use_charged_skill_charge(0, OAK_SAGE, ring);
        }
    });
    assert_eq!(item_charges::charged_level(&area.st, 0, OAK_SAGE, other), Some(2));
    assert_eq!(list(&area, OAK_SAGE).max, 0);
    area.with_ctx(|ctx| ctx.recalc_pet_limits(0));
    assert_eq!(list(&area, OAK_SAGE).max, 1);
}
