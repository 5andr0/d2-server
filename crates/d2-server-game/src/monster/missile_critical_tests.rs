use super::*;

fn launch(owner: UnitId, crit: i8) -> (Area, u32) {
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.crit = crit;
    let mut area = Area::new(rules, &game, &[archer_spec()], &[monster]);
    area.st.combat.rules = Some(CombatRules {
        missiles: vec![MissileRow { vel: 16, range: 20, size: 1, hit_class: 3, ..Default::default() }],
        ..Default::default()
    });
    area.st.combat.game_seed.set(Seed::from_initial(7));
    let args = skill_sor::missile_args(0, 0, 1, None, (120, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    // A one-value range still consumes a draw on the missile.
    let flight = area.st.combat.flights.get_mut(&guid).unwrap();
    flight.stats.insert(cstat::MINDAMAGE, 256);
    flight.stats.insert(cstat::MAXDAMAGE, 257);
    (area, guid)
}

#[test]
fn monster_rolls_on_its_own_seed_only_for_nonzero_crit() {
    for (crit, roll, amount, class) in [(5, 4, 512, 0x13), (5, 5, 256, 3), (0, 4, 256, 3)] {
        let (mut area, guid) = launch(1, crit);
        area.st.units[1].seed = Seed::from_words(0, 100 + roll);
        let mut owner = area.st.units[1].seed.clone();
        if crit != 0 {
            owner.draw();
        }
        let mut missile = area.st.combat.flights[&guid].seed.clone();
        missile.draw();
        let game = area.st.combat.game_seed.read();
        let target = area.st.units[0].seed.clone();
        let hp = area.st.units[0].stat(stat::HITPOINTS);

        assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(0), false)), (1, true));
        assert_eq!(area.st.units[1].seed, owner);
        assert_eq!(area.st.combat.flights[&guid].seed, missile);
        assert_eq!(area.st.combat.game_seed.read(), game);
        assert_eq!(area.st.units[0].seed, target);
        assert_eq!(area.st.units[0].stat(stat::HITPOINTS), hp - amount);
        assert_eq!(area.st.units[0].last_hit_class, class);
        assert!(area.st.combat.overlays.is_empty());
    }
}

#[test]
fn player_and_freed_monster_do_not_roll_for_critical_damage() {
    for (owner, target, amount) in [(0, 1, 256), (1, 0, 0)] {
        let (mut area, guid) = launch(owner, 100);
        if owner == 1 {
            area.st.combat.summon.freed.insert(owner);
        }
        let seed = area.st.units[owner as usize].seed.clone();
        let mut missile = area.st.combat.flights[&guid].seed.clone();
        missile.draw();
        let hp = area.st.units[target as usize].stat(stat::HITPOINTS);
        assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(target), false)), (1, true));
        assert_eq!(area.st.units[owner as usize].seed, seed);
        assert_eq!(area.st.combat.flights[&guid].seed, missile);
        assert_eq!(area.st.units[target as usize].stat(stat::HITPOINTS), hp - amount);
        assert!(area.st.combat.overlays.is_empty());
    }
}

#[test]
fn block_prevents_life_loss_but_still_rolls_critical_after_merging_hit_class() {
    for (incoming, missile, class, overlay) in [(0, 3, 0x13, None), (0, 0x23, 0x23, Some(0x36)), (0x45, 3, 0x43, Some(0x36))] {
        let (mut area, guid) = launch(1, 100);
        area.st.combat.shields.push(0);
        area.st.units[0].set(stat::TOBLOCK, 75);
        area.st.units[0].seed = Seed::from_words(0, 7);
        let hp = area.st.units[0].stat(stat::HITPOINTS);
        let mut owner = area.st.units[1].seed.clone();
        owner.draw();
        let mut flight = area.st.combat.flights[&guid].clone();
        let seed = flight.seed.clone();
        flight.unit_flags = 3;
        flight.stats.insert(cstat::DAMAGE_FRAMERATE, 128);
        let row = MissileRow { hit_class: missile, ..Default::default() };
        let mut damage = Damage {
            hit_class: incoming, phys: 1, fire: 2, ltng: 3, mag: 4, cold: 5, pois: 6, burn: 7, pois_len: 8, ..Default::default()
        };
        assert!(area.with_ctx(|ctx| ctx.apply_missile_hit_damage(1, 0, &mut damage, &row, &mut flight)));
        assert_eq!(damage.result_flags, 0x4000);
        assert_eq!((damage.phys, damage.fire, damage.ltng, damage.mag, damage.cold, damage.pois), (2, 4, 6, 8, 10, 12));
        assert_eq!((damage.burn, damage.pois_len, damage.dmg_total), (7, 8, 0));
        assert_eq!((damage.hit_class, damage.hit_flags, damage.pierce_pct), (class, 0xA0, 128));
        assert_eq!(area.st.combat.overlays.get(&0).copied(), overlay);
        assert_eq!(area.st.units[0].stat(stat::HITPOINTS), hp);
        assert_eq!(area.st.units[0].last_attacker, None);
        assert_eq!(area.st.units[0].seed.words(), (7, 0));
        assert_eq!(area.st.units[1].seed, owner);
        assert_eq!(flight.seed, seed);
    }
}
