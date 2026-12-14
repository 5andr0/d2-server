use super::inventory_moves::{carry, equipped, item_packets, loot_area};
use super::*;
use d2_items::items::ItemAction;

const BARBARIAN: i32 = 4;

#[derive(Clone, Copy, Debug)]
enum Target {
    Point,
    Unit,
}

/// Equip the javelin first, then an axe in the opposite arm. Use a distinct
/// to-hit bonus to identify the throwing weapon even after its last use.
fn loadout(slot: u8, quantity: i32, axe: &[u8; 4]) -> (Area, Game, u32, u32) {
    let (mut area, _) = loot_area(&[]);
    let loot = area.st.loot.as_mut().unwrap();
    let primary = carry(loot, b"jav ", |item| {
        equipped(slot)(item);
        item.set(cstat::QUANTITY, quantity);
    });
    let secondary = carry(loot, axe, |item| {
        equipped(if slot == 4 { 5 } else { 4 })(item);
        if axe == b"tax " {
            item.set(cstat::QUANTITY, 12);
        }
    });
    assert_eq!(loot.inventory(0).primary_weapon, Some(primary));
    let player = &mut area.st.units[0];
    player.class = BARBARIAN;
    player.class_id = BARBARIAN;
    player.set(stat::STRENGTH, 40);
    player.set(stat::DEXTERITY, 50);
    player.set_combat(layer(profile(shared(), b"jav").item_type, cstat::ITEM_THROWN_BONUS), 17);
    item_bridge::sync_arms(&mut area.st, 0);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client, observer_client(0xFFFF).client], ..Default::default() };
    game.clients[0].class = BARBARIAN as u8;
    for client in &mut game.clients {
        client.room = Some(1);
    }
    area.add_player(&game, &observer_spec(), &[]);
    (area, game, primary, secondary)
}

fn launch(area: &mut Area, game: &Game, target: Target, skill_id: i32, stack: u32, remaining: i32) -> u32 {
    area.select_skill(0, skill_id, true);
    let (cast, aim) = match target {
        Target::Point => {
            area.player_skill_at(game, 0, 110, 100);
            let cast = CastPacket::AtPoint {
                queued: false, unit_type: UNIT_PLAYER as u8, unit_id: ARCHER_GUID,
                skill: skill_id as u32, level: 1, x: 110, y: 100, item_effect: 0,
            };
            (cast, (110, 100))
        }
        Target::Unit => {
            area.player_attack(game, 0, UNIT_MONSTER, ZOMBIE_GUID);
            let cast = CastPacket::OnUnit {
                queued: false, unit_type: UNIT_PLAYER as u8, unit_id: ARCHER_GUID,
                skill: skill_id as u16, level: 1, target_type: UNIT_MONSTER as u8, target_id: ZOMBIE_GUID, item_effect: 0,
            };
            (cast, (102, 100))
        }
    };
    let player = &area.st.units[0];
    assert_eq!(player.mode, if skill_id == skill::THROW { pmode::THROW } else { pmode::SKILL4 }, "{target:?}");
    assert!(player_parts(&area.st, game, 0, player).mode.is_empty());
    let seen = player_parts(&area.st, game, 1, player);
    assert_eq!(seen.mode, [cast.encode()]);
    assert!(seen.items.is_empty());
    assert!(area.st.combat.direct.is_empty() && area.st.combat.events.is_empty());
    // Drive the action marker directly so the checks are independent of animation timing.
    area.with_ctx(|ctx| {
        assert_eq!(ctx.active_weapon_guid(0), Some(stack));
        assert!(ctx.bow_marker(0, 1, 0));
    });
    let combat = &area.st.combat;
    let [MissileEvent::Launch { guid, owner: 0, quantity, aim: actual, .. }] = combat.events.as_slice() else {
        panic!("expected one launch, got {:?}", combat.events);
    };
    assert_eq!((*quantity, *actual), (remaining, aim));
    assert_eq!(combat.flights[guid].skill, skill_id);
    let spent = update_item_stats(stack, true, cstat::QUANTITY, remaining as u32, 0);
    assert_eq!(combat.direct.first(), Some(&(0, spent)));
    assert!(combat.direct.iter().all(|(client, _)| *client == 0));
    *guid
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hand_axe_does_not_block_primary_javelin() {
    for slot in [4, 5] {
        for target in [Target::Point, Target::Unit] {
            let (mut area, game, primary, _) = loadout(slot, 3, b"hax ");
            let guid = launch(&mut area, &game, target, skill::THROW, primary, 2);
            let flight = &area.st.combat.flights[&guid];
            assert_eq!((flight.missile, flight.tohit), (1, 17));
            assert_eq!((flight.stat(cstat::MINDAMAGE), flight.stat(cstat::MAXDAMAGE)), (6 << 8, 14 << 8));
            let inventory = area.st.loot.as_mut().unwrap().inventory(0);
            assert_eq!(inventory.primary_weapon, Some(primary));
            assert_eq!(inventory.items[0].stat(cstat::QUANTITY), 2);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn two_stacks_throw_complementary_missiles() {
    let axe = profile(shared(), b"tax");
    assert_ne!(axe.missile_type, 1);
    for slot in [4, 5] {
        for target in [Target::Point, Target::Unit] {
            for skill_id in [skill::THROW, skill::LEFT_HAND_THROW] {
                let (mut area, game, primary, secondary) = loadout(slot, 3, b"tax ");
                let (stack, remaining, missile, bonus, quantities) = if skill_id == skill::THROW {
                    (primary, 2, 1, 17, (2, 12))
                } else {
                    (secondary, 11, axe.missile_type as usize, 0, (3, 11))
                };
                let guid = launch(&mut area, &game, target, skill_id, stack, remaining);
                let flight = &area.st.combat.flights[&guid];
                assert_eq!((flight.missile, flight.tohit), (missile, bonus));
                let inventory = area.st.loot.as_mut().unwrap().inventory(0);
                assert_eq!(inventory.primary_weapon, Some(primary));
                assert_eq!((inventory.items[0].stat(cstat::QUANTITY), inventory.items[1].stat(cstat::QUANTITY)), quantities);
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn last_javelin_keeps_its_missile_and_bonus_as_the_axe_becomes_primary() {
    let axe = profile(shared(), b"tax");
    for slot in [4, 5] {
        for target in [Target::Point, Target::Unit] {
            let (mut area, game, primary, secondary) = loadout(slot, 1, b"tax ");
            let guid = launch(&mut area, &game, target, skill::THROW, primary, 0);
            let flight = &area.st.combat.flights[&guid];
            // Missile type and bonus belong to the javelin. Damage reads the
            // active lists after payment, when the axe has become primary.
            assert_eq!((flight.missile, flight.tohit), (1, 17));
            assert_eq!(
                (flight.stat(cstat::MINDAMAGE), flight.stat(cstat::MAXDAMAGE)),
                (axe.min_mis_dam << 8, axe.max_mis_dam << 8)
            );
            let inventory = area.st.loot.as_mut().unwrap().inventory(0);
            assert_eq!(inventory.primary_weapon, Some(secondary));
            assert_eq!(inventory.items.len(), 1);
            assert_eq!((inventory.items[0].guid, inventory.items[0].stat(cstat::QUANTITY)), (secondary, 12));
            let player = &area.st.units[0];
            assert_eq!(player.mode, pmode::NEUTRAL);
            let seen = player_parts(&area.st, &game, 1, player);
            let actions = item_packets(&seen.items);
            assert_eq!(actions.len(), 1);
            assert_eq!((actions[0].action, actions[0].item), (ItemAction::Unequip, primary));
        }
    }
}
