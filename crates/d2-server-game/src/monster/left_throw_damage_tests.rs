use super::inventory_moves::{equipped, loot_area};
use super::*;

const BARBARIAN: i32 = 4;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn left_hand_throw_snapshots_the_javelin_and_keeps_equipment_bonuses_once() {
    let (mut area, ids) = loot_area(&[
        (b"hax ", |item| {
            equipped(4)(item);
            item.set(stat::STRENGTH, 3);
        }),
        (b"jav ", |item| {
            equipped(5)(item);
            item.set(cstat::QUANTITY, 20);
        }),
        (b"cap ", |item| {
            equipped(1)(item);
            item.set(cstat::DAMAGEPERCENT, 7);
        }),
    ]);
    let player = &mut area.st.units[0];
    player.class = BARBARIAN;
    player.class_id = BARBARIAN;
    player.set(stat::STRENGTH, 30);
    player.set(stat::DEXTERITY, 50);
    player.set_combat(cstat::DAMAGEPERCENT, 13);
    item_bridge::sync_arms(&mut area.st, 0);
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = BARBARIAN as u8;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    area.select_skill(0, skill::LEFT_HAND_THROW, true);
    area.player_skill_at(&game, 0, 110, 100);
    area.with_ctx(|ctx| {
        assert!(!ctx.unit_in_town(0));
        assert_eq!(ctx.st.combat.current_skill[&0], skill::LEFT_HAND_THROW);
        assert_eq!(ctx.active_weapon_guid(0), Some(ids[1]));
        assert!(ctx.bow_marker(0, 1, 0));
        let first = ctx.st.combat.missile_counter;
        let javelin = &ctx.st.combat.flights[&first];
        assert_eq!((javelin.skill, javelin.missile), (skill::LEFT_HAND_THROW, 1));
        let check = |ctx: &Ctx<'_>, guid| {
            let flight = &ctx.st.combat.flights[&guid];
            assert_eq!((flight.stat(cstat::MINDAMAGE), flight.stat(cstat::MAXDAMAGE)), (6 << 8, 14 << 8));
            // Javelins take 75% of each attribute, truncating each term separately.
            assert_eq!(flight.stat(cstat::DAMAGEPERCENT), 24 + 37 + 7 + 13);
            let player = ctx.u(0);
            assert_eq!((player.stat(stat::STRENGTH), player.stat(stat::DEXTERITY)), (33, 50));
            // The javelin's melee bounds stay active after launch, too.
            assert_eq!((player.stat(cstat::MINDAMAGE), player.stat(cstat::MAXDAMAGE)), (1, 5));
            assert_eq!((player.stat(cstat::ITEM_THROW_MINDAMAGE), player.stat(cstat::ITEM_THROW_MAXDAMAGE)), (6, 14));
        };
        check(ctx, first);
        // A second snapshot with the same active lists must not attach them again.
        let args = skill_sor::missile_args(1, skill::LEFT_HAND_THROW, 1, None, (110, 100));
        let next = ctx.creating_missile(0, &args).unwrap();
        check(ctx, next);
    });
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inventory.primary_weapon, Some(ids[0]));
    assert_eq!(inventory.items[1].stat(cstat::QUANTITY), 19);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn left_hand_throw_follows_reversed_arms_and_preserves_sword_handedness() {
    // Equipping the sword first makes it primary even in the left slot.
    let (mut area, ids) = loot_area(&[
        (b"2hs ", |item| equipped(5)(item)),
        (b"jav ", |item| {
            equipped(4)(item);
            item.set(cstat::QUANTITY, 20);
        }),
    ]);
    let player = &mut area.st.units[0];
    player.class = BARBARIAN;
    player.class_id = BARBARIAN;
    player.set(stat::STRENGTH, 60);
    player.set(stat::DEXTERITY, 40);
    player.room = Some(0);
    item_bridge::sync_arms(&mut area.st, 0);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.with_ctx(|ctx| {
        let sword = ctx.st.combat.arms[&0].other.as_ref().unwrap();
        let bounds = (sword.stat(cstat::MINDAMAGE) << 8, sword.stat(cstat::MAXDAMAGE) << 8);
        assert_ne!(bounds.0, sword.stat(cstat::SECONDARY_MINDAMAGE) << 8);
        ctx.st.combat.sorc.cursor.insert(0, (110, 100));
        ctx.st.combat.current_skill.insert(0, skill::LEFT_HAND_THROW);
        assert_eq!(ctx.active_weapon_guid(0), Some(ids[1]));
        assert!(ctx.left_hand_throw(0, skill::LEFT_HAND_THROW, 1));
        let first = ctx.st.combat.missile_counter;
        // The current skill, independently of the missile's skill tag, now selects
        // the sword. The opposite arm keeps the versatile sword one-handed.
        ctx.st.combat.current_skill.insert(0, skill::ATTACK);
        assert_eq!(ctx.active_weapon_guid(0), Some(ids[0]));
        let args = skill_sor::missile_args(1, skill::LEFT_HAND_THROW, 1, None, (110, 100));
        let next = ctx.creating_missile(0, &args).unwrap();
        let damage = |guid| {
            let flight = &ctx.st.combat.flights[&guid];
            (flight.stat(cstat::MINDAMAGE), flight.stat(cstat::MAXDAMAGE))
        };
        assert_eq!(damage(next), bounds);
        assert_eq!(damage(first), (6 << 8, 14 << 8));
    });
}
