use super::*;
use crate::live_handoff::LiveGame;
use crate::path::CollisionMap;

#[test]
#[ignore = "requires an installed D2R data root via D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_holy_bolt_and_foh_check_each_contact_and_reroll_magic() {
    for root in env::split_paths(&env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").unwrap()) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&root).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        let launch = |class: i32, missile: i32, skill: i32| {
            let config = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
            let rules = combat.summon.classes.as_ref().unwrap().rules(class, config).unwrap();
            assert!(rules.native_d2r);
            let mut caster = placed_archer();
            caster.class = 3;
            caster.room = Some(0);
            let mut ally = observer_client(0xffff).client;
            ally.room = Some(0);
            let game = Game { clients: vec![caster, ally], ..Default::default() };
            let spawns = [98, 102].map(|x| SpawnSpec {
                guid: ZOMBIE_GUID + x as u32, x, y: 100, seed: (17, 666), room: 0, class: None, creation_level: None,
            });
            let mut map = CollisionMap::default();
            map.add_room(RoomGrid::new(64, 64, 96, 80, false));
            map.adjacent = vec![vec![0]];
            let mut a = Area::with_map(rules, vec![], &game, &[archer_spec(), observer_spec()], &spawns, Default::default(), map);
            a.st.combat.rules = Some(combat.clone());
            a.st.combat.parties.insert(0, 1);
            a.st.combat.parties.insert(1, 1);
            a.st.combat.set_player_skill(0, skill, 1);
            for u in &mut a.st.units[1..] {
                u.set(stat::MAXHP, 1000 << 8);
                u.set(stat::HITPOINTS, 500 << 8);
            }
            let args = skill_sor::missile_args(missile, skill, 1, None, (120, 100));
            let guid = a.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
            let flight = a.st.combat.flights.get_mut(&guid).unwrap();
            flight.seed = Seed::from_words(0, 17);
            flight.stats.insert(cstat::MAGICMINDAM, 256);
            flight.stats.insert(cstat::MAGICMAXDAM, 512);
            flight.stats.insert(cstat::PASSIVE_MAG_MASTERY, 0);
            (a, guid)
        };
        for (missile, skill) in [(55, 101), (234, 121)] {
            // Undead and demons are both eligible. Passing through the last
            // victim cannot spend another roll until the contact changes.
            for class in [5, 19] {
                let (mut area, guid) = launch(class, missile, skill);
                let mut seed = area.st.combat.flights[&guid].seed.clone();
                for target in [2, 3] {
                    let before = area.st.units[target].stat(stat::HITPOINTS);
                    let _initial = seed.draw_below(256);
                    let expected = 256 + seed.draw_below(256) as i32;
                    assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(target as UnitId), false)), (1, true));
                    assert_eq!(before - area.st.units[target].stat(stat::HITPOINTS), expected, "{missile}/{class}");
                    assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(target as UnitId), false)), (1, false));
                    assert_eq!(area.st.combat.flights[&guid].seed, seed);
                }
                assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { what: "Missile server damage function", .. })));
            }

            let (mut area, guid) = launch(63, missile, skill);
            let mut f = area.st.combat.flights[&guid].clone();
            let mut row = area.with_ctx(|ctx| ctx.missile_row(missile as usize)).unwrap();
            assert_eq!((row.srv_hit_func, row.srv_dmg_func, row.hit_par2, row.hit_par3), (7, 15, 3, 0));
            assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, Some(2))), Some(4));
            assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(2), false)), (1, true));
            assert_eq!(area.st.units[2].stat(stat::HITPOINTS), 500 << 8);
            assert_eq!(area.st.combat.flights[&guid].seed, f.seed);

            // Nonmatching targets take the configured percentage when positive.
            row.d_param[0] = 50;
            let mut expected = f.seed.clone();
            let owner_seed = area.st.units[0].seed.clone();
            let mut d = Damage { phys: 321, mag: 777, fire: 123, hit_flags: 4, ..Damage::default() };
            area.with_ctx(|ctx| {
                assert_eq!(ctx.heal_target(guid, &f, &row, Some(2)), 2);
                ctx.missile_damage_function(&mut f, &row, 2, &mut d);
            });
            assert_eq!(d.mag, (256 + expected.draw_below(256) as i32) / 2);
            assert_eq!((d.phys, d.fire, d.hit_flags), (321, 123, 4));
            assert_eq!(f.seed, expected);
            assert_eq!(area.st.units[0].seed, owner_seed);

            // Holy Bolt heals an ally, an owned summon and an ally's summon.
            // The child bolt from Fist of the Heavens has neither target flag.
            let (mut area, guid) = launch(63, missile, skill);
            area.with_ctx(|ctx| {
                ctx.assign_minion_owner(2, Some(0), false, false);
                ctx.assign_minion_owner(3, Some(1), false, false);
            });
            for target in [1, 2, 3] {
                area.st.units[target].set(stat::HITPOINTS, (1000 << 8) - 1);
                assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(target as UnitId), false)), (1, true));
                let missing = (1000 << 8) - area.st.units[target].stat(stat::HITPOINTS);
                assert_eq!(missing, i32::from(missile == 234), "{missile}/{target}");
            }
        }
    }
}
