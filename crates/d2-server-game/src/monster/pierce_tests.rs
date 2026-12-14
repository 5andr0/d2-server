use super::inventory_moves::{LOOT_SEED, carry, equipped, install_arms, loot_data};
use super::*;
use crate::egress::frame::Game;
use crate::item::affix::ModList;
use crate::item::ground::Loot;

/// A Sorceress with item Pierce alone.
fn piercing_bow(chance: i32) -> (Game, Area) {
    piercing_bow_for(1, chance)
}

/// The first zombie's footprint touches the arrow's line only at x=104.
/// The second covers x=105 through x=107.
fn piercing_bow_for(class: u8, chance: i32) -> (Game, Area) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = class;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let zombie = |guid, x, y| SpawnSpec { guid, x, y, seed: (1, 2), room: 0, class: None, creation_level: None };
    let spawns = [zombie(ZOMBIE_GUID, 104, 101), zombie(ZOMBIE_GUID + 1, 106, 100)];
    let mut area = Area::new(monster_rules(1, [40; 3]), &game, &[archer_spec()], &spawns);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    carry(&mut loot, b"sbw ", |bow| {
        equipped(4)(bow);
        bow.mods.push(ModList { flags: 0x40, state: 0, stats: vec![(cstat::ITEM_PIERCE << 16, chance)] });
    });
    carry(&mut loot, b"aqv ", |quiver| {
        equipped(5)(quiver);
        quiver.set(cstat::QUANTITY, 20);
    });
    area.st.loot = Some(loot);
    install_arms(&mut area);
    (game, area)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn learned_and_item_pierce_hit_two_targets_on_consecutive_game_frames() {
    let (mut game, mut area) = piercing_bow_for(0, 17);
    area.st.combat.skill_levels.insert(0, [(33, 1)].into());
    let quiver = area.st.combat.arms[&0].other.as_ref().unwrap().guid;
    let quantity = |area: &Area| area.st.loot.as_ref().unwrap().inventories[0].items[1].stat(cstat::QUANTITY);
    let life = |area: &Area| [1usize, 2].map(|i| area.st.units[i].stat(stat::HITPOINTS));
    let before = life(&area);

    // The second click arrives during windup. Its rolls (36, 40) give exactly
    // one pierce at 40%, while neither bonus alone would pass the first roll.
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID + 1);
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID + 1);
    assert_eq!(area.st.units[0].stat(cstat::SKILL_PIERCE), 23);
    assert_eq!(area.st.units[0].stat(cstat::ITEM_PIERCE), 17);
    assert_eq!(area.st.units[0].stat(cstat::PIERCE_IDX), 2);

    // The Amazon's short bow reaches animation frame 6 on game frame 7.
    let marker = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
    assert_eq!(marker, 7);
    for _ in 1..marker {
        area.game_loop(&mut game).unwrap();
        assert!(area.st.combat.flights.is_empty());
        assert_eq!(quantity(&area), 20);
        assert!(game.clients[0].queue.chain().is_empty());
    }
    area.game_loop(&mut game).unwrap();
    let guid = area.st.combat.missile_counter;
    let arrow = &area.st.combat.flights[&guid];
    assert_eq!((arrow.remaining, arrow.stat(cstat::PIERCE_IDX)), (40, 1));
    assert!(arrow.saved.is_empty());
    let update = update_item_stats(quiver, true, cstat::QUANTITY, 19, 0);
    assert_eq!(quantity(&area), 19);
    assert_eq!(game.clients[0].queue.chain().concat(), update);

    // Missile timers precede the player marker. The first step is one frame later.
    for x in 101..=103 {
        area.game_loop(&mut game).unwrap();
        assert_eq!(area.st.combat.flights[&guid].saved, [(x, 100)]);
        assert_eq!(life(&area), before);
    }
    area.game_loop(&mut game).unwrap();
    let arrow = &area.st.combat.flights[&guid];
    assert_eq!(arrow.saved, [(104, 100), (105, 100)]);
    assert_eq!((arrow.last_contact, arrow.stat(cstat::PIERCE_IDX)), (Some(1), 0));
    let first = life(&area);
    assert!(first[0] < before[0]);
    assert_eq!(first[1], before[1]);

    area.game_loop(&mut game).unwrap();
    let second = life(&area);
    assert_eq!(second[0], first[0]);
    assert!(second[1] < first[1]);
    assert!(area.st.combat.flights.is_empty());
    let impacts: Vec<_> = area.st.events.iter()
        .filter_map(|event| match *event {
            Event::Hit { frame, attacker: 0, victim, .. } => Some((frame, victim)),
            _ => None,
        })
        .collect();
    assert_eq!(impacts, [(11, 1), (12, 2)]);
    assert_eq!(
        area.st.combat.events,
        [
            MissileEvent::Launch { frame: 7, guid, owner: 0, missile: missile::ARROW, quantity: 19, aim: (106, 100) },
            MissileEvent::Retire { frame: 12, guid, cell: (106, 100), why: Retire::Hit { target: 2, landed: true } },
        ]
    );
    assert_eq!(quantity(&area), 19);
    assert_eq!(game.clients[0].queue.chain().concat(), update);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn item_pierce_uses_the_skill_click_index_and_resumes_next_frame() {
    let (game, mut area) = piercing_bow(40);
    assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID + 1).is_none());
    assert!(area.st.combat.ranged.contains(&0));
    assert_eq!(area.st.units[0].stat(cstat::ITEM_PIERCE), 40);
    assert_eq!(area.st.units[0].stat(cstat::SKILL_PIERCE), 0);
    assert_eq!(area.st.units[0].stat(cstat::PIERCE_IDX), 1);

    // An unselected hand, an unknown target and an out-of-range point do not count.
    area.player_right_skill_at(&game, 0, 110, 100);
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID + 2);
    area.player_skill_at(&game, 0, 151, 100);
    assert_eq!(area.st.units[0].stat(cstat::PIERCE_IDX), 1);

    // The animation is busy, but a valid second click still advances the seed.
    // Index 1 rolls 51. Index 2 rolls 36 then 40, so exactly one pierce succeeds.
    area.select_skill(0, skill::ATTACK, false);
    area.player_right_skill_at(&game, 0, 150, 100);
    assert_eq!(area.st.units[0].stat(cstat::PIERCE_IDX), 2);
    area.with_ctx(|ctx| assert!(ctx.bow_marker(0, 2, 0)));
    let guid = area.st.combat.missile_counter;
    let arrow = &area.st.combat.flights[&guid];
    assert_eq!((arrow.missile, arrow.stat(cstat::PIERCE_IDX)), (missile::ARROW, 1));

    let hp = |area: &Area, unit: usize| area.st.units[unit].stat(stat::HITPOINTS);
    let before = [hp(&area, 1), hp(&area, 2)];
    area.st.units[0].seed = Seed::from_initial(1);
    for _ in 0..4 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
    let arrow = &area.st.combat.flights[&guid];
    assert_eq!(arrow.saved, [(104, 100), (105, 100)]);
    assert_eq!((arrow.last_contact, arrow.stat(cstat::PIERCE_IDX)), (Some(1), 0));
    assert!(hp(&area, 1) < before[0]);
    assert_eq!(hp(&area, 2), before[1]);
    assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(1), false)), (1, false));
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert!(hp(&area, 2) < before[1]);
    assert!(!area.st.combat.flights.contains_key(&guid));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn item_pierce_requires_the_bonus_at_impact() {
    let (game, mut area) = piercing_bow(60);
    area.player_skill_at(&game, 0, 110, 100);
    area.with_ctx(|ctx| assert!(ctx.bow_marker(0, 2, 0)));
    let guid = area.st.combat.missile_counter;
    // Index 1 rolls 51, 31, 12, 93.
    assert_eq!(area.st.combat.flights[&guid].stat(cstat::PIERCE_IDX), 3);
    let bow = &mut area.st.loot.as_mut().unwrap().inventory(0).items[0];
    bow.mods.clear();
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(area.st.units[0].stat(cstat::ITEM_PIERCE), 0);
    area.st.units[0].seed = Seed::from_initial(1);
    assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(1), false)), (2, true));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn item_pierce_caps_at_four_and_a_missed_arrow_stops() {
    let (game, mut area) = piercing_bow(100);
    area.player_skill_at(&game, 0, 110, 100);
    area.with_ctx(|ctx| assert!(ctx.bow_marker(0, 2, 0)));
    let guid = area.st.combat.missile_counter;
    assert_eq!(area.st.combat.flights[&guid].stat(cstat::PIERCE_IDX), 4);
    // The attack roll is 99, above the hit chance cap.
    area.st.units[0].seed = Seed::from_initial(5);
    for _ in 0..4 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
    assert!(!area.st.combat.flights.contains_key(&guid));
    assert!(matches!(
        area.st.combat.events.last(),
        Some(MissileEvent::Retire { why: Retire::Hit { target: 1, landed: false }, .. })
    ));
}
