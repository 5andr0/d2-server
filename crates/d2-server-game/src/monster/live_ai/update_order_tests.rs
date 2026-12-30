use super::{AiHost, Area, B, Game, ROOM, ROOM_SEED, SpawnSpec, ai_id, client, mode, monster_ai, player_spec, with_view};
use super::super::{CombatEntry, Ctx, EVENT_AI_THINK, ModeChange, QueueAt, ai, combat};
use crate::character::live_world::sp1_tests::try_owner_walk;
use crate::egress::frame;
use crate::monster::damage::Damage;
use crate::monster::live::combat::cstat::PIERCE_IDX;
use crate::monster::live_tests::fixture_rules;
use crate::unit_timers::TimerFamily;
use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_gs::monsters::decode;

fn encounter() -> (Game, Area) {
    let game = Game { clients: vec![client(0, (94, 100)), client(1, (106, 100))], ..Game::default() };
    let spawns = [0x30, 0x20, 0x40].map(|guid| SpawnSpec {
        guid, x: 100, y: 92 + (guid >> 4) as i32 * 3, seed: ROOM_SEED, room: ROOM, class: None, creation_level: None,
    });
    let mut area = Area::new(fixture_rules(), &game, &[player_spec(0), player_spec(1)], &spawns);
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();
    (game, area)
}

fn check_updates(game: &mut Game, area: &mut Area, expected: &[(u32, u8)]) {
    area.link_dirty_units(game);
    for index in 0..game.clients.len() {
        area.send_unit_updates(game, index, (0, 0), &mut |_, _, _, _| Vec::new());
        let bytes = std::mem::take(&mut game.clients[index].queue).chain().concat();
        let mut updates = Vec::new();
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            let (message, len) = decode(rest).unwrap().unwrap();
            updates.push((message.unit_id().0, rest[0]));
            rest = &rest[len..];
        }
        assert_eq!(updates, expected, "recipient {index}");
    }
    area.clear_update_data();
}

#[test]
fn restarting_neutral_resets_combat_and_animation_without_a_room_update() {
    let (mut game, mut area) = encounter();
    area.with_ctx(|ctx| {
        let monster = ctx.um(2);
        monster.anim.gfx_frame = 0x300;
        monster.combat_queue.push(CombatEntry { target: 0, damage: Damage::default() });
        monster.set(PIERCE_IDX, 17);
        ctx.set_event_kind(2, EVENT_AI_THINK, 35, 0, 0);
        assert_eq!(ctx.start_neutral(2), 1);
        let monster = ctx.u(2);
        assert!(monster.combat_queue.is_empty());
        assert_eq!(monster.anim.gfx_frame, 0);
        assert_eq!(monster.ai.as_ref().unwrap().mode, mode::NEUTRAL);
        assert!(!monster.do_update);
        assert_eq!(monster.update_link, 0);
    });
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &2, EVENT_AI_THINK), 35);
    check_updates(&mut game, &mut area, &[]);
    assert_eq!(area.st.units[2].stat(PIERCE_IDX), 17);
}

#[test]
fn failed_walk_from_neutral_only_sends_a_stop_for_the_wall_follow_retry() {
    for (requested, actual, dirty) in [(5, 5, false), (7, 15, true)] {
        let (mut game, mut area) = encounter();
        area.with_ctx(|ctx| {
            let monster = ctx.um(2);
            monster.set(PIERCE_IDX, 17);
            let path = monster.path.dynamic.as_mut().unwrap();
            path.set_direction_and_new(9);
            path.set_direction(23);
            // A destination at the current position leaves both path attempts empty.
            let (x, y) = monster.pos;
            let change = ModeChange { mode: mode::WALK, target: None, x, y, path_type: Some(requested) };
            assert_eq!(ctx.lifecycle_transition(2, change, true), 0);
            let monster = ctx.u(2);
            let path = monster.path.dynamic.as_ref().unwrap();
            assert_eq!((path.path_type, path.points), (actual, 0));
            assert_eq!((monster.direction, path.direction, path.new_direction), (9, 9, 23));
            assert_eq!(monster.mode, mode::NEUTRAL);
            assert_eq!(monster.do_update, dirty);
            assert_eq!(monster.update_link != 0, dirty);
        });
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &2, EVENT_AI_THINK), area.st.frame as i32 + 8);
        check_updates(&mut game, &mut area, if dirty { &[(0x30, 0x6D)] } else { &[] });
        assert_eq!(area.st.units[2].stat(PIERCE_IDX), if dirty { 19 } else { 17 });
    }
}

#[test]
fn restarting_neutral_preserves_the_first_stop_link_and_other_room_links() {
    let (mut game, mut area) = encounter();
    area.with_ctx(|ctx| {
        let walk = ModeChange { target: Some(0), ..ai::init_mode_change(mode::WALK) };
        assert_eq!(ctx.lifecycle_transition(2, walk, true), 1);
    });
    check_updates(&mut game, &mut area, &[(0x30, 0x68)]);
    area.with_ctx(|ctx| {
        assert_eq!(ctx.lifecycle_transition(2, ai::init_mode_change(mode::NEUTRAL), true), 1);
        let first = ctx.u(2).update_link;
        assert_ne!(first, 0);
        assert!(ctx.u(2).do_update);
        assert_eq!(ctx.u(2).ai.as_ref().unwrap().mode, mode::NEUTRAL);
        ctx.set_anim_mode(3, mode::ATTACK1);
        ctx.start_neutral(2);
        assert!(ctx.u(2).do_update);
        assert_eq!(ctx.u(2).update_link, first);

        // A link without a pending mode update must stay that way.
        ctx.um(4).link_for_update();
        let link = ctx.u(4).update_link;
        assert_ne!(link, 0);
        ctx.start_neutral(4);
        assert_eq!(ctx.u(4).update_link, link);
        assert!(!ctx.u(4).do_update);
    });
    check_updates(&mut game, &mut area, &[(0x20, 0x6B), (0x30, 0x6D)]);
}

#[test]
fn repeated_attack_requests_a_fresh_update_after_the_previous_send() {
    let (mut game, mut area) = encounter();
    for _ in 0..2 {
        attack(&mut area);
        check_updates(&mut game, &mut area, &[(0x30, 0x6C)]);
    }
}

#[test]
fn mode_changes_prepend_once_per_room_update_and_rearm_next_frame() {
    let (mut game, mut area) = encounter();
    for (next, order, expected) in [
        (mode::WALK, [4, 2, 3, 4], [(0x20, 0x67), (0x30, 0x67), (0x40, 0x67)]),
        (mode::NEUTRAL, [3, 4, 2, 3], [(0x30, 0x6D), (0x40, 0x6D), (0x20, 0x6D)]),
    ] {
        area.with_ctx(|ctx| {
            for id in order {
                ctx.set_anim_mode(id, next);
            }
        });
        check_updates(&mut game, &mut area, &expected);
        check_updates(&mut game, &mut area, &[]);
    }
}

fn room_pass(game: &mut Game, area: &mut Area) -> [Vec<u8>; 2] {
    area.link_dirty_units(game);
    let packets = [0, 1].map(|index| {
        area.send_unit_updates(game, index, (0, 0), &mut |_, _, _, _| Vec::new());
        std::mem::take(&mut game.clients[index].queue).chain().concat()
    });
    frame::process_unit_update_flags(game);
    area.clear_update_data();
    area.st.ai.sounds.clear();
    packets
}

fn neutral_packet(area: &Area, id: usize) -> Vec<u8> {
    let unit = &area.st.units[id];
    crate::monster::msg::neutral(unit.guid, unit.pos.0 as u16, unit.pos.1 as u16, unit.hp128())
}

#[test]
fn baal_taunt_warp_sends_neutral_only_when_stopping_a_walk() {
    for walking in [false, true] {
        let (mut game, mut area) = encounter();
        if walking {
            let walk = ModeChange { target: Some(0), ..ai::init_mode_change(mode::WALK) };
            area.with_ctx(|ctx| assert_eq!(ctx.lifecycle_transition(2, walk, true), 1));
            check_updates(&mut game, &mut area, &[(0x30, 0x68)]);
        }
        let mut monster = monster_ai(&mut area, 2).clone();
        monster.id = ai_id(2);
        let target = ai::AiParam { target: Some(ai_id(0)), distance: 6, engaged: false };
        with_view(&mut area, 2, |view| assert!(ai::run_think(view, &mut monster, &target, "ThinkBaalTaunt")));

        let unit = &area.st.units[2];
        assert_eq!(unit.mode, mode::NEUTRAL);
        assert_ne!(unit.update_link, 0);
        let mut expected = ServerMessage::Reassign(s2c::Reassign {
            unit_type: 1, unit_id: unit.guid, x: unit.pos.0 as u16, y: unit.pos.1 as u16, reassign: 1,
        }).encode();
        if walking {
            expected.extend(neutral_packet(&area, 2));
        }
        assert_eq!(room_pass(&mut game, &mut area), [expected.clone(), expected]);
    }
}

#[test]
fn regeneration_links_the_health_message_in_callback_order() {
    use super::super::stat;

    let (mut game, mut area) = encounter();
    area.with_ctx(|ctx| {
        ctx.um(3).request_mode_update();
        let unit = ctx.um(2);
        unit.set(stat::MAXHP, 16 << 8);
        unit.set(stat::HITPOINTS, 8 << 8);
        unit.set(stat::LAST_SENT_HP_PCT, 64);
        unit.set(stat::HPREGEN, 1 << 8);
        ctx.regen_and_poison_decreaser(2);
        assert_eq!(ctx.u(2).stat(stat::LAST_SENT_HP_PCT), 72);
        assert!(!ctx.u(2).do_update);
        ctx.um(4).request_mode_update();
    });
    let health = area.st.drain_queue(&game, 0, &area.st.units[2]);
    assert_eq!(health.len(), 1);
    assert_eq!(health[0][0], 0xAB);
    let expected = [neutral_packet(&area, 4), health.concat(), neutral_packet(&area, 3)].concat();
    assert_eq!(room_pass(&mut game, &mut area), [expected.clone(), expected]);
}

#[test]
fn timed_state_updates_and_expiry_prepend_in_callback_order() {
    use super::super::{Expire, StateArgs, flag, states};

    let (mut game, mut area) = encounter();
    area.st.rules.class.flags2 |= 1 << flag::IS_ATT;
    area.with_ctx(|ctx| {
        for target in [4, 2] {
            let args = StateArgs { unit: 3, target, skill: 122, skill_level: 1, duration_frames: 1, stat: 68, skill_calc: 10, state: 49 };
            ctx.set_state_with_expiry_list(args, Expire::Default).unwrap();
        }
        ctx.um(3).request_mode_update();
        // A second write cannot move the first target ahead of the mode update.
        ctx.toggle_gfx(4, 49);
    });
    for opcode in [0xA8, 0xA9] {
        if opcode == 0xA9 {
            area.st.frame += 1;
            area.with_ctx(|ctx| ctx.um(3).request_mode_update());
            area.dispatch_timers(area.st.frame as i32, &[TimerFamily::Monster], None, &mut |_, _, _, _| {});
        }
        let [a, b] = [2, 4].map(|id| {
            let unit = &area.st.units[id];
            let packets = states::delta_packets(1, unit.guid, &unit.states, &area.st.rules.states);
            assert_eq!(packets.len(), 1);
            assert_eq!(packets[0][0], opcode);
            packets.concat()
        });
        let mode = neutral_packet(&area, 3);
        let expected = if opcode == 0xA8 { [mode, a, b] } else { [a, b, mode] }.concat();
        assert_eq!(room_pass(&mut game, &mut area), [expected.clone(), expected]);
    }
}

#[test]
fn unchanged_state_write_reserves_the_first_link_without_a_delta() {
    let (mut game, mut area) = encounter();
    area.with_ctx(|ctx| {
        ctx.set_state(2, u32::MAX, false);
        assert_eq!(ctx.u(2).update_link, 0);
        ctx.set_state(2, 49, false);
        assert!(!ctx.u(2).states.has_changes());
        ctx.um(3).request_mode_update();
        ctx.um(2).request_mode_update();
    });
    check_updates(&mut game, &mut area, &[(0x20, 0x6D), (0x30, 0x6D)]);
}

fn monster_sound(unit_id: u32, sound: u16) -> Vec<u8> {
    ServerMessage::PlaySound(s2c::PlaySound { unit_type: 1, unit_id, sound }).encode()
}

#[test]
fn boss_sound_before_and_after_neutral_follows_room_order_for_both_clients() {
    for sound_first in [false, true] {
        let (mut game, mut area) = encounter();
        let mut boss = monster_ai(&mut area, 2).clone();
        boss.id = ai_id(2);
        let mut target = ai::AiParam { target: Some(ai_id(0)), distance: 6, engaged: false };
        with_view(&mut area, 2, |view| {
            view.ctx.set_monster_data_flags(2, combat::summon::montype::UNIQUE, true);
            if !sound_first {
                view.ctx.um(3).request_mode_update();
            }
            assert!(ai::distance_and_collision_checks(view, &mut boss, &mut target));
            assert_ne!(view.ctx.u(2).update_link, 0);
            assert!(!view.ctx.u(2).do_update);
            if sound_first {
                view.ctx.um(3).request_mode_update();
            }
        });
        let sound = monster_sound(0x30, 0x10);
        let neutral = neutral_packet(&area, 3);
        let expected = if sound_first { [neutral, sound] } else { [sound, neutral] }.concat();
        assert_eq!(room_pass(&mut game, &mut area), [expected.clone(), expected]);
    }
}

#[test]
fn stationary_npc_completion_sounds_reach_each_owner_in_the_current_room_pass() {
    use crate::quest::{Quests, Request, qs, real};
    use crate::world::portal::player_sound;

    for (callback, record, sound) in [
        (B::Quest14PlayCompletionSoundAll, real::TOMBS, 0x36),
        (B::Quest26PlayIzualCompleteSoundToAll, real::FALLEN_ANGEL, 0x4A),
    ] {
        let (mut game, mut area) = encounter();
        let mut quests = Quests::new(1, false, 0);
        // Two listeners have live units. The third still needs host delivery.
        for client in 0..3 {
            let player = quests.add_player(client, client as u32 + 1, 4, u16::MAX, [0; 48]);
            quests.qset(player, record, qs::JUST_COMPLETED);
        }
        quests.sound(0, 0x13);
        area.set_quests(quests);
        area.with_game_ctx(Some(&mut game), |ctx| {
            super::AiView { ctx, unit: 2 }.call(callback, &[]);
        });

        assert_eq!(area.quests().unwrap().requests, [
            Request::Sound { client: 0, sound: 0x13, only_self: true },
            Request::Sound { client: 2, sound, only_self: true },
        ]);
        assert_eq!(room_pass(&mut game, &mut area), [player_sound(1, sound), player_sound(2, sound)]);
    }
}

fn failed_boot_swap(loot: &mut crate::item::ground::Loot) {
    use crate::item::equip::Wearer;
    use crate::item::generate::{PAGE_NONE, mode};
    use crate::item::item_save_replenish_tests::make_item;
    use crate::item::pickup::Status;
    use d2_gs::item_commands::{BodyLoc::Feet, ItemCommand, ItemGuid};

    let old = make_item(&loot.data.tables, 10, b"lbt ", mode::EQUIPMENT, PAGE_NONE, Feet as u8);
    let new = make_item(&loot.data.tables, 11, b"vbt ", mode::CURSOR, PAGE_NONE, 0);
    let command = ItemCommand::SwapCursorWithBody { item: ItemGuid(new.guid), loc: Feet }.encode();
    loot.inventory(0).items.extend([old, new]);

    // The incoming boots need the strength bonus lost when the old pair is detached.
    let wearer = Wearer { class_id: 0, level: 20, strength: 20, dexterity: 20, weapon_req_percent: 0, expansion: true };
    let exchange = loot.begin_body_exchange(0, &wearer, &command).unwrap();
    exchange.detach(loot.inventory(0));
    let remaining = Wearer { strength: 15, ..wearer };
    assert_eq!(loot.swap_body_item(0, &remaining, exchange), Status::Ok);
    assert_eq!(loot.inventory(0).observer_sound(), Some(0x14));
}

#[test]
fn combat_and_inventory_sounds_replace_both_sound_and_recipient_in_attachment_order() {
    use crate::item::ground::{Loot, LootData};
    use crate::item::tables::{ITEMS_STRIDE, ITEMTYPES_STRIDE, ItemRow, ItemTables, ItemTypeRow};
    use crate::world::portal::player_sound;
    use d2_gs::item_commands::BodyLoc::Feet;

    let mut boots = ItemTypeRow(vec![0; ITEMTYPES_STRIDE]);
    boots.0[0x0A] = Feet as u8;
    let rows = [(*b"lbt ", 0), (*b"vbt ", 20)].map(|(code, strength)| {
        let mut row = ItemRow(vec![0; ITEMS_STRIDE]);
        row.0[0x80..0x84].copy_from_slice(&code);
        row.0[0x10A] = strength;
        row
    });
    let data = std::sync::Arc::new(LootData::new(ItemTables::synthetic(rows.into(), vec![boots], vec![])));
    for (public, combat_first, winner, audible_to_room) in [
        (false, false, 0x13, false),
        (false, true, 0x17, false),
        (true, false, 0x13, false),
        (true, true, 0x14, true),
    ] {
        let (mut game, mut area) = encounter();
        area.st.loot = Some(Loot::new(data.clone(), 1));
        if combat_first {
            combat::attach_player_sound(&mut area.st, 0, 0x13);
        }
        let loot = area.st.loot.as_mut().unwrap();
        if public {
            failed_boot_swap(loot);
        } else {
            loot.inventory(0).set_owner_sound(0x17);
        }
        if !combat_first {
            combat::attach_player_sound(&mut area.st, 0, 0x13);
        }

        let owner = player_sound(1, winner);
        let observer = if audible_to_room { owner.clone() } else { Vec::new() };
        assert_eq!(room_pass(&mut game, &mut area), [owner, observer], "public={public}, combat_first={combat_first}");

        area.st.link_marks.clear();
        combat::end_frame(&mut area.st);
        area.st.loot.as_mut().unwrap().end_frame();
        game.frame += 1;
        area.st.frame = game.frame;
        // Visit the actor again so a stale sound cannot hide behind an unlinked player.
        frame::link_unit(&mut game, 0);
        assert_eq!(room_pass(&mut game, &mut area), [Vec::<u8>::new(), Vec::new()]);
    }
}

#[test]
fn ai_sound_preserves_a_pending_neutral_update_and_its_link() {
    let (mut game, mut area) = encounter();
    with_view(&mut area, 4, |view| {
        view.ctx.um(2).request_mode_update();
        let first = view.ctx.u(2).update_link;
        view.ctx.um(3).request_mode_update();
        view.attach_event_sound(ai_id(2), 0x10);
        assert_eq!(view.ctx.u(2).update_link, first);
        assert!(view.ctx.u(2).do_update);
        assert_eq!(view.ctx.u(4).update_link, 0);
    });
    let expected = [neutral_packet(&area, 3), neutral_packet(&area, 2), monster_sound(0x30, 0x10)].concat();
    assert_eq!(room_pass(&mut game, &mut area), [expected.clone(), expected]);
}

#[test]
fn repeated_ai_sounds_keep_the_first_link_until_the_next_frame() {
    let (mut game, mut area) = encounter();
    // The caller, sound source and recipient are three different units.
    with_view(&mut area, 4, |view| {
        view.call(B::SetupUpdateEventAttachEventSound, &[ai_id(2) as i32, 0x10, 0]);
        let first = view.ctx.u(2).update_link;
        assert_ne!(first, 0);
        assert_eq!(view.ctx.u(4).update_link, 0);
        view.ctx.um(3).request_mode_update();
        view.call(B::SetupUpdateEventAttachEventSound, &[ai_id(2) as i32, 0x12, ai_id(1) as i32]);
        assert_eq!(view.ctx.u(2).update_link, first);
        assert!(!view.ctx.u(2).do_update);
    });
    let neutral = neutral_packet(&area, 3);
    let sound = monster_sound(0x30, 0x12);
    assert_eq!(room_pass(&mut game, &mut area), [neutral.clone(), [neutral.clone(), sound.clone()].concat()]);

    game.frame += 1;
    area.st.frame = game.frame;
    with_view(&mut area, 4, |view| {
        assert_eq!(view.ctx.u(2).update_link, 0);
        view.ctx.um(3).request_mode_update();
        view.call(B::SetupUpdateEventAttachEventSound, &[ai_id(2) as i32, 0x12, 0]);
    });
    let expected = [sound, neutral].concat();
    assert_eq!(room_pass(&mut game, &mut area), [expected.clone(), expected]);
}

#[test]
fn a_pending_mode_refresh_keeps_its_place_when_a_pursuit_replans() {
    use super::super::with_dynamic_path;
    let (mut game, mut area) = encounter();
    let target = area.st.units[0].path_target_ref();
    for id in [2, 3] {
        let monster = &mut area.st.units[id];
        monster.mode = mode::RUN;
        monster.target = Some(0);
        monster.path.dynamic.as_mut().unwrap().set_target(target);
        with_dynamic_path(&mut area.st, id as crate::monster::ai::UnitId, |path, env| {
            path.set_path_type(13);
            path.set_distance(20);
            path.set_velocities(0x100);
            assert!(path.calculate_path(env, false) > 0);
        });
    }
    area.relocate_player(0, 94, 106);
    area.with_ctx(|ctx| {
        ctx.um(3).request_mode_update();
        ctx.set_anim_mode(4, mode::ATTACK1);
        assert_eq!(ctx.mon_process_unit_movement(3), 1);
        assert_eq!(ctx.mon_process_unit_movement(2), 1);
    });
    check_updates(&mut game, &mut area, &[(0x30, 0x68), (0x40, 0x6B), (0x20, 0x68)]);
}

fn hit(game: &mut Game, area: &mut Area) {
    area.st.combat.rules.get_or_insert_with(combat::CombatRules::default);
    let mut timers = QueueAt { queue: &mut area.timers, now: area.st.frame as i32 };
    let mut ctx = Ctx { st: &mut area.st, timers: &mut timers, game: Some(game) };
    // A small hit skips recovery and requests the life and hit class update.
    ctx.player_get_hit(3, 0, &Damage { result_flags: 5, dmg_total: 0x100, ..Damage::default() });
}

fn attack(area: &mut Area) {
    area.with_ctx(|ctx| {
        ctx.um(2).target = Some(0);
        ctx.set_anim_mode(2, mode::ATTACK2);
    });
}

fn check_hit_pass(game: &mut Game, area: &mut Area, mark: (usize, usize), expected: [&[u8]; 2]) {
    area.link_dirty_units(game);
    for (index, order) in expected.into_iter().enumerate() {
        area.send_unit_updates(game, index, mark, &mut |_, _, _, _| Vec::new());
        let packets = crate::live_quest_tests::queued_frames(&game.clients[index]);
        let opcodes: Vec<_> = packets.iter().map(|p| p[0]).collect();
        assert_eq!(opcodes, order, "recipient {index}");
        let modes: Vec<_> = packets.iter().filter(|p| p[0] == 0x0D).map(|p| p[6]).collect();
        assert!(modes == [0x13] || (index == 1 && modes == [7, 0x13]), "recipient {index}: {modes:?}");
        game.clients[index].queue = Default::default();
    }
    frame::process_unit_update_flags(game);
    area.clear_update_data();
    area.st.link_marks.clear();
    combat::end_frame(&mut area.st);
}

fn walk_in_place(game: &mut Game, area: &mut Area) {
    let (x, y) = game.clients[0].unit.unwrap().position;
    let (moving, path) = try_owner_walk(area, game, [x as u16, y as u16]);
    assert!(!moving);
    assert_eq!(path.points, 0);
    assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((x, y)));
    assert_eq!(area.st.units[0].mode, combat::pmode::NEUTRAL);
    assert!(area.st.units[0].do_update);
}

#[test]
fn right_aura_selection_and_removal_stay_between_monster_updates_for_both_viewers() {
    use crate::item::ground::{Loot, LootData};
    use crate::item::pickup::Status;
    use crate::item::skill_select::{OWN, SkillRule};
    use crate::item::tables::ItemTables;
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    const PRAYER: usize = 99;
    let (mut game, mut area) = encounter();
    let mut data = LootData::new(ItemTables::synthetic(vec![], vec![], vec![]));
    data.skill_rules.resize(PRAYER + 1, SkillRule::default());
    data.skill_rules[PRAYER] = SkillRule { aura: true, aura_state: 34, ..Default::default() };
    area.st.loot = Some(Loot::new(std::sync::Arc::new(data), 1));
    let mut skills = vec![combat::SkillRow::default(); PRAYER + 1];
    skills[PRAYER] = combat::SkillRow { flags: 0x20, aurastate: 34, ..Default::default() };
    area.st.combat.rules = Some(combat::CombatRules { skills: skills.into(), ..Default::default() });
    area.st.combat.skill_levels.entry(0).or_default().insert(PRAYER as i32, 1);
    area.st.rules.states.stats[350].bits = 9;
    area.st.rules.states.stats[351].bits = 7;

    for (skill, walker, delta) in [(PRAYER as u16, 2, 0xA8), (0, 4, 0xA9)] {
        area.with_ctx(|ctx| ctx.um(3).request_mode_update());
        let packet = ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0, source: OWN }).encode();
        assert_eq!(area.select_skill_packet(&mut game, 0, &packet), Some(Status::Ok));
        area.with_ctx(|ctx| ctx.set_anim_mode(walker, mode::WALK));

        area.link_dirty_units(&mut game);
        for index in 0..2 {
            area.send_unit_updates(&mut game, index, (0, 0), &mut |_, _, _, _| Vec::new());
            let packets = crate::live_quest_tests::queued_frames(&game.clients[index]);
            let opcodes: Vec<_> = packets.iter().map(|p| p[0]).collect();
            let mut expected = vec![0x67, delta, 0x6D];
            if index == 0 {
                expected.insert(0, 0x23);
            }
            assert_eq!(opcodes, expected, "skill {skill}, recipient {index}");
            game.clients[index].queue = Default::default();
        }
        frame::process_unit_update_flags(&mut game);
        area.clear_update_data();
        area.st.link_marks.clear();
    }
}

#[test]
fn point_skill_links_the_player_before_a_later_monster_stop_and_hit() {
    let (mut game, mut area) = encounter();
    attack(&mut area);
    check_updates(&mut game, &mut area, &[(0x30, 0x6C)]);

    let mut skills = vec![combat::SkillRow::default(); 37];
    skills[36] = combat::SkillRow { flags: 0x400, anim: combat::pmode::CAST as i32, ..Default::default() };
    area.st.combat.rules = Some(combat::CombatRules { skills: skills.into(), ..Default::default() });
    area.st.combat.arms.insert(0, combat::Arms::default());
    area.st.combat.skill_levels.entry(0).or_default().insert(36, 1);
    area.select_skill(0, 36, false);
    let cast = |area: &mut Area, game: &mut Game, x| {
        area.player_skill_at_hand(game, 0, false, x, 100);
        area.write_back_command_costs(game, 0);
    };
    cast(&mut area, &mut game, 150);
    assert!(game.update_list.is_empty(), "out of range");
    cast(&mut area, &mut game, 100);
    assert_eq!(area.st.units[0].mode, combat::pmode::CAST);
    assert_eq!(game.update_list, [0]);

    area.with_ctx(|ctx| ctx.set_anim_mode(2, mode::NEUTRAL));
    hit(&mut game, &mut area);
    let mark = frame::link_mark(&game);
    // The owner sees just the hit. The observer sees the cast and hit together.
    check_hit_pass(&mut game, &mut area, mark, [&[0x6D, 0x0D], &[0x6D, 0x4D, 0x0D]]);
}

#[test]
fn cast_completion_links_idle_before_a_monster_attack_and_later_hit() {
    let (mut game, mut area) = encounter();
    area.st.combat.rules = Some(combat::CombatRules::default());
    area.st.units[0].mode = combat::pmode::CAST;
    let next = area.st.frame + 1;
    area.with_ctx(|ctx| ctx.set_event_kind(0, super::super::EVENT_END_ANIM, next, 0, 0));
    game.frame = next;
    area.st.frame = next;
    area.dispatch_timers(next as i32, &[TimerFamily::Player], Some(&mut game), &mut |_, _, _, _| {});
    assert_eq!(area.st.units[0].mode, combat::pmode::NEUTRAL);

    attack(&mut area);
    hit(&mut game, &mut area);
    // The observer receives idle and life together. The owner sees only life.
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0D], &[0x6C, 0x0D, 0x0D]]);
}

#[test]
fn later_reassignment_sends_before_knockback_for_both_viewers() {
    let (mut game, mut area) = encounter();
    area.st.combat.rules = Some(combat::CombatRules::default());
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.player_get_hit(3, 0, &Damage { result_flags: 8, ..Damage::default() });
    });

    let other = &area.st.units[1];
    let reassign = crate::world::portal::reassign(other.guid, [other.pos.0 as u16, other.pos.1 as u16]);
    game.clients[1].teleported = Some(reassign.clone());
    frame::link_unit(&mut game, 1);
    check_knockback_pass(&mut game, &mut area, 0, reassign);
}

#[test]
fn later_monster_stop_sends_before_knockback_for_both_viewers() {
    for already_linked in [false, true] {
        let (mut game, mut area) = encounter();
        attack(&mut area);
        check_updates(&mut game, &mut area, &[(0x30, 0x6C)]);
        area.st.combat.rules = Some(combat::CombatRules::default());

        // The stop goes ahead of the player's first update, even if the hit comes later.
        if already_linked {
            frame::link_unit(&mut game, 1);
        }
        area.with_game_ctx(Some(&mut game), |ctx| {
            if already_linked {
                ctx.set_anim_mode(2, mode::NEUTRAL);
            }
            ctx.player_get_hit(3, 1, &Damage { result_flags: 8, ..Damage::default() });
            if !already_linked {
                ctx.set_anim_mode(2, mode::NEUTRAL);
            }
        });
        let stop = neutral_packet(&area, 2);
        check_knockback_pass(&mut game, &mut area, 1, stop);
    }
}

fn check_knockback_pass(game: &mut Game, area: &mut Area, victim: usize, first: Vec<u8>) {
    assert_eq!(area.st.units[victim].mode, combat::pmode::KNOCKBACK);
    let guid = area.st.units[victim].guid;
    let mark = frame::link_mark(game);
    area.link_dirty_units(game);
    for index in 0..2 {
        area.send_unit_updates(game, index, mark, &mut |_, _, _, _| Vec::new());
        let packets = crate::live_quest_tests::queued_frames(&game.clients[index]);
        assert_eq!(packets.len(), 2, "recipient {index}: {packets:?}");
        assert_eq!(packets[0], first, "recipient {index}");
        assert!(matches!(ServerMessage::decode(&packets[1]),
            Ok(ServerMessage::PlayerMove(m)) if m.unit_type == 0 && m.unit_id == guid && m.flags == 0x14
        ), "recipient {index}: {packets:?}");
    }
}

#[test]
fn knockback_landing_links_idle_before_later_player_states() {
    use super::super::stat;

    let (mut game, mut area) = encounter();
    area.st.combat.rules = Some(combat::CombatRules::default());
    area.with_ctx(|ctx| ctx.player_get_hit(3, 1, &Damage { result_flags: 8, ..Damage::default() }));
    assert_eq!(area.st.units[1].mode, combat::pmode::KNOCKBACK);
    for _ in 0..10 {
        area.clear_update_data();
        game.frame += 1;
        area.st.frame = game.frame;
        area.move_units(&mut game, &mut Vec::new());
        if area.st.units[1].mode == combat::pmode::NEUTRAL {
            break;
        }
    }
    assert_eq!(area.st.units[1].mode, combat::pmode::NEUTRAL);
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.apply_cold(3, 10, 0);
        ctx.apply_cold(3, 10, 1);
    });
    let [first, second] = [0usize, 1].map(|id| {
        let unit = &area.st.units[id];
        let deltas = crate::monster::states::delta_packets(0, unit.guid, &unit.states, &area.st.rules.states);
        assert_eq!(deltas.len(), 1);
        deltas.concat()
    });
    let unit = &area.st.units[1];
    let idle = combat::player_mode_packet(unit.guid, 7, unit.pos, 0, unit.stat(stat::HITPOINTS), unit.stat(stat::MAXHP));
    let observer = [first.clone(), idle, second.clone()].concat();
    assert_eq!(room_pass(&mut game, &mut area), [observer, [first, second].concat()]);
}

#[test]
fn zero_point_walk_links_idle_before_hit_and_monster_walk_for_both_viewers() {
    let (mut game, mut area) = encounter();
    assert_eq!(area.st.units[0].mode, combat::pmode::NEUTRAL);
    walk_in_place(&mut game, &mut area);
    assert_eq!(game.update_list, [0]);
    hit(&mut game, &mut area);
    assert_eq!(area.st.units[0].update_link, 0);
    area.with_ctx(|ctx| {
        ctx.um(2).target = Some(0);
        ctx.set_anim_mode(2, mode::WALK);
    });
    let mark = frame::link_mark(&game);
    // Only the observer receives idle, immediately before the hit.
    check_hit_pass(&mut game, &mut area, mark, [&[0x68, 0x0D], &[0x68, 0x0D, 0x0D]]);

    game.frame += 1;
    area.st.frame = game.frame;
    assert!(!game.clients[0].linked);
    assert!(game.update_list.is_empty());
    attack(&mut area);
    hit(&mut game, &mut area);
    assert_ne!(area.st.units[0].update_link, 0);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x0D, 0x6C]; 2]);
}

#[test]
fn zero_point_walk_places_hit_between_a_later_stop_and_an_earlier_walk() {
    let (mut game, mut area) = encounter();
    area.with_ctx(|ctx| ctx.set_anim_mode(2, mode::WALK));
    check_updates(&mut game, &mut area, &[(0x30, 0x67)]);

    area.with_ctx(|ctx| ctx.set_anim_mode(3, mode::WALK));
    area.st.link_marks.insert(3, frame::link_mark(&game));
    walk_in_place(&mut game, &mut area);
    hit(&mut game, &mut area);
    area.with_ctx(|ctx| ctx.set_anim_mode(2, mode::NEUTRAL));
    let mark = frame::link_mark(&game);
    check_hit_pass(&mut game, &mut area, mark, [&[0x6D, 0x0D, 0x67], &[0x6D, 0x0D, 0x0D, 0x67]]);
}

#[test]
fn zero_point_walk_keeps_existing_egress_and_hit_links() {
    let (mut game, mut area) = encounter();
    frame::link_unit(&mut game, 0);
    frame::link_unit(&mut game, 1);
    walk_in_place(&mut game, &mut area);
    assert_eq!(game.update_list, [0, 1]);
    hit(&mut game, &mut area);
    attack(&mut area);
    check_hit_pass(&mut game, &mut area, (2, 0), [&[0x6C, 0x0D], &[0x6C, 0x0D, 0x0D]]);

    hit(&mut game, &mut area);
    let stamp = area.st.units[0].update_link;
    assert_ne!(stamp, 0);
    attack(&mut area);
    walk_in_place(&mut game, &mut area);
    assert_eq!(area.st.units[0].update_link, stamp);
    assert_eq!(area.st.link_marks[&0], (0, 0));
    check_hit_pass(&mut game, &mut area, (1, 0), [&[0x6C, 0x0D], &[0x6C, 0x0D, 0x0D]]);
}

#[test]
fn zero_point_walk_rejected_during_hit_recovery_does_not_link_idle() {
    let (mut game, mut area) = encounter();
    area.st.units[0].mode = combat::pmode::GETHIT;
    let (moving, _) = try_owner_walk(&mut area, &mut game, [94, 100]);
    assert!(!moving);
    assert_eq!(area.st.units[0].mode, combat::pmode::GETHIT);
    assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((0, 0)));
    assert!(!area.st.units[0].do_update);
    assert!(!game.clients[0].linked);
    assert!(game.update_list.is_empty());
}

#[test]
fn player_cold_expiry_keeps_its_place_between_monster_updates() {
    let (mut game, mut area) = encounter();
    area.with_ctx(|ctx| ctx.apply_cold(3, 1, 0));
    area.clear_update_data();
    game.frame += 1;
    area.st.frame = game.frame;

    area.with_ctx(|ctx| ctx.um(3).request_mode_update());
    area.dispatch_timers(area.st.frame as i32, &[TimerFamily::Player], Some(&mut game), &mut |_, _, _, _| {});
    area.with_ctx(|ctx| ctx.um(2).request_mode_update());

    let player = &area.st.units[0];
    let off = crate::monster::states::delta_packets(0, player.guid, &player.states, &area.st.rules.states);
    assert_eq!(off.len(), 1);
    assert_eq!(off[0][0], 0xA9);
    let expected = [neutral_packet(&area, 2), off.concat(), neutral_packet(&area, 3)].concat();
    assert_eq!(room_pass(&mut game, &mut area), [expected.clone(), expected]);
}

#[test]
fn cold_before_hit_orders_the_whole_player_update_for_both_viewers() {
    let (mut game, mut area) = encounter();
    area.with_game_ctx(Some(&mut game), |ctx| ctx.apply_cold(3, 10, 0));
    hit(&mut game, &mut area);
    attack(&mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0D, 0xA8]; 2]);
}

#[test]
fn unchanged_player_state_reserves_a_later_hit_without_sending_a_delta() {
    let (mut game, mut area) = encounter();
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.set_state(0, u32::MAX, false);
        assert_eq!(ctx.u(0).update_link, 0);
        ctx.set_state(0, super::super::STATE_COLD, false);
    });
    attack(&mut area);
    hit(&mut game, &mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0D]; 2]);
}

#[test]
fn melee_release_without_charges_reserves_the_attackers_later_hit_for_both_viewers() {
    use super::super::stat;

    let (mut game, mut area) = encounter();
    area.with_game_ctx(Some(&mut game), |ctx| {
        let mut landed = Damage { result_flags: 1, dmg_total: 1 << 8, ..Damage::default() };
        ctx.um(0).target = Some(4);
        // Neither a distant target nor a miss in reach runs the release.
        ctx.release_charge_up_attack(0, combat::skill::ATTACK, Some(&landed));
        assert_eq!(ctx.u(0).update_link, 0);
        ctx.um(4).pos = (96, 100);
        ctx.release_charge_up_attack(0, combat::skill::ATTACK, Some(&Damage::default()));
        assert_eq!(ctx.u(0).update_link, 0);

        // A basic swing releases before its target reacts, even without charges.
        ctx.release_charge_up_attack(0, combat::skill::ATTACK, Some(&landed));
        assert!(!ctx.u(0).states.has_changes());
        let target = ctx.um(4);
        target.set(stat::MAXHP, 8 << 8);
        target.set(stat::HITPOINTS, 7 << 8);
        target.set(stat::LAST_SENT_HP_PCT, 128);
        ctx.get_hit_calculation(0, 4, &mut landed);
    });
    attack(&mut area);
    hit(&mut game, &mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0C, 0x0D]; 2]);
}

#[test]
fn overlay_before_hit_reserves_the_player_link_even_when_replaced() {
    let (mut game, mut area) = encounter();
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.set_unit_overlay(0, -1);
        assert_eq!(ctx.u(0).update_link, 0);
        ctx.set_unit_overlay(0, 0x36);
    });
    attack(&mut area);
    area.with_game_ctx(Some(&mut game), |ctx| ctx.set_unit_overlay(0, 7));
    hit(&mut game, &mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0D, 0x11]; 2]);
}

#[test]
fn hit_then_attack_sends_the_attack_before_the_whole_player_update() {
    let (mut game, mut area) = encounter();
    hit(&mut game, &mut area);
    area.st.combat.overlays.insert(0, 7);
    attack(&mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0D, 0x11]; 2]);
}

#[test]
fn attack_then_hit_keeps_the_player_first_even_if_the_attack_refreshes() {
    let (mut game, mut area) = encounter();
    attack(&mut area);
    hit(&mut game, &mut area);
    attack(&mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x0D, 0x6C]; 2]);
}

#[test]
fn suppressed_health_update_keeps_earlier_monster_and_player_hits_in_order() {
    let (mut game, mut area) = encounter();
    frame::set_event(&mut game, 0, frame::PlayerTimer::Regen, 1);
    game.frame = 1;
    area.st.frame = 1;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.hitpoints = vitals.max_life * 7 / 8;
    vitals.hpregen = -1;
    vitals.last_sent_hp_pct = 116;
    area.sync_players_in(&game);

    // Both impacts precede the player timers. Losing a fraction of a life
    // point crosses the reporting threshold during regeneration.
    area.with_ctx(|ctx| ctx.set_anim_mode(2, mode::GET_HIT));
    hit(&mut game, &mut area);
    area.sync_players_out(&mut game);
    area.dispatch_player_vitals(&mut game, 1);
    assert_eq!(game.clients[0].staged_health[0].hp_pct128, 111);
    area.with_ctx(|ctx| ctx.um(3).request_mode_update());
    let mark = frame::link_mark(&game);
    check_hit_pass(&mut game, &mut area, mark, [&[0x6D, 0x0D, 0x69]; 2]);
}

#[test]
fn a_hit_between_monster_modes_precedes_the_walk_and_unstamped_health() {
    let (mut game, mut area) = encounter();
    area.with_ctx(|ctx| {
        ctx.um(3).target = Some(0);
        ctx.set_anim_mode(3, mode::WALK);
    });
    hit(&mut game, &mut area);
    attack(&mut area);
    area.st.units[4].upgrade_life = true;
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0D, 0x68, 0x0C]; 2]);
}

#[test]
fn hit_recovery_keeps_its_place_between_monster_modes_for_both_viewers() {
    let (mut game, mut area) = encounter();
    area.st.combat.rules = Some(combat::CombatRules::default());
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.um(4).target = Some(0);
        ctx.set_anim_mode(4, mode::WALK);
        // Half the player's maximum life guarantees recovery without a random roll.
        ctx.player_get_hit(3, 0, &Damage { result_flags: 5, dmg_total: 0x200 << 8, ..Damage::default() });
        assert_eq!(ctx.u(0).mode, combat::pmode::GETHIT);
    });
    attack(&mut area);
    area.link_dirty_units(&mut game);
    for index in 0..2 {
        area.send_unit_updates(&mut game, index, (0, 0), &mut |_, _, _, _| Vec::new());
        let packets = crate::live_quest_tests::queued_frames(&game.clients[index]);
        let opcodes: Vec<_> = packets.iter().map(|p| p[0]).collect();
        assert_eq!(opcodes, [0x6C, 0x0D, 0x68], "recipient {index}");
        assert_eq!(packets[1][6], 6);
    }
}

#[test]
fn repeated_hits_keep_the_first_link_until_the_next_frame() {
    let (mut game, mut area) = encounter();
    hit(&mut game, &mut area);
    attack(&mut area);
    hit(&mut game, &mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x6C, 0x0D]; 2]);

    game.frame += 1;
    area.st.frame = game.frame;
    attack(&mut area);
    hit(&mut game, &mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x0D, 0x6C]; 2]);
}

#[test]
fn a_hit_keeps_an_existing_egress_or_area_link() {
    let (mut game, mut area) = encounter();
    frame::link_unit(&mut game, 0);
    attack(&mut area);
    hit(&mut game, &mut area);
    check_hit_pass(&mut game, &mut area, (1, 0), [&[0x6C, 0x0D]; 2]);

    area.st.combat.overlays.insert(0, 7);
    hit(&mut game, &mut area);
    attack(&mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x0D, 0x11, 0x6C]; 2]);
}

#[test]
fn hits_and_attacks_stay_between_object_links_and_respect_earlier_monster_marks() {
    use d2_gs::skill_casts::CastPacket;
    let (mut game, mut area) = encounter();
    let object = CastPacket::ObjectState { unit_type: 2, unit_id: 9, message: 3, targetable: true, anim_mode: 1 }.encode();
    frame::link_object(&mut game, ROOM, vec![object.clone()]);
    hit(&mut game, &mut area);
    attack(&mut area);
    area.with_ctx(|ctx| {
        ctx.um(3).target = Some(0);
        ctx.set_anim_mode(3, mode::WALK);
    });
    area.st.link_marks.insert(3, (0, 0));
    let mark = frame::link_mark(&game);
    frame::link_object(&mut game, ROOM, vec![object]);
    check_hit_pass(&mut game, &mut area, mark, [&[0x0E, 0x6C, 0x0D, 0x0E, 0x68]; 2]);
}

#[test]
fn each_recipient_visits_rooms_before_comparing_hit_and_attack_order() {
    let (mut game, mut area) = encounter();
    area.st.units[2].room = Some(ROOM + 1);
    game.clients[0].adjacent_rooms = vec![ROOM, ROOM + 1];
    game.clients[1].adjacent_rooms = vec![ROOM + 1, ROOM];
    hit(&mut game, &mut area);
    attack(&mut area);
    check_hit_pass(&mut game, &mut area, (0, 0), [&[0x0D, 0x6C], &[0x6C, 0x0D]]);
}

fn passive_reaction_encounter() -> (Game, Area) {
    let (mut game, mut area) = encounter();
    game.clients[0].class = 0;
    area.st.units[0].class = 0;
    let mut skills = vec![combat::SkillRow::default(); 19];
    for (id, state) in [(13, combat::STATE_DODGE), (18, combat::STATE_AVOID)] {
        skills[id] = combat::SkillRow { passivestate: state, passivestat: std::array::from_fn(|k| [if id == 13 { 338 } else { 339 }].get(k).copied().unwrap_or(-1)), ..Default::default() };
    }
    area.st.combat.rules = Some(combat::CombatRules { skills: skills.into(), ..Default::default() });
    area.st.combat.skill_levels.insert(0, [(13, 1), (18, 1)].into());
    assert!(combat::skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    // Send the passive states separately so they cannot reserve the reaction's place.
    room_pass(&mut game, &mut area);
    let player = &area.st.units[0];
    assert_eq!((player.mode, player.update_link), (combat::pmode::NEUTRAL, 0));
    assert!(!combat::player_linked(&area.st, player));
    assert!(game.update_list.is_empty());
    (game, area)
}

#[test]
fn dodge_and_avoid_keep_the_first_player_link_for_both_viewers() {
    use d2_gs::skill_casts::CastPacket;

    for (flags, skill) in [(0x80, 13), (0x100, 18)] {
        for already_linked in [false, true] {
            let (mut game, mut area) = passive_reaction_encounter();
            if already_linked {
                // An unchanged state reserves the link without adding another packet.
                area.with_game_ctx(Some(&mut game), |ctx| ctx.set_state(0, super::super::STATE_COLD, false));
                attack(&mut area);
            }
            let first = area.st.units[0].update_link;
            assert_eq!(first != 0, already_linked);
            area.with_game_ctx(Some(&mut game), |ctx| {
                ctx.player_get_hit(3, 0, &Damage { result_flags: flags, ..Damage::default() });
                assert_eq!((ctx.u(0).mode, ctx.u(0).target), (combat::pmode::SKILL1, Some(3)));
            });
            if already_linked {
                assert_eq!(area.st.units[0].update_link, first);
            } else {
                attack(&mut area);
            }

            area.link_dirty_units(&mut game);
            for index in 0..2 {
                area.send_unit_updates(&mut game, index, (0, 0), &mut |_, _, _, _| Vec::new());
                let packets = crate::live_quest_tests::queued_frames(&game.clients[index]);
                let opcodes: Vec<_> = packets.iter().map(|p| p[0]).collect();
                assert_eq!(opcodes, [0x6C, 0x4C], "skill {skill}, linked {already_linked}, recipient {index}");
                assert!(matches!(ServerMessage::decode(&packets[1]).unwrap(), ServerMessage::Cast(CastPacket::OnUnit {
                    unit_type: 0, unit_id: 1, skill: id, level: 1, target_type: 1, target_id: 0x20, ..
                }) if id == skill));
            }
        }
    }
}

#[test]
fn dodge_and_avoid_refused_during_hit_recovery_leave_the_player_unlinked() {
    for flags in [0x80, 0x100] {
        let (mut game, mut area) = passive_reaction_encounter();
        area.st.units[0].mode = combat::pmode::GETHIT;
        area.with_game_ctx(Some(&mut game), |ctx| {
            ctx.player_get_hit(3, 0, &Damage { result_flags: flags, ..Damage::default() });
        });
        let player = &area.st.units[0];
        assert_eq!((player.mode, player.update_link), (combat::pmode::GETHIT, 0));
        assert!(!combat::player_linked(&area.st, player));
        assert!(game.update_list.is_empty());
        attack(&mut area);
        check_updates(&mut game, &mut area, &[(0x30, 0x6C)]);
    }
}
