use super::*;

const FROZEN_ORB: usize = 260;
const ORB_BOLT: usize = 261;
const BLESSED_HAMMER: usize = 92;
const CHILLING_ARMOR: i32 = 60;

fn field() -> Area {
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let zombie = SpawnSpec { guid: ZOMBIE_GUID, x: 106, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut area = Area::new(monster_rules(12, [200; 3]), &game, &[archer_spec()], &[zombie]);
    area.st.combat.rules = Some(shared().rules.clone());
    area
}

fn launch(area: &mut Area, owner: UnitId, id: usize, skill: i32) -> u32 {
    let args = skill_sor::missile_args(id as i32, skill, 1, None, (120, 100));
    area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blessed_hammer_rerolls_magic_before_creature_bonuses() {
    use crate::monster::tables::flag;

    for kind in [None, Some(flag::L_UNDEAD), Some(flag::DEMON)] {
        let mut area = field();
        if let Some(bit) = kind {
            area.st.rules.class.flags[bit >> 3] |= 1 << (bit & 7);
        }
        let guid = launch(&mut area, 0, BLESSED_HAMMER, 112);
        let flight = area.st.combat.flights.get_mut(&guid).unwrap();
        flight.seed = Seed::from_words(0, 1);
        let mut seed = flight.seed.clone();
        let min = flight.stat(cstat::MAGICMINDAM);
        let span = flight.stat(cstat::MAGICMAXDAM) - min;
        let first = min + seed.draw_below(span) as i32;
        let second = min + seed.draw_below(span) as i32;
        assert_ne!(first, second);
        let expected = if kind.is_some() { second + second / 2 } else { second };
        let hp = area.st.units[1].stat(stat::HITPOINTS);
        assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(1), false)), (1, true));
        assert_eq!(area.st.combat.flights[&guid].seed, seed);
        assert_eq!(hp - area.st.units[1].stat(stat::HITPOINTS), expected);
        assert!(area.st.events.iter().any(|e| matches!(e,
            Event::Hit { attacker: 0, victim: 1, damage, .. } if *damage == expected
        )));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn physical_hammer_replaces_only_the_scaled_component() {
    use crate::monster::tables::flag;

    let mut area = field();
    area.st.rules.class.flags[flag::L_UNDEAD >> 3] |= 1 << (flag::L_UNDEAD & 7);
    let row = shared().rules.missiles[640];
    assert_eq!((row.srv_dmg_func, row.etype), (13, 0));
    let guid = launch(&mut area, 0, 640, -1);
    let mut flight = area.st.combat.flights[&guid].clone();
    flight.seed = Seed::from_words(0, 1);
    let mut seed = flight.seed.clone();
    let min = flight.stat(cstat::MINDAMAGE);
    let span = flight.stat(cstat::MAXDAMAGE) - min;
    assert!(span > 0);
    let rolled = min + seed.draw_below(span) as i32;
    // The new roll takes the missile's target bonus and then the row's undead bonus.
    flight.stats.insert(cstat::ITEM_UNDEADDAMAGE_PERCENT, 25);
    let physical = rolled + rolled / 4;
    area.st.units[0].set(cstat::DAMAGEPERCENT, 100);
    let mut damage = Damage { phys: 100, fire: 200, hit_flags: 0x20, ..Default::default() };
    area.with_ctx(|ctx| ctx.missile_damage_function(&mut flight, &row, 1, &mut damage));
    assert_eq!((damage.phys, damage.fire, damage.hit_flags), (physical + physical / 2, 200, 0x20));
    assert_eq!(flight.seed, seed);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn chilling_armor_checks_registration_without_suppressing_contact_or_just_hit() {
    for (owner, target) in [(0, 1), (1, 0)] {
        for registered in [false, true] {
            let mut area = field();
            // Make the same direct bolt reflectable and subject to NextDelay, without damage.
            let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[ORB_BOLT];
            row.flags |= 0x200 | 0x02;
            row.next_hit = true;
            row.next_delay = 7;
            let armor = area.with_ctx(|ctx| ctx.skill_row(CHILLING_ARMOR));
            area.with_ctx(|ctx| ctx.set_aura_events(target, CHILLING_ARMOR, 5, &armor));
            let guid = launch(&mut area, owner, ORB_BOLT, 64);
            if owner == 0 {
                if registered {
                    area.st.units[0].sync_player_room(None);
                } else {
                    area.remove_player(0);
                }
            } else {
                area.st.units[1].mode = mode::DEAD;
                if !registered {
                    area.st.combat.summon.freed.insert(1);
                }
            }
            // The retained slot has hostile alignment in both cases.
            assert!(area.with_ctx(|ctx| HitHost::can_attack(ctx, target, owner)));
            assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(target), false)), (2, true));
            let combat = &area.st.combat;
            assert_eq!(combat.flights[&guid].last_contact, Some(target));
            let victim = &area.st.units[target as usize];
            assert!(victim.state(STATE_JUSTHIT));
            let list = victim.states.by_state(STATE_JUSTHIT).unwrap();
            assert_eq!(victim.states.lists[list].timeout, area.st.frame as i32 + 7);
            assert!(matches!(combat.sorc.log.as_slice(),
                [skill_sor::SorcEvent::UnitEvent { kind: 0, unit, func: 1, result, .. }]
                    if *unit == target && *result == i32::from(registered)
            ));
            if registered {
                assert_eq!(combat.flights.len(), 2);
                let bolt = &combat.flights[&combat.missile_counter];
                assert_eq!((bolt.owner, bolt.missile, bolt.level), (target, armor.srvmissile[1] as usize, 5));
                assert_eq!(bolt.sp1, area.st.units[owner as usize].pos);
            } else {
                assert_eq!(combat.missile_counter, guid);
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn chilling_armor_rejects_a_missing_owner_slot_before_checking_hostility() {
    let mut area = field();
    area.st.combat.rules.as_mut().unwrap().missiles[ORB_BOLT].flags |= 0x200;
    let guid = launch(&mut area, 1, ORB_BOLT, 64);
    area.st.combat.flights.get_mut(&guid).unwrap().owner = UnitId::MAX;
    area.with_ctx(|ctx| {
        let armor = ctx.skill_row(CHILLING_ARMOR);
        ctx.set_aura_events(0, CHILLING_ARMOR, 5, &armor);
        assert_eq!(ctx.dispatch_sorc_events(0, 0, skill_sor::Other::Missile(guid), None), 0);
        assert_eq!(ctx.st.combat.missile_counter, guid);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn orb_bolt_keeps_flying_and_colliding_but_only_a_registered_caster_deals_damage() {
    let rows = &shared().rules.missiles;
    assert_eq!(rows[FROZEN_ORB].sub_missile[0], ORB_BOLT as i32);
    let row = &rows[ORB_BOLT];
    assert_eq!((row.srv_do_func, row.srv_hit_func, row.srv_dmg_func, row.skill), (1, 0, 0, 64));
    assert!(row.collide_kill && !row.to_hit);
    for departed in [true, false] {
        let mut area = field();
        let orb = launch(&mut area, 0, FROZEN_ORB, 64);
        // Advance the first eastbound bolt independently of the orb's later emissions.
        area.with_ctx(|ctx| ctx.missile_step(orb));
        let bolt = area.st.combat.missile_counter;
        assert_eq!(area.st.combat.flights[&bolt].missile, ORB_BOLT);
        area.with_ctx(|ctx| ctx.missile_step(bolt));
        let hp = area.st.units[1].stat(stat::HITPOINTS);
        if departed {
            area.remove_player(0);
        } else {
            area.st.units[0].mode = pmode::DEAD;
        }
        area.with_ctx(|ctx| ctx.missile_step(bolt));
        assert_eq!(area.st.combat.flights[&bolt].remaining, row.range - 2);
        for _ in 2..row.range {
            area.with_ctx(|ctx| ctx.missile_step(bolt));
            if !area.st.combat.flights.contains_key(&bolt) {
                break;
            }
        }
        assert!(matches!(area.st.combat.events.last(),
            Some(MissileEvent::Retire { guid, why: Retire::Hit { target: 1, landed: true }, .. }) if *guid == bolt
        ));
        let target = &area.st.units[1];
        if departed {
            assert_eq!(target.stat(stat::HITPOINTS), hp);
            assert_eq!((target.last_attacker, target.last_hit_class), (None, 0));
            assert!(!target.state(crate::monster::live::STATE_COLD));
            assert!(!area.st.events.iter().any(|e| matches!(e, Event::Hit { .. })));
        } else {
            assert!(target.stat(stat::HITPOINTS) < hp);
            assert_eq!(target.last_attacker, Some(0));
            assert!(area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, victim: 1, result, .. } if result & 1 != 0)));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ownerless_contact_rolls_missile_damage_and_reduces_only_non_hireling_armor() {
    for (class, reduction, expected) in [(5, -4, 8), (5, -20, 0), (271, -4, 12)] {
        let mut area = field();
        let guid = launch(&mut area, 0, ORB_BOLT, 64);
        area.remove_player(0);
        area.st.units[1].class_id = class;
        area.st.units[1].set(stat::ARMORCLASS, 12);
        let flight = area.st.combat.flights.get_mut(&guid).unwrap();
        flight.stats.insert(cstat::ITEM_DAMAGETARGETAC, reduction);
        // The cold roll precedes the damage guard, even for an orphaned bolt.
        let mut seed = flight.seed.clone();
        seed.draw();
        assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(1), false)), (2, true));
        let flight = &area.st.combat.flights[&guid];
        assert_eq!(flight.last_contact, Some(1));
        assert_eq!(flight.seed, seed);
        assert_eq!(area.st.units[1].stat(stat::ARMORCLASS), expected);
        assert_eq!(area.st.units[1].last_attacker, None);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departed_archer_cannot_roll_or_spend_pierce_on_contact() {
    let mut area = field();
    area.st.units[0].set(cstat::ITEM_PIERCE, 100);
    let guid = launch(&mut area, 0, missile::ARROW, 0);
    area.remove_player(0);
    let seed = area.st.units[0].seed.clone();
    assert_eq!(area.st.combat.flights[&guid].stat(cstat::PIERCE_IDX), 4);
    assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(1), false)), (2, false));
    assert_eq!(area.st.units[0].seed, seed);
    assert_eq!(area.st.combat.flights[&guid].stat(cstat::PIERCE_IDX), 4);
    assert_eq!(area.st.combat.flights[&guid].last_contact, Some(1));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn freed_monster_cannot_change_hit_flags_or_roll_knockback() {
    let mut area = field();
    area.with_ctx(|ctx| ctx.assign_minion_owner(1, Some(0), false, false));
    let guid = launch(&mut area, 1, ORB_BOLT, 64);
    let mut flight = area.st.combat.flights[&guid].clone();
    let seed = flight.seed.clone();
    let row = MissileRow { knockback: 100, ..shared().rules.missiles[ORB_BOLT] };
    let before = Damage { result_flags: 0x2000, hit_flags: 0x100, cold: 256, ..Default::default() };
    let mut damage = before.clone();
    // The minion would normally pass through its summoner. Its stale allegiance
    // cannot suppress contact after it has left the game.
    assert!(!area.with_ctx(|ctx| HitHost::can_attack(ctx, 1, 0)));
    area.st.combat.summon.freed.insert(1);
    assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(0), false)), (2, true));
    area.with_ctx(|ctx| ctx.apply_missile_hit_damage(1, 0, &mut damage, &row, &mut flight));
    assert_eq!(damage, before);
    assert_eq!(flight.seed, seed);
    assert_eq!(area.st.units[0].last_attacker, None);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn stale_owner_room_cannot_end_flight_but_projectile_town_still_can() {
    for (owner, id, skill) in [(0, ORB_BOLT, 64), (1, BLESSED_HAMMER, 112)] {
        let mut area = field();
        let guid = launch(&mut area, owner, id, skill);
        let flight = area.st.combat.flights[&guid].clone();
        let row = &shared().rules.missiles[id];
        area.st.map.add_room(RoomGrid::new(200, 200, 20, 20, true));
        area.st.units[owner as usize].room = Some(1);
        assert!(area.with_ctx(|ctx| ctx.town_blocks_missile(&flight, row)));
        if owner == 0 {
            area.remove_player(0);
            area.st.units[0].room = Some(1);
        } else {
            area.st.combat.summon.freed.insert(1);
        }
        assert!(!area.with_ctx(|ctx| ctx.town_blocks_missile(&flight, row)));
        area.st.map.rooms[0].town = true;
        assert!(area.with_ctx(|ctx| ctx.town_blocks_missile(&flight, row)));
    }
}
