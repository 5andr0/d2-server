//! Physical arm order, attack range and missiles with installed equipment.

use super::inventory_moves::{LOOT_SEED, carry, equipped, install_arms, loot_data};
use super::*;
use crate::item::equip::{Wearer, equip_action};
use crate::item::generate::flag;
use crate::item::ground::Loot;
use crate::item::walk::WalkAction;

fn field(class: u8, load: impl FnOnce(&mut Loot)) -> (Game, Area) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = class;
    client.room = Some(0);
    client.level = 90;
    let game = Game { clients: vec![client], ..Default::default() };
    let player = PlayerSpec { strength: 200, dexterity: 200, ..archer_spec() };
    let target = SpawnSpec { guid: ZOMBIE_GUID, x: 110, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut area = Area::new(monster_rules(1, [8; 3]), &game, &[player], &[target]);
    area.st.combat.level_id = 2;
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    load(&mut loot);
    area.st.loot = Some(loot);
    install_arms(&mut area);
    (game, area)
}

fn shoot(game: &Game, area: &mut Area, point: bool, missile_id: usize, remaining: i32) {
    if point {
        area.select_skill(0, skill::ATTACK, false);
        area.player_skill_at_hand(game, 0, false, 110, 100);
    } else {
        assert!(area.player_attack_hand(game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    }
    assert_eq!(area.st.units[0].target, (!point).then_some(1));
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
    assert!(area.st.units[0].combat_queue.is_empty());
    assert!(area.st.combat.ranged.contains(&0));
    assert!(area.st.combat.events.is_empty());
    let end = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM);
    assert!(end > area.st.frame as i32);
    while area.st.frame < end as u32 && area.st.combat.events.is_empty() {
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    }
    let [MissileEvent::Launch { owner: 0, missile, quantity, aim: (110, 100), .. }] = area.st.combat.events.as_slice() else {
        panic!("unexpected attack events: {:?}", area.st.combat.events);
    };
    assert_eq!((*missile, *quantity), (missile_id, remaining));
}

fn druid_archer(bow: &[u8; 4], ammo: &[u8; 4], bow_slot: u8) -> (Game, Area) {
    let (game, mut area) = field(5, |loot| {
        carry(loot, bow, equipped(bow_slot));
        carry(loot, ammo, |item| {
            equipped(if bow_slot == 4 { 5 } else { 4 })(item);
            item.set(cstat::QUANTITY, 20);
        });
    });
    area.st.rules.states = super::sorc::installed_states().clone();
    assert!(area.st.combat.arms[&0].drawn_bow().is_some());
    (game, area)
}

fn finish_without_shooting(area: &mut Area) {
    let end = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM);
    assert!(end > area.st.frame as i32);
    while area.st.frame < end as u32 {
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    }
    assert!(area.st.combat.events.is_empty());
    assert!(area.st.combat.flights.is_empty());
    assert_eq!(area.st.loot.as_ref().unwrap().inventories[0].items[1].stat(cstat::QUANTITY), 20);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_only_forms_refuse_empty_points_and_approach_with_either_bow_arm() {
    for (skill_id, animation) in [(223, b"40A1"), (228, b"TGA1")] {
        for (bow, ammo) in [(b"sbw ", b"aqv "), (b"lxb ", b"cqv ")] {
            for slot in [4, 5] {
                let (mut game, mut area) = druid_archer(bow, ammo, slot);
                assert!(area.with_ctx(|ctx| ctx.druid_do(0, skill_id, 1)));
                area.select_skill(0, skill::ATTACK, false);
                area.player_skill_at_hand(&game, 0, false, 105, 100);
                assert!(area.st.events.ends_with(&[
                    Event::Mode { frame: area.st.frame, unit: 0, mode: pmode::ATTACK1 },
                    Event::Mode { frame: area.st.frame, unit: 0, mode: pmode::NEUTRAL },
                ]));
                assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
                assert_eq!(area.st.units[0].target, None);
                assert!(!area.st.combat.current_skill.contains_key(&0));
                assert!(!area.st.combat.ranged.contains(&0));
                for event in [EVENT_MODE_CHANGE, EVENT_END_ANIM] {
                    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, event), 0);
                }

                let order = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
                assert_eq!(order.action, WalkAction::Skill { id: skill::ATTACK, left: true });
                area.st.units[1].pos = (102, 100);
                area.retry_interact(&mut game, order);
                assert_eq!(area.st.combat.current_skill[&0], skill::ATTACK);
                assert_eq!(area.st.units[0].target, Some(1));
                assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
                assert!(area.st.units[0].anim.record.name.starts_with(animation));
                assert!(!area.st.combat.ranged.contains(&0));
                finish_without_shooting(&mut area);
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bow_release_rechecks_the_current_form() {
    let (game, mut human) = druid_archer(b"sbw ", b"aqv ", 5);
    shoot(&game, &mut human, true, missile::ARROW, 19);
    for state in [139, 140] {
        let (game, mut area) = druid_archer(b"sbw ", b"aqv ", 5);
        area.player_skill_at(&game, 0, 105, 100);
        assert!(area.st.combat.ranged.contains(&0));
        assert!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE) > 0);
        area.with_ctx(|ctx| ctx.set_state(0, state, true));
        finish_without_shooting(&mut area);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn either_arm_fires_at_units_and_points_and_spends_the_matching_quiver() {
    let wearer = Wearer { class_id: 0, strength: 200, dexterity: 200, level: 90, weapon_req_percent: 0, expansion: true };
    for (code, ammo, class, missile) in [(b"sbw ", b"aqv ", 1, missile::ARROW), (b"lxb ", b"cqv ", 7, missile::BOLT)] {
        for (bow_slot, ammo_slot) in [(4, 5), (5, 4)] {
            for point in [false, true] {
                let (game, mut area) = field(0, |loot| {
                    carry(loot, code, equipped(bow_slot));
                    carry(loot, ammo, |item| {
                        equipped(ammo_slot)(item);
                        item.set(cstat::QUANTITY, 20);
                    });
                    let items = &loot.inventories[0].items;
                    assert_eq!(equip_action(&loot.data.tables, ammo_slot, &items[1], &items[..1], &wearer), 1);
                    assert_eq!(equip_action(&loot.data.tables, bow_slot, &items[0], &items[1..], &wearer), 1);
                });
                let arms = &area.st.combat.arms[&0];
                assert_eq!(arms.weapon_anim_class, class);
                let bow = arms.drawn_bow().unwrap();
                let quiver = if ammo_slot == 4 { &arms.weapon } else { &arms.other };
                let quiver = quiver.as_ref().unwrap();
                assert_eq!(quiver.profile.component, 16);
                let (weapon_guid, ammo_guid) = (bow.guid, quiver.guid);
                assert_eq!(area.with_ctx(|ctx| ctx.active_weapon_guid(0)), Some(weapon_guid));
                shoot(&game, &mut area, point, missile, 19);
                let items = &area.st.loot.as_ref().unwrap().inventories[0].items;
                assert_eq!((items[0].guid, items[0].body_loc), (weapon_guid, bow_slot));
                assert_eq!((items[1].guid, items[1].body_loc, items[1].stat(cstat::QUANTITY)), (ammo_guid, ammo_slot, 19));
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_ammunition_tops_up_the_worn_quiver_before_release() {
    use crate::item::pickup::{Status, UNIT_ITEM};

    for (bow, ammo, slot, other, missile) in [(b"sbw ", b"aqv ", 4, 5, missile::ARROW), (b"lxb ", b"cqv ", 5, 4, missile::BOLT)] {
        let (mut game, mut area) = field(0, |loot| {
            carry(loot, bow, equipped(slot));
            carry(loot, ammo, |item| {
                equipped(other)(item);
                item.set(cstat::QUANTITY, 1);
            });
        });
        let loot = area.st.loot.as_mut().unwrap();
        let quiver = loot.inventory(0).items[1].guid;
        let ground = loot.place(&mut area.st.map, *ammo, (100, 102), 0, true, None).unwrap();
        let index = loot.find(ground).unwrap();
        loot.items[index].item.set(cstat::QUANTITY, 9);
        assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), ground, false), Some(Status::Ok));
        let loot = area.st.loot.as_mut().unwrap();
        assert!(loot.find(ground).is_none());
        assert_eq!(loot.inventory(0).items[1].stat(cstat::QUANTITY), 10);

        shoot(&game, &mut area, slot == 4, missile, 9);
        let [(0, packet)] = area.st.combat.direct.as_slice() else { panic!("expected one owner update") };
        let update = d2_gs::item_commands::parse_item_stat(packet).unwrap();
        assert_eq!((update.item.0, update.stat, update.value), (quiver, 70, 9));
        assert!(area.st.combat.reloads.is_empty());
        let worn = &area.st.loot.as_ref().unwrap().inventories[0].items[1];
        assert_eq!((worn.guid, worn.stat(cstat::QUANTITY)), (quiver, 9));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn telekinesis_supplies_the_worn_quiver_before_release() {
    use super::inventory_moves::stored;
    use super::skill_base::WorldSkillUse::Pickup;
    use crate::item::generate::mode as imode;
    use crate::item::pickup::UNIT_ITEM;

    const TELEKINESIS: i32 = 43;
    for (bow, ammo, missile, capacity) in [(b"sbw ", b"aqv ", missile::ARROW, 350), (b"lxb ", b"cqv ", missile::BOLT, 250)] {
        for (initial, loaded, leftover) in [(1, 10, 0), (capacity - 1, capacity, 8), (0, 9, 0)] {
            let mut quiver = None;
            let (mut game, mut area) = field(1, |loot| {
                carry(loot, bow, equipped(4));
                if initial > 0 {
                    quiver = Some(carry(loot, ammo, |item| {
                        equipped(5)(item);
                        item.set(cstat::QUANTITY, initial);
                    }));
                }
                if leftover > 0 {
                    // Block every three-cell vertical space without adding another stack of ammunition.
                    for x in 0..10 {
                        carry(loot, b"hp1 ", stored(x, 1, None));
                    }
                }
            });
            let loot = area.st.loot.as_mut().unwrap();
            let ground = loot.place(&mut area.st.map, *ammo, (100, 105), 0, true, None).unwrap();
            let index = loot.find(ground).unwrap();
            assert!(loot.data.tables.is_a(loot.items[index].item.class_id, 56));
            loot.items[index].item.set(cstat::QUANTITY, 9);
            let expected = quiver.unwrap_or(ground);

            let vitals = game.clients[0].unit.as_mut().unwrap();
            vitals.mana = 100 << 8;
            vitals.max_mana = vitals.mana;
            area.st.combat.skill_levels.insert(0, [(TELEKINESIS, 1)].into());
            area.select_skill(0, TELEKINESIS, false);
            assert!(area.player_attack_hand(&game, 0, 0x0D, u32::from(UNIT_ITEM), ground).is_none());
            assert_eq!(area.st.units[0].mode, pmode::CAST);
            let end = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM);
            assert!(end > area.st.frame as i32);
            while area.st.frame < end as u32 {
                area.st.frame += 1;
                game.frame = area.st.frame;
                area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
                if !area.st.combat.world_skill_uses.is_empty() {
                    assert_eq!(area.st.combat.world_skill_uses.as_slice(), &[(0, Pickup(ground))]);
                    area.telekinesis_picks(&mut game);
                }
            }
            let loot = area.st.loot.as_ref().unwrap();
            let remaining = loot.find(ground).map(|i| loot.items[i].item.stat(cstat::QUANTITY));
            assert_eq!(remaining, (leftover > 0).then_some(leftover));
            let check_worn = |area: &Area, quantity| {
                let items = &area.st.loot.as_ref().unwrap().inventories[0].items;
                let worn = items.iter().find(|item| item.mode == imode::EQUIPMENT && item.body_loc == 5).unwrap();
                assert_eq!((worn.guid, worn.stat(cstat::QUANTITY)), (expected, quantity));
            };
            check_worn(&area, loaded);
            shoot(&game, &mut area, true, missile, loaded - 1);
            assert_eq!(area.st.combat.flights.len(), 1);
            check_worn(&area, loaded - 1);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn either_arm_fires_magic_arrows_without_a_quiver_only_with_the_modifier() {
    use crate::item::{affix, drop::quality};

    let data = loot_data();
    let (index, row) = data.tables.uniques.iter().enumerate().find(|(_, r)| r.name.as_slice() == b"Witherstring").unwrap();
    for slot in [4, 5] {
        for point in [false, true] {
            let (game, mut area) = field(0, |loot| {
                carry(loot, &row.code.to_le_bytes(), |item| {
                    equipped(slot)(item);
                    item.mods.clear();
                    item.quality = quality::UNIQUE;
                    item.file_index = index as i32;
                    affix::apply_affix_stats(&data.tables, item, 3, None);
                });
            });
            assert_eq!(area.st.combat.arms[&0].drawn_bow().unwrap().stat(cstat::ITEM_MAGICARROW), 3);
            shoot(&game, &mut area, point, missile::MAGIC_ARROW, -1);
            assert!(area.st.combat.direct.is_empty());

            let (game, mut area) = field(0, |loot| {
                carry(loot, &row.code.to_le_bytes(), equipped(slot));
            });
            assert_eq!(area.st.combat.arms[&0].weapon_anim_class, 1);
            if point {
                area.player_skill_at_hand(&game, 0, true, 110, 100);
            } else {
                assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
            }
            assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
            assert!(!area.st.combat.ranged.contains(&0));
            assert!(area.st.combat.events.is_empty());
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_still_approaches_and_unusable_bows_do_not_set_the_class() {
    for (weapon, shield) in [(4, 5), (5, 4)] {
        let (game, mut area) = field(0, |loot| {
            carry(loot, b"buc ", equipped(shield));
            carry(loot, b"hax ", equipped(weapon));
        });
        assert_eq!(area.st.combat.arms[&0].weapon_anim_class, 2);
        let pending = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
        assert_eq!(pending.action, WalkAction::Skill { id: skill::ATTACK, left: true });
        assert!(!area.st.combat.ranged.contains(&0));
        for invalid in [flag::BROKEN, flag::DISABLED] {
            let (_, area) = field(0, |loot| {
                carry(loot, b"sbw ", |item| {
                    equipped(weapon)(item);
                    item.flags |= invalid;
                });
                carry(loot, b"aqv ", equipped(shield));
            });
            assert_eq!(area.st.combat.arms[&0].weapon_anim_class, 0);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn barbarian_animation_follows_primary_without_swapping_physical_slots() {
    let (_, mut area) = field(4, |loot| {
        carry(loot, b"dgr ", equipped(5));
        carry(loot, b"hax ", equipped(4));
    });
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    let (left, right) = (inventory.items[0].guid, inventory.items[1].guid);
    assert_eq!(inventory.primary_weapon, Some(left));
    for (primary, code) in [(Some(left), "1ST"), (Some(right), "1JS"), (None, "1JS")] {
        area.st.loot.as_mut().unwrap().inventory(0).primary_weapon = primary;
        item_bridge::sync_arms(&mut area.st, 0);
        let arms = &area.st.combat.arms[&0];
        assert_eq!(WEAPON_CLASSES[arms.weapon_anim_class as usize], code);
        assert!(arms.attack.name.starts_with(format!("BAA1{code}").as_bytes()));
        assert_eq!(arms.weapon.as_ref().unwrap().guid, right);
        assert_eq!(arms.other.as_ref().unwrap().guid, left);
    }
}
