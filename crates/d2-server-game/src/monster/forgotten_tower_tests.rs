//! The generated fifth cellar, from the Countess's population hooks through the last chest sound.

use std::{path::PathBuf, sync::Arc};

use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket};

use crate::{
    character::live_world::live_quest_view,
    data_source::DataSource,
    egress::{frame::{self, Client, Game, NO_PARTY, STATE_IN_GAME}, vitals::PlayerVitals},
    item::{drop_spot, generate::stat as item_stat, ground::{Loot, LootData}},
    live_handoff::LiveGame,
    monster::{
        ai::{UNIT_MONSTER, mode},
        damage::Damage,
        live::{
            Area, Event, PlayerSpec, stat,
            combat::{MissileEvent, cell, item_events::STATE_CORPSE_NOSELECT, missile_extra::TowerChestEffect, summon::montype},
        },
    },
    object_timers::slot,
    preset_resources::act1_town::moor_border::room_population::{OBJECT, PopulationStart},
    quest::{Quests, Request, ev, int, qs, real, session::take_requests, unit},
    seed::Seed,
    unit_timers::TimerFamily,
    world::{act45_live, generated::{TOWN_LEVEL, World, WorldSource}, host, object_effects},
};

const CELLAR: i32 = 25;
const CHEST: i32 = 371;
const SPAWNER: usize = 332;
const HP: u32 = u32::from_le_bytes(*b"hp1 ");
const MP: u32 = u32::from_le_bytes(*b"mp1 ");
const GOLD: u32 = u32::from_le_bytes(*b"gld ");

fn populate(world: &mut World<'_>, data: &mut DataSource, loot: Arc<LootData>) -> (Area, Game, u32) {
    let mut map = world.map.take().unwrap();
    let mut quests = Quests::new(7, true, 0);
    let mut game = Game::default();
    let mut specs = Vec::new();
    let mut seeds = Vec::new();
    // Two new recipients share a unit-table bucket. The newer player precedes the killer.
    // A previous finisher can see the chest. Only one of the two in town is in the killer's party.
    let players = [(1, 7, CELLAR), (129, NO_PARTY, CELLAR), (2, 7, CELLAR), (3, 7, TOWN_LEVEL), (4, NO_PARTY, TOWN_LEVEL)];
    world.add_players(players.len());
    for (client, (guid, party, level)) in players.into_iter().enumerate() {
        let mut record = [0; 48];
        if client == 1 {
            record[real::TOWER as usize] = 1 << qs::REWARD_AWAITS;
        } else if client == 2 {
            record[real::TOWER as usize] = 1 << qs::COMPLETED;
        }
        let player = quests.add_player(client, guid, 0, party, record);
        seeds.push(Seed::from_initial(guid));
        quests.on_player_join(player, 0, &mut seeds);
        quests.players[player].level = Some(level);
        specs.push(PlayerSpec {
            client, strength: 30, dexterity: 25, armor_class: 10, tohit: 10, tohit_factor: 5,
            seed: seeds[client].words(), vitality: 25, energy: 15, stats: &[],
        });
    }
    quests.on_player_entered_area(0, TOWN_LEVEL, CELLAR, &mut seeds);
    assert_eq!(quests.quest(int::TOWER).state, 3);
    let _ = quests.drain();
    let _ = take_requests(&mut quests);

    for room in 0..world.rooms.len() {
        if world.rooms[room].level == CELLAR {
            world.swap_active(&mut map, None, Some(room)).unwrap();
        }
    }
    live_quest_view::pull(&mut world.population.quest_view, &quests);
    let spawns = world.init_new_rooms(&mut map).unwrap();
    live_quest_view::push(&mut world.population.quest_view, &mut quests);
    let chests: Vec<_> = world.objects.iter().filter(|o| o.class == CHEST).collect();
    assert_eq!(chests.len(), 1);
    let chest = chests[0];
    assert_eq!(world.rooms[chest.room].level, CELLAR);
    assert_eq!((chest.shape.init, &chest.shape.modes[..3], chest.mode), (47, &[1, 0, 1][..], 0));
    assert_eq!(quests.quest(int::TOWER).sp.a1q5.chests, [chest.guid]);
    let (guid, cellar) = (chest.guid, chest.room);
    let town = world.rooms.iter().position(|r| r.level == TOWN_LEVEL).unwrap();
    for (client, (guid, party_id, level)) in players.into_iter().enumerate() {
        let room = if level == CELLAR { cellar } else { town };
        let r = world.rooms[room];
        let x = r.origin[0] * 5 + r.size[0] * 5 / 2 - 2 * client as i32;
        let y = r.origin[1] * 5 + r.size[1] * 5 / 2;
        game.clients.push(Client {
            client_no: client as i32 + 1, guid, party_id, level: 25, connection_state: STATE_IN_GAME,
            room: Some(room as u32), unit_room: Some(room as u32), adjacent_rooms: vec![room as u32],
            unit: Some(PlayerVitals { position: (x as u32, y as u32), hitpoints: 200 << 8, max_life: 200 << 8, ..Default::default() }),
            ..Default::default()
        });
    }

    let (rules, classes) = world.roster_rules().unwrap();
    let mut area = Area::with_map(rules, classes, &game, &specs, &[], world.region(), map);
    area.set_level_regions(world.level_regions());
    area.st.combat.rules = Some((*world.combat).clone());
    area.st.loot = Some(Loot::new(loot, 1));
    area.set_super_uniques(&data.read(r"data\global\excel\superuniques.bin").unwrap().unwrap().bytes);
    act45_live::sync_live_quest_state(world, &area, &mut quests);
    area.set_quests(quests);
    world.push_rooms(&mut area);
    for class in spawns.iter().filter_map(|s| s.class) {
        if let Some(rules) = world.rules_for_new_class(class).unwrap() {
            area.add_class_if_missing(rules);
        }
    }
    area.add_spawns(&game, &spawns, players.len());
    area.apply_monster_traits(&std::mem::take(&mut world.spawn_traits));
    area.attach_level_quests(&spawns, |room| Some(world.rooms[room as usize].level));
    host::link_population(world, &mut area, &mut game, &[], &[]);
    object_effects::drain_object_requests(world, &mut area, &mut game).unwrap();
    frame::process_unit_update_flags(&mut game);
    (area, game, guid)
}

fn kill_countess(world: &mut World<'_>, area: &mut Area, game: &mut Game, chest: u32) -> u32 {
    let bosses: Vec<_> = area.st.units.iter().filter(|u| {
        u.kind == UNIT_MONSTER && area.st.combat.monskill.boss_no.get(&u.id) == Some(&6)
    }).collect();
    assert_eq!(bosses.len(), 1);
    let boss = bosses[0];
    let (victim, death) = (boss.id, boss.pos);
    assert_eq!(boss.class_id, 45);
    assert_ne!(area.st.combat.summon.mon_type[&victim] & montype::SUPERUNIQUE, 0);
    assert!(boss.state(STATE_CORPSE_NOSELECT));
    let room = world.object(chest).unwrap().room;
    assert_eq!(boss.room, Some(room as u32));
    let target = area.st.quest_target(victim);
    let q = area.quests().unwrap();
    assert_eq!(q.attached[&target.unit()], [int::TOWER]);
    assert!(q.quest(int::TOWER).has(ev::MONSTER_KILLED));
    assert!(!q.quest(int::TOWER).sp.a1q5.reward_distributed);
    assert!(boss.stat(stat::HITPOINTS) > 0);
    let killer = area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    area.with_ctx(|ctx| {
        let mut damage = Damage { phys: 10_000 << 8, result_flags: 1, ..Default::default() };
        ctx.apply_damage_to_unit(killer, victim, &mut damage, true);
        ctx.get_hit_calculation(killer, victim, &mut damage);
    });
    assert!(area.st.events.contains(&Event::Kill { frame: game.frame, victim, killer }));
    assert_eq!(area.st.units[victim as usize].stat(stat::HITPOINTS), 0);
    let q = area.quests_mut().unwrap();
    let tower = q.quest(int::TOWER);
    assert_eq!(tower.state, 5);
    assert!(tower.active && tower.sp.a1q5.quest_completed && tower.sp.a1q5.reward_distributed);
    assert!(!tower.has(ev::MONSTER_KILLED));
    assert!(q.game_flag(real::TOWER, qs::JUST_COMPLETED));
    assert_eq!(tower.sp.a1q5.countess_death, death);
    assert_eq!(tower.sp.a1q5.players_for_reward, [129, 1]);
    assert!(q.timers.iter().any(|t| t.quest == int::TOWER && t.ticks == q.tick + 7));
    // The first pass marks absent players before party credit is propagated.
    let done = 1 << qs::COMPLETED;
    let new = done | 1 << qs::JUST_COMPLETED;
    let absent = 1 << qs::CANNOT_COMPLETE;
    let mask = new | absent | 1 << qs::REWARD_AWAITS;
    let flags: Vec<u16> = q.players.iter().map(|p| p.record[real::TOWER as usize] & mask).collect();
    assert_eq!(flags, [new, new, done, new | absent, absent]);
    let requests = take_requests(q);
    let sounds: Vec<_> = requests.iter().filter_map(|r| match r {
        Request::Sound { client, sound: 0x25, only_self: true } => Some(*client),
        _ => None,
    }).collect();
    assert_eq!(sounds, [1, 0]);
    assert_eq!(requests.iter().filter(|r| matches!(r, Request::CountessDeathEffect { .. })).count(), 1);
    assert!(!world.portal_hold[room]);
    for request in &requests {
        assert!(object_effects::apply_quest_object_request(world, area, game, request).unwrap(), "{request:?}");
    }
    assert!(area.quests().unwrap().quest(int::TOWER).sp.a1q5.death_effect_played);
    assert!(world.portal_hold[room]);
    let actors: Vec<_> = area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 0x146).collect();
    assert_eq!(actors.len(), 1);
    let actor = actors[0];
    assert_eq!(actor.mode, mode::DEAD);
    let [x, y] = world.object(chest).unwrap().position;
    assert!(actor.pos == death || actor.pos == (x + 5, y + 5));
    let launches: Vec<_> = area.st.combat.events.iter().filter_map(|e| match e {
        MissileEvent::Launch { missile: SPAWNER, owner, aim, guid, .. } => Some((*owner, *aim, *guid)),
        _ => None,
    }).collect();
    assert_eq!(launches.len(), 1);
    let (owner, aim, missile) = launches[0];
    assert_eq!((owner, aim), (actor.id, (x, y)));
    let flight = &area.st.combat.flights[&missile];
    assert_eq!((flight.room, cell(flight.fixed), flight.target_xy), (Some(room), aim, (chest as i32, 0)));
    missile
}

fn follow_chest(world: &mut World<'_>, area: &mut Area, game: &mut Game, chest: u32, missile: u32) {
    use TowerChestEffect::{Gold, Open, Sound};

    let row = area.st.combat.rules.as_ref().unwrap().missiles[SPAWNER];
    assert_eq!(row.srv_hit_func, 33);
    assert_eq!((row.srv_do_func, row.range, row.lev_range, &row.param[..3]), (18, 400, 1, &[150, 2, 5][..]));
    let mut scatter = area.st.combat.flights[&missile].seed.clone();
    let object = world.object(chest).unwrap();
    let room = object.room;
    let [x, y] = object.position;
    let index = world.population.units.iter().position(|u| u.kind == OBJECT && u.guid as u32 == chest).unwrap();
    let initial_seed = world.population.units[index].seed.words();
    let open = ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: unit::OBJECT, unit_id: chest, message: 3, targetable: false, anim_mode: 2,
    }).encode();
    let sound = ServerMessage::PlaySound(s2c::PlaySound { unit_type: unit::OBJECT, unit_id: chest, sound: 0x5C }).encode();
    let reward_sounds = [1, 129].map(|unit_id| {
        ServerMessage::PlaySound(s2c::PlaySound { unit_type: unit::PLAYER, unit_id, sound: 0x25 }).encode()
    });
    let mut attempts = 0;
    let mut piles = 0;
    // Run the missile and object passes in isolation so unrelated AI and monster loot
    // cannot supply a matching item. Check one extra frame after retirement.
    for elapsed in 1..=402 {
        game.frame = elapsed;
        area.st.frame = elapsed;
        world.frame = elapsed;
        let remaining = 402 - elapsed;
        if remaining > 0 {
            let flight = &area.st.combat.flights[&missile];
            assert_eq!(flight.remaining, remaining as i32);
            assert_eq!(flight.target_xy, (chest as i32, i32::from(remaining < 250)));
        }
        let loot = area.st.loot.as_ref().unwrap();
        let before = loot.items.len();
        let mut spot = None;
        let expected = match remaining {
            250 => Some(Open(chest)),
            1 => Some(Sound(chest)),
            8..=248 if remaining % 8 == 0 => {
                let at = (x + scatter.draw_below(11) as i32 - 5, y + scatter.draw_below(11) as i32 - 5);
                attempts += 1;
                spot = drop_spot::find_best_spot_to_spawn_item(&area.st.map, loot.data.field.as_ref(), Some(room), at);
                Some(Gold(at))
            }
            _ => None,
        };
        let mut actual = Vec::new();
        area.dispatch_timer_families_with(elapsed as i32, &[TimerFamily::Missile], &mut |st, from, effect| {
            actual.push((from, effect));
            crate::world::object_effects::apply_tower_chest_effect(world, st, game, from, effect);
        });
        assert_eq!(actual, expected.map(|e| (room, e)).as_slice(), "update {elapsed}");
        host::object_timers(world, area, game).unwrap();
        assert_eq!(world.portal_hold[room], elapsed < 401, "room hold at update {elapsed}");
        assert_eq!(area.st.combat.extra.portal_rooms.contains(&room), elapsed < 401);
        let object = world.object(chest).unwrap();
        assert_eq!(object.mode, if elapsed < 152 { 0 } else { 2 }, "update {elapsed}");
        assert_eq!(world.population.units[index].seed.words() == initial_seed, elapsed < 152, "chest treasure rolls");
        assert!(!world.object_events.iter().any(|e| e.guid == chest && e.kind == slot::OPEN));
        let added = &area.st.loot.as_ref().unwrap().items[before..];
        if elapsed == 152 {
            assert!(!object.targetable);
            assert_eq!(object.drop_code, MP);
            // The magic chest rolls may produce additional potions before these four.
            let codes: Vec<_> = added.iter().map(|g| g.item.code).collect();
            assert!(codes.ends_with(&[HP, HP, MP, MP]), "impact drops {codes:?}");
        } else if let Some((found, pos)) = spot {
            assert_eq!(added.len(), 1);
            let gold = &added[0];
            assert_eq!((gold.item.code, gold.room, gold.item.pos), (GOLD, Some(found as u32), pos));
            assert_eq!(gold.item.item_level, world.population.monster_level_for_difficulty(world.rooms[found].level, 0, true));
            assert!(gold.item.stat(item_stat::GOLD) > 0);
            piles += 1;
        } else {
            assert!(added.is_empty(), "unexpected drop on update {elapsed}");
        }

        for client in 0..game.clients.len() {
            frame::update_single_client(game, client).unwrap();
            let bytes = std::mem::take(&mut game.clients[client].queue).chain().concat();
            let sees_chest = client < 3;
            for (recipient, packet) in reward_sounds.iter().enumerate() {
                let count = bytes.windows(packet.len()).filter(|p| *p == packet.as_slice()).count();
                assert_eq!(count, usize::from(client == recipient && elapsed == 1), "reward sound for {recipient} at client {client}");
            }
            for (packet, due) in [(&open, 152), (&sound, 401)] {
                let count = bytes.windows(packet.len()).filter(|p| *p == packet.as_slice()).count();
                assert_eq!(count, usize::from(sees_chest && elapsed == due), "client {client}, update {elapsed}, packet {packet:?}");
            }
        }
        frame::process_unit_update_flags(game);
        if elapsed % 20 == 0 {
            area.process_quest_timers(game, elapsed * 40);
            let tower = area.quests().unwrap().quest(int::TOWER);
            assert_eq!(tower.prev, if elapsed < 160 { 2 } else { 0xD });
        }
    }
    assert_eq!(attempts, 31);
    assert!((1..=attempts).contains(&piles));
    assert!(!area.st.combat.flights.contains_key(&missile));
    assert!(area.st.combat.events.iter().any(|e| matches!(e,
        MissileEvent::Retire { guid, frame: 401, cell, .. } if *guid == missile && *cell == (x, y)
    )));
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn generated_cellars_credit_the_party_and_open_the_countess_chest() {
    let path = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    let mut data = DataSource::open_legacy(&path, true).unwrap();
    let loot = Arc::new(LootData::load(&mut data).unwrap());
    for (seed, offset) in [(0, [65, 20]), (1, [26, 70])] {
        let (source, stage) = WorldSource::generate(&mut data, seed).unwrap();
        let start = PopulationStart { game_seed: Seed::from_initial(seed + 1), region_seed: 38, control_draw: 108, guids: [0; 3] };
        let settings = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
        let mut world = World::new(&source, stage, start, settings).unwrap();
        let (mut area, mut game, chest) = populate(&mut world, &mut data, Arc::clone(&loot));
        let origin = [0, 1].map(|axis| world.rooms.iter().filter(|r| r.level == CELLAR).map(|r| r.origin[axis] * 5).min().unwrap());
        let [x, y] = world.object(chest).unwrap().position;
        assert_eq!([x - origin[0], y - origin[1]], offset, "map seed {seed}");
        let missile = kill_countess(&mut world, &mut area, &mut game, chest);
        follow_chest(&mut world, &mut area, &mut game, chest, missile);
    }
}
