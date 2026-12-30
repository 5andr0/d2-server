//! Simulate spawning, timers, movement, combat and death for one area.
//!
//! Send room updates to each client after processing the frame timers.
//!
//! Unresolved details include path stepping and type overrides, death direction, attack hit-check
//! timing, player mode packets and player versus monster update order. Movement currently advances
//! in a straight line by `velocity * 16` fixed-point units per frame until contact. Attack checks
//! hits at the start.

use std::collections::BTreeMap;

use crate::egress::frame::{Client, Game, PlayerTimer, STATE_IN_GAME, STATE_JOINING};
use crate::egress::vitals::{self, PlayerMode};
use crate::item::walk::{InteractionMove, WalkAction, WalkRequest};
use crate::terror_zone::ActiveZone;
use crate::unit_timers::mixed::{UnitTimerEdits, UnitTimerQueue};
use crate::unit_timers::{TimerFamily, UnitTimer};

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_gs::skill_casts::CastPacket;

use super::ai::{self, AiGeneral, AiHost, AiMonster, AiParam, ModeChange, MonStatsAi, UNIT_MONSTER, UNIT_PLAYER, UnitId, mode};
use super::components::{self, MonsterRegion};
use super::anim::{self, AnimState, EVENT_END_ANIM, EVENT_MODE_CHANGE, SpeedStats};
use super::damage::{self, Damage, DamageHost, ItemId};
use super::defense::{self, DefenseHost};
use super::experience;
use super::hit::{self, HitHost, StateArgs, apply_percent};
use super::msg::{self, MonsterView};
use super::states::{self, Expire, StatList, StateRules, UnitStates};
use super::unit_queue::{self, DrainView, QueuedMsg};
use super::tables::{AnimRecord, ExperienceTable, MonClass, MonLvl, flag};
use crate::path::{
    CollisionMap, DynamicPath, Footprint, PathEnv, PathTarget, RoomGrid, TargetRef, UnitKind, COLLIDE_PLAYER,
    PATTERN_SMALL_NO_PRESENCE, PATTERN_SMALL_UNIT,
};
use crate::preset_resources::act1_town::moor_border::room_population::CreationLevel;
use crate::seed::Seed;

/// The player combat (bow missiles, leech, player get-hit/block/death, party experience).
#[path = "combat.rs"]
pub(crate) mod combat;

/// Live AI decision hooks.
#[path = "live_ai.rs"]
pub(crate) mod ai_view;

mod herald;
mod monster_status;

#[cfg(test)]
#[path = "live_ai_tests.rs"]
mod ai_view_tests;

#[cfg(test)]
#[path = "dirty_room_tests.rs"]
mod dirty_room_tests;

#[cfg(test)]
mod elemental_tests;

#[cfg(test)]
mod damage_town_tests;

#[cfg(test)]
mod walk_timer_tests;

#[cfg(test)]
mod placement_tests;

#[cfg(test)]
mod terror_zone_tests;

#[cfg(test)]
mod cast_visibility_tests {
    use super::*;
    use crate::egress::vitals::PlayerVitals;
    use d2_gs::skill_casts::parse_cast;

    // Both observers see room 1. Only the first also sees the target in room 2.
    fn encounter(player_room: u32, monster_room: u32) -> (Area, Game) {
        let mut game = Game::default();
        let players = [0, 1, 2].map(|client| {
            let unit = PlayerVitals {
                hitpoints: 4 << 8,
                max_life: 4 << 8,
                position: (100 + 3 * client as u32, 100),
                path_sp1: Some((310 + client as u32, 420)),
                ..Default::default()
            };
            game.clients.push(Client {
                guid: 10 + client as u32,
                room: Some([player_room, 3, 4][client]),
                adjacent_rooms: if client == 1 { vec![1, 2] } else { vec![1] },
                unit: Some(unit),
                ..Default::default()
            });
            PlayerSpec {
                client, strength: 20, dexterity: 20, armor_class: 0, tohit: 0, tohit_factor: 5,
                seed: (1, 2), vitality: 20, energy: 15, stats: &[],
            }
        });
        let monster = SpawnSpec { guid: 20, x: 110, y: 105, seed: (3, 4), room: monster_room, class: None, creation_level: None };
        let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &players, &[monster]);
        area.st.combat.rules = Some(combat::CombatRules::default());
        area.st.combat.sorc.cursor.insert(0, (90, 91));
        area.st.units[3].path.dynamic.as_mut().unwrap().set_sp1(530, 640);
        (area, game)
    }

    fn only_cast(packets: &[Vec<u8>]) -> CastPacket {
        assert_eq!(packets.len(), 1);
        parse_cast(&packets[0]).unwrap().0
    }

    fn walking_caster() -> (Area, Game) {
        let (mut area, mut game) = encounter(1, 2);
        // A two-frame cast with no action marker isolates the order and animation timers.
        let mut skills = vec![combat::SkillRow::default(); 37];
        skills[36] = combat::SkillRow { flags: 0x400, anim: combat::pmode::CAST as i32, ..Default::default() };
        area.st.combat.rules.as_mut().unwrap().skills = skills.into();
        let mut arms = combat::Arms::default();
        arms.cast.frames = 2;
        area.st.combat.arms.insert(0, arms);
        area.st.combat.skill_levels.entry(0).or_default().insert(36, 1);
        area.select_skill(0, 36, true);
        crate::character::live_world::sp1_tests::owner_walk(&mut area, &mut game, [100, 108]);
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((100, 108)));
        (area, game)
    }

    fn point_command(area: &mut Area, game: &mut Game, x: i32, y: i32) {
        area.player_skill_at_hand(game, 0, true, x, y);
        area.write_back_command_costs(game, 0);
    }

    #[test]
    fn point_cast_replaces_sp1_but_keeps_the_saved_walk_destination() {
        let (mut area, mut game) = walking_caster();
        point_command(&mut area, &mut game, 107, 96);
        let player = &area.st.units[0];
        assert_eq!(player.mode, combat::pmode::CAST);
        assert_eq!(player.path.walk_target, [107, 96]);
        assert_eq!(player.path.walk_saved_target, [100, 108]);
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((107, 96)));
        let parts = combat::player_parts(&area.st, &game, 1, player);
        assert!(matches!(only_cast(&parts.mode), CastPacket::AtPoint { queued: false, skill: 36, x: 107, y: 96, .. }));
    }

    #[test]
    fn point_cast_survives_the_next_frame_sync() {
        let (mut area, mut game) = walking_caster();
        point_command(&mut area, &mut game, 107, 96);
        area.game_loop(&mut game).unwrap();
        assert_eq!(area.st.units[0].mode, combat::pmode::CAST);
        assert_eq!(area.st.units[0].path.walk_target, [107, 96]);
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((107, 96)));
    }

    #[test]
    fn entity_cast_after_point_cast_uses_retained_sp1_only_for_hidden_targets() {
        let (mut area, mut game) = walking_caster();
        point_command(&mut area, &mut game, 107, 96);
        area.game_loop(&mut game).unwrap();
        area.game_loop(&mut game).unwrap();
        assert_eq!(area.st.units[0].mode, combat::pmode::NEUTRAL);
        area.player_attack(&game, 0, UNIT_MONSTER, 20);
        area.write_back_command_costs(&mut game, 0);
        assert_eq!(game.update_list, [0]);
        let player = &area.st.units[0];
        assert_eq!(player.target, Some(3));
        let near = combat::player_parts(&area.st, &game, 1, player);
        let far = combat::player_parts(&area.st, &game, 2, player);
        assert!(matches!(only_cast(&near.mode), CastPacket::OnUnit { queued: false, skill: 36, target_type: 1, target_id: 20, .. }));
        assert!(matches!(only_cast(&far.mode), CastPacket::AtPoint { queued: false, unit_id: 10, skill: 36, x: 107, y: 96, .. }));
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((107, 96)));
    }

    #[test]
    fn rejected_point_commands_keep_the_walk_or_cast_sp1() {
        let (mut area, mut game) = walking_caster();
        point_command(&mut area, &mut game, 151, 100);
        assert_eq!(area.st.units[0].mode, combat::pmode::WALK);
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((100, 108)));
        point_command(&mut area, &mut game, 107, 96);
        area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
        point_command(&mut area, &mut game, 104, 103);
        assert_eq!(area.st.units[0].path.walk_target, [107, 96]);
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((107, 96)));

        area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
        point_command(&mut area, &mut game, 104, 103);
        assert_eq!(area.st.units[0].path.walk_target, [104, 103]);
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((104, 103)));
    }

    #[test]
    fn hidden_monster_uses_caster_sp1_for_mode_and_target_sp1_for_queue() {
        let (mut area, game) = encounter(1, 2);
        area.st.combat.current_skill.insert(0, combat::skill::ATTACK);
        let player = &mut area.st.units[0];
        player.mode = combat::pmode::ATTACK1;
        player.do_update = true;
        player.target = Some(3);
        player.queue.push(QueuedMsg::CastOnUnit { skill: 500, level: 3, target_type: 1, target_guid: 20, item_effect: 2 });

        let parts = |client| combat::player_parts(&area.st, &game, client, &area.st.units[0]);
        assert!(parts(0).mode.is_empty());
        let near = parts(1);
        let far = parts(2);
        assert!(matches!(only_cast(&near.mode), CastPacket::OnUnit { queued: false, target_type: 1, target_id: 20, .. }));
        assert!(matches!(only_cast(&near.queue), CastPacket::OnUnit { queued: true, target_type: 1, target_id: 20, .. }));
        assert!(matches!(only_cast(&far.mode), CastPacket::AtPoint { queued: false, unit_id: 10, x: 310, y: 420, .. }));
        assert!(matches!(only_cast(&far.queue), CastPacket::AtPoint { queued: true, skill: 500, x: 530, y: 640, item_effect: 2, .. }));

        area.st.combat.cast_to_owner.insert(0);
        let owner = combat::player_parts(&area.st, &game, 0, &area.st.units[0]);
        assert_eq!(owner.mode, far.mode);

        area.st.units[0].target = None;
        // A point command has set the cursor but has not written it back to vitals yet.
        area.st.combat.sorc.cast_sp1.insert(0);
        area.st.units[0].queue.clear();
        area.st.units[0].queue.push(QueuedMsg::CastAtPoint { skill: 500, level: 3, x: 88, y: 89, item_effect: 2 });
        let point = combat::player_parts(&area.st, &game, 2, &area.st.units[0]);
        assert!(matches!(only_cast(&point.mode), CastPacket::AtPoint { queued: false, x: 90, y: 91, .. }));
        assert!(matches!(only_cast(&point.queue), CastPacket::AtPoint { queued: true, x: 88, y: 89, .. }));
    }

    fn live_room(near: Vec<u32>) -> ai_view::LiveRoom {
        ai_view::LiveRoom {
            rect: [80, 80, 50, 50],
            near,
            seed: Seed::from_words(1, 2),
            town: false,
            los_draw: false,
            level: 8,
            populated: true,
        }
    }

    #[test]
    fn player_casts_follow_control_adjacency_during_room_reveal() {
        let (mut area, mut game) = encounter(1, 2);
        area.set_rooms([(2, live_room(vec![1, 2])), (4, live_room(vec![1, 4]))]);
        area.st.combat.current_skill.insert(0, combat::skill::ATTACK);
        let player = &mut area.st.units[0];
        player.mode = combat::pmode::ATTACK1;
        player.do_update = true;
        player.target = Some(3);
        player.queue.push(QueuedMsg::CastOnUnit { skill: 500, level: 3, target_type: 1, target_guid: 20, item_effect: 2 });

        // Check the reveal and regular update against the same undrained queue.
        let casts = |area: &Area, game: &Game| {
            let player = &area.st.units[0];
            let reveal = combat::player_init_messages(&area.st, game, 2, player, None);
            let parts = combat::player_parts(&area.st, game, 2, player);
            assert_eq!(reveal, [parts.mode[0].clone(), parts.queue[0].clone()]);
            (only_cast(&parts.mode), only_cast(&parts.queue))
        };

        // The control unit has arrived before the target's room is revealed.
        area.st.units[2].sync_player_room(Some(2));
        game.clients[2].unit_room = Some(2);
        let (active, queued) = casts(&area, &game);
        assert!(matches!(active, CastPacket::AtPoint { queued: false, x: 310, y: 420, .. }));
        assert!(matches!(queued, CastPacket::OnUnit { queued: true, target_id: 20, item_effect: 2, .. }));

        game.clients[2].adjacent_rooms.push(2);
        game.clients[2].room = Some(2);
        let (active, queued) = casts(&area, &game);
        assert!(matches!(active, CastPacket::OnUnit { queued: false, target_id: 20, .. }));
        assert!(matches!(queued, CastPacket::OnUnit { queued: true, target_id: 20, .. }));

        // The old room remains revealed after the control unit leaves.
        area.st.units[2].sync_player_room(Some(4));
        game.clients[2].unit_room = Some(4);
        let (active, queued) = casts(&area, &game);
        assert!(matches!(active, CastPacket::AtPoint { queued: false, x: 530, y: 640, .. }));
        assert!(matches!(queued, CastPacket::AtPoint { queued: true, x: 530, y: 640, item_effect: 2, .. }));

        // A retained slot no longer resolves after removal. The queue still owns the GUID.
        area.st.combat.summon.freed.insert(3);
        let (active, queued) = casts(&area, &game);
        assert!(matches!(active, CastPacket::AtPoint { queued: false, x: 310, y: 420, .. }));
        assert!(matches!(queued, CastPacket::OnUnit { queued: true, target_type: 1, target_id: 20, item_effect: 2, .. }));
    }

    #[test]
    fn monster_reveal_and_dirty_cast_track_room_membership_during_relocation() {
        let (mut area, mut game) = encounter(2, 1);
        area.clear_update_data();
        area.set_rooms([(2, live_room(vec![1, 2])), (4, live_room(vec![1, 4]))]);
        let monster = &mut area.st.units[3];
        monster.mode = mode::SEQUENCE;
        monster.target = Some(0);
        monster.do_update = true;
        monster.queue.push(QueuedMsg::CastOnUnit { skill: 160, level: 1, target_type: 0, target_guid: 10, item_effect: 0 });
        area.st.combat.current_skill.insert(3, 160);
        area.st.init_mark = area.st.units.len();

        // The player has arrived in room 2. So far the client has received only
        // the caster's room. Only the queued cast can already name the target.
        area.st.units[2].sync_player_room(Some(2));
        game.clients[2].unit_room = Some(2);
        let reveal = area.init_unit_packets(&game, 2, 3);
        assert_eq!(reveal.iter().map(|p| p[0]).collect::<Vec<_>>(), [0xAC, 0xAA, 0x99, 0x4D]);
        assert!(matches!(only_cast(&reveal[3..]), CastPacket::AtPoint { queued: false, x: 530, y: 640, .. }));

        // The other viewer already holds both rooms. Once room 2 is revealed,
        // the ordinary update sends the mode before the queued cast to both.
        game.clients[2].adjacent_rooms.push(2);
        for viewer in [1, 2] {
            let packets = area.monster_update(&game, viewer, 3, Some(viewer as UnitId));
            assert!(matches!(only_cast(&packets[..1]), CastPacket::OnUnit { queued: false, target_id: 10, .. }));
            assert!(matches!(only_cast(&packets[1..]), CastPacket::OnUnit { queued: true, target_id: 10, .. }));
        }

        // A departure can leave the old target visible until its room is hidden.
        // Both packets now use the target's point.
        game.clients[2].room = Some(2);
        game.clients[2].unit_room = Some(4);
        area.st.units[2].sync_player_room(Some(4));
        let packets = area.monster_update(&game, 2, 3, Some(2));
        assert!(matches!(only_cast(&packets[..1]), CastPacket::AtPoint { queued: false, x: 310, y: 420, .. }));
        assert!(matches!(only_cast(&packets[1..]), CastPacket::AtPoint { queued: true, x: 310, y: 420, .. }));
    }

    #[test]
    fn monster_queue_reads_hidden_players_retained_sp1_at_delivery() {
        let (mut area, mut game) = encounter(2, 1);
        let monster = &mut area.st.units[3];
        monster.queue.push(QueuedMsg::CastOnUnit { skill: 500, level: 3, target_type: 0, target_guid: 10, item_effect: 2 });
        game.clients[0].unit.as_mut().unwrap().path_sp1 = Some((0, 701));
        let near = area.st.drain_queue(&game, 1, &area.st.units[3]);
        let far = area.st.drain_queue(&game, 2, &area.st.units[3]);
        assert!(matches!(only_cast(&near), CastPacket::OnUnit { queued: true, target_type: 0, target_id: 10, .. }));
        assert!(matches!(only_cast(&far), CastPacket::AtPoint { queued: true, unit_id: 20, x: 0, y: 701, .. }));
    }

    #[test]
    fn monster_queue_keeps_the_guid_of_a_departed_player() {
        let (mut area, mut game) = encounter(2, 1);
        area.queue_message(3, QueuedMsg::CastOnUnit { skill: 36, level: 3, target_type: 0, target_guid: 10, item_effect: 1 });
        // Losing the room alone leaves the player registered.
        area.st.units[0].sync_player_room(None);
        let hidden = area.st.drain_queue(&game, 1, &area.st.units[3]);
        assert!(matches!(only_cast(&hidden), CastPacket::AtPoint { queued: true, x: 310, y: 420, .. }));

        area.remove_player(0);
        game.clients[0] = Client::default();
        for recipient in [1, 2] {
            let packets = area.st.drain_queue(&game, recipient, &area.st.units[3]);
            assert_eq!(only_cast(&packets), CastPacket::OnUnit {
                queued: true, unit_type: 1, unit_id: 20, skill: 36, level: 3, target_type: 0, target_id: 10, item_effect: 1,
            });
        }
    }

    #[test]
    fn queued_cast_resolves_object_targets_by_room_and_keeps_guid_after_removal() {
        const OBJECT_GUID: u32 = 0x55;
        const SKILL_OBJ_GUID: u32 = 0x66;
        const TELEKINESIS: u16 = 43;

        // Observer 1 sees rooms [1, 2]; observer 2 sees only room [1].
        let (mut area, game) = encounter(1, 2);
        area.st.ai.objects.push(ai_view::LiveObject {
            guid: OBJECT_GUID,
            class: 1,
            pos: (123, 145),
            size_x: 2,
            footprint: None,
            room: Some(2),
            mode: 0,
            is_door: false,
            monster_ok: true,
        });
        area.st.units[0].queue.push(QueuedMsg::CastOnUnit {
            skill: TELEKINESIS,
            level: 1,
            target_type: combat::skill_sor::UNIT_OBJECT,
            target_guid: OBJECT_GUID,
            item_effect: 0,
        });

        let near = combat::player_parts(&area.st, &game, 1, &area.st.units[0]);
        let far = combat::player_parts(&area.st, &game, 2, &area.st.units[0]);
        assert_eq!(only_cast(&near.queue), CastPacket::OnUnit {
            queued: true, unit_type: 0, unit_id: 10, skill: TELEKINESIS, level: 1,
            target_type: combat::skill_sor::UNIT_OBJECT, target_id: OBJECT_GUID, item_effect: 0,
        });
        assert_eq!(only_cast(&far.queue), CastPacket::AtPoint {
            queued: true, unit_type: 0, unit_id: 10, skill: u32::from(TELEKINESIS), level: 1,
            x: 123, y: 145, item_effect: 0,
        });

        // Unlinking the object's room leaves it in the table without a room: both observers get 0x9A.
        area.st.ai.objects[0].room = None;
        for recipient in [1, 2] {
            let parts = combat::player_parts(&area.st, &game, recipient, &area.st.units[0]);
            assert_eq!(only_cast(&parts.queue), CastPacket::AtPoint {
                queued: true, unit_type: 0, unit_id: 10, skill: u32::from(TELEKINESIS), level: 1,
                x: 123, y: 145, item_effect: 0,
            });
        }

        // Removing the object before delivery sends 0x99 with the target GUID to every observer.
        area.st.ai.objects.clear();
        for recipient in [1, 2] {
            let parts = combat::player_parts(&area.st, &game, recipient, &area.st.units[0]);
            assert_eq!(only_cast(&parts.queue), CastPacket::OnUnit {
                queued: true, unit_type: 0, unit_id: 10, skill: TELEKINESIS, level: 1,
                target_type: combat::skill_sor::UNIT_OBJECT, target_id: OBJECT_GUID, item_effect: 0,
            });
        }

        // Host-supplied skill objects resolve their room through the collision map when split.
        let mut map = CollisionMap::default();
        map.rooms.push(crate::path::RoomGrid::new(0, 0, 80, 200, false));
        map.rooms.push(crate::path::RoomGrid::new(80, 0, 80, 200, false));
        map.rooms.push(crate::path::RoomGrid::new(160, 0, 80, 200, false));
        map.adjacent = vec![vec![0, 1], vec![0, 1, 2], vec![1, 2]];
        area.st.map = map;
        area.st.map_rooms = true;
        area.st.combat.summon.set_skill_object(SKILL_OBJ_GUID, (175, 112), true);
        area.st.units[0].queue.clear();
        area.st.units[0].queue.push(QueuedMsg::CastOnUnit {
            skill: TELEKINESIS,
            level: 2,
            target_type: combat::skill_sor::UNIT_OBJECT,
            target_guid: SKILL_OBJ_GUID,
            item_effect: 0,
        });
        let near = combat::player_parts(&area.st, &game, 1, &area.st.units[0]);
        let far = combat::player_parts(&area.st, &game, 2, &area.st.units[0]);
        assert_eq!(only_cast(&near.queue), CastPacket::OnUnit {
            queued: true, unit_type: 0, unit_id: 10, skill: TELEKINESIS, level: 2,
            target_type: combat::skill_sor::UNIT_OBJECT, target_id: SKILL_OBJ_GUID, item_effect: 0,
        });
        assert_eq!(only_cast(&far.queue), CastPacket::AtPoint {
            queued: true, unit_type: 0, unit_id: 10, skill: u32::from(TELEKINESIS), level: 2,
            x: 175, y: 112, item_effect: 0,
        });
    }

    #[test]
    fn queued_cast_resolves_ground_and_carried_items_and_keeps_guid_after_removal() {
        use crate::item::generate::{Item, Named, mode as item_mode};
        use crate::item::ground::{GroundItem, Loot, LootData};
        use crate::item::pickup::{Inventory, UNIT_ITEM};
        use crate::item::tables::ItemTables;

        const ITEM_GUID: u32 = 0x77;
        const TELEKINESIS: u16 = 43;

        let (mut area, game) = encounter(1, 2);
        let data = std::sync::Arc::new(LootData::new(ItemTables::synthetic(vec![], vec![], vec![])));
        let mut loot = Loot::new(data, 0);
        let item = Item {
            guid: ITEM_GUID,
            class_id: 0,
            code: u32::from_le_bytes(*b"hp1 "),
            item_type: 0,
            quality: 2,
            file_index: 0,
            item_level: 1,
            version: 0x65,
            flags: 0,
            mode: item_mode::GROUND,
            page: 0,
            previous_page: 0,
            body_loc: 0,
            pos: (131, 142),
            seed: Seed::from_words(1, 2),
            item_seed: Seed::from_words(3, 4),
            init_seed: 0,
            mod_seed: 0,
            stats: BTreeMap::new(),
            variant: 0,
            prefixes: [0; 3],
            suffixes: [0; 3],
            rare_prefix: 0,
            rare_suffix: 0,
            auto_magic: 0,
            mods: Vec::new(),
            action_stamp: 0,
            unported: Vec::new(),
            socketed: Vec::new(),
            native: None,
            named: Named::default(),
        };
        loot.items.push(GroundItem::new(item.clone(), Some(2)));
        area.st.loot = Some(loot);
        area.st.units[0].queue.push(QueuedMsg::CastOnUnit {
            skill: TELEKINESIS,
            level: 1,
            target_type: UNIT_ITEM,
            target_guid: ITEM_GUID,
            item_effect: 0,
        });

        let near = combat::player_parts(&area.st, &game, 1, &area.st.units[0]);
        let far = combat::player_parts(&area.st, &game, 2, &area.st.units[0]);
        assert_eq!(only_cast(&near.queue), CastPacket::OnUnit {
            queued: true, unit_type: 0, unit_id: 10, skill: TELEKINESIS, level: 1,
            target_type: UNIT_ITEM, target_id: ITEM_GUID, item_effect: 0,
        });
        assert_eq!(only_cast(&far.queue), CastPacket::AtPoint {
            queued: true, unit_type: 0, unit_id: 10, skill: u32::from(TELEKINESIS), level: 1,
            x: 131, y: 142, item_effect: 0,
        });

        // Picking up the item clears its room while keeping it registered: both observers get 0x9A.
        let loot = area.st.loot.as_mut().unwrap();
        loot.items.clear();
        let mut carried = item;
        carried.mode = item_mode::CONTAINER;
        carried.pos = (3, 4);
        let mut inv = Inventory::default();
        inv.client = 0;
        inv.items.push(carried);
        loot.inventories.push(inv);
        for recipient in [1, 2] {
            let parts = combat::player_parts(&area.st, &game, recipient, &area.st.units[0]);
            assert_eq!(only_cast(&parts.queue), CastPacket::AtPoint {
                queued: true, unit_type: 0, unit_id: 10, skill: u32::from(TELEKINESIS), level: 1,
                x: 3, y: 4, item_effect: 0,
            });
        }

        // Destroying/removing the item before delivery sends 0x99 with the target GUID.
        area.st.loot.as_mut().unwrap().inventories.clear();
        for recipient in [1, 2] {
            let parts = combat::player_parts(&area.st, &game, recipient, &area.st.units[0]);
            assert_eq!(only_cast(&parts.queue), CastPacket::OnUnit {
                queued: true, unit_type: 0, unit_id: 10, skill: TELEKINESIS, level: 1,
                target_type: UNIT_ITEM, target_id: ITEM_GUID, item_effect: 0,
            });
        }
    }
}

/// Save, free and restore monsters in idle rooms.
pub(crate) mod inactive;

/// Apply healing well effects to a player.
pub(crate) mod well;

/// Register act maps and transfer players and pets between acts.
pub(crate) mod act_change;

/// The quest hooks of the area (`crate::quest`).
#[path = "live_quest.rs"]
pub(crate) mod quest_hooks;

/// Player death checks for movement and commands.
pub(crate) mod dead_state;

/// Additional stat IDs used by the simulation.
pub(crate) mod stat {
    pub(crate) const STRENGTH: u32 = 0;
    pub(crate) const ENERGY: u32 = 1;
    pub(crate) const DEXTERITY: u32 = 2;
    pub(crate) const VITALITY: u32 = 3;
    pub(crate) const HITPOINTS: u32 = 6;
    pub(crate) const MAXHP: u32 = 7;
    pub(crate) const LEVEL: u32 = 12;
    pub(crate) const EXPERIENCE: u32 = 13;
    pub(crate) const TOHIT: u32 = 19;
    pub(crate) const TOBLOCK: u32 = 20;
    pub(crate) const MINDAMAGE: u32 = 21;
    pub(crate) const MAXDAMAGE: u32 = 22;
    pub(crate) const LASTEXP: u32 = 29;
    pub(crate) const ARMORCLASS: u32 = 31;
    pub(crate) const VELOCITYPERCENT: u32 = 67;
    pub(crate) const ATTACKRATE: u32 = 68;
    pub(crate) const OTHER_ANIMRATE: u32 = 69;
    pub(crate) const HPREGEN: u32 = 74;
    pub(crate) const ITEM_MAXHP_PERCENT: u32 = 76;
    pub(crate) const ITEM_MAXMANA_PERCENT: u32 = 77;
    pub(crate) const ITEM_GOLDBONUS: u32 = 79;
    pub(crate) const ITEM_MAGICBONUS: u32 = 80;
    pub(crate) const MONSTER_PLAYERCOUNT: u32 = 100;
    pub(crate) const CURSE_RESISTANCE: u32 = 109;
    pub(crate) const THORNS_PERCENT: u32 = 131;
    pub(crate) const SKILL_STAMINAPERCENT: u32 = 162;
    pub(crate) const SKILL_PASSIVE_STAMINAPERCENT: u32 = 163;
    pub(crate) const LAST_SENT_HP_PCT: u32 = 352;
}

/// Monster timer kinds scheduled by the area.
pub(crate) const EVENT_AI_THINK: u8 = 2;
pub(crate) const EVENT_STAT_REGEN: u8 = 3;
/// Hover text expiry event.
pub(crate) const EVENT_FREE_HOVER: u8 = 6;
/// Timed state removal event.
pub(crate) const EVENT_REMOVE_STATE: u8 = 12;
const STATE_FREEZE: u32 = 1;
const STATE_COLD: u32 = 11;
const STATE_ATTRACT: u32 = 57;
const ITEM_ARMOR_PERCENT: u32 = 16;
const STATE_SHATTER: u32 = 107;
const GET_HIT: u32 = 3;
const BLOCK: u32 = 6;
const KNOCKBACK: u32 = 13;
const STATE_UNINTERRUPTABLE: u32 = 54;
const STATE_DEATH_DELAY: u32 = 92;
/// `MonStats.BaseId` of the sand leaper family (0x4E).
const SAND_LEAPER: i32 = 0x4e;
/// The `deathDmg` base whose death hands over to its stored owner (the Siege Beasts).
const BASE_OWNER_CAST_OR_DIE: i32 = 0x1B9;
/// Player `Attack1` and `Neutral` animation modes.
const PLAYER_ATTACK1: u32 = 7;
const PLAYER_NEUTRAL: u32 = 1;
/// Monster scaling factors indexed by player count.
const PLAYER_MULTIPLIER: [i32; 9] = [0, 0, 0x32, 0x64, 0x96, 0xC8, 0xFA, 0x12C, 0x15E];
/// Short-distance lookup indexed by `dx + dy * 8`.
const DISTANCE_GRID: [i8; 64] = [
    -1, -1, -1, 0, 2, 4, 6, 8, -1, -1, 0, 1, 2, 4, 6, 8, -1, 0, 0, 2, 3, 5, 7, 8, 0, 1, 2, 2, 4, 5, 7, 8, 2, 2, 3,
    4, 5, 6, 7, 9, 4, 4, 5, 5, 6, 7, 8, 9, 6, 6, 7, 7, 7, 8, 10, 10, 8, 8, 8, 8, 9, 9, 10, 11,
];

/// The installed (or fixture) tables one monster class of the area reads.
#[derive(Clone)]
pub(crate) struct Rules {
    /// Native gameplay is independent of the legacy expansion switch.
    pub(crate) native_d2r: bool,
    pub(crate) difficulty: u8,
    pub(crate) expansion: bool,
    /// Select multiplayer scaling and difficulty-specific AI delays.
    pub(crate) multiplayer: bool,
    pub(crate) class: MonClass,
    pub(crate) ai: MonStatsAi,
    /// MonLvl rows from level 0.
    pub(crate) monlvl: Vec<MonLvl>,
    pub(crate) experience: ExperienceTable,
    /// Per-mode animation records with a default fallback.
    pub(crate) monster_anims: Vec<AnimRecord>,
    /// The `A1` hand-to-hand record per player class.
    pub(crate) player_attack: Vec<AnimRecord>,
    /// states.txt flags and the ItemStatCost send columns.
    pub(crate) states: StateRules,
    /// `DifficultyLevels.txt` `MonsterColdDivisor` of the game's difficulty.
    pub(crate) cold_divisor: i32,
}

/// One player of the area: the controlled unit of client `client`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlayerSpec {
    pub(crate) client: usize,
    pub(crate) strength: i32,
    pub(crate) dexterity: i32,
    pub(crate) armor_class: i32,
    pub(crate) tohit: i32,
    /// `CharStats.txt` ToHitFactor of the class.
    pub(crate) tohit_factor: i32,
    pub(crate) seed: (u32, u32),
    pub(crate) vitality: i32,
    pub(crate) energy: i32,
    /// Further base stats of the player's unit (item or skill stats the fixture gives it).
    pub(crate) stats: &'static [(u32, i32)],
}

/// One monster of the area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpawnSpec {
    pub(crate) guid: u32,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) seed: (u32, u32),
    pub(crate) room: u32,
    /// The monster's class when it is not the primary [`Rules`] class (one of the area's
    /// further class rules, see [`Area::with_classes`]).
    pub(crate) class: Option<i32>,
    /// Population uses the original room level for appearance and stats and has
    /// already allocated any equipment. Live spawns use their current room.
    pub(crate) creation_level: Option<CreationLevel>,
}

/// Population data beyond [`SpawnSpec`] includes monster type, modifiers and minion ownership.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MonsterTraits {
    pub(crate) guid: u32,
    /// The population spawn's original coordinate entry, before room relocation.
    pub(crate) spawn_coord: Option<(u32, usize)>,
    pub(crate) monster_type: u16,
    /// One-based tier assigned by the server to a Herald pack leader.
    pub(crate) herald_tier: u32,
    /// The umods in list order (at most nine).
    pub(crate) umods: Vec<u8>,
    /// Minion owner GUID, assignment parameter and boss transfer flag.
    pub(crate) owner: Option<(u32, bool, bool)>,
    /// Leader whose minion list receives this unit.
    pub(crate) listed_by: Option<u32>,
    /// Leader recorded as the AI owner.
    pub(crate) ai_owner: Option<u32>,
    /// Map AI transferred from the preset spawn.
    pub(crate) map_ai: Option<Vec<(i32, i32, i32)>>,
    /// Whether the preset monster is resurrected.
    pub(crate) resurrect: bool,
    /// Name seed and superunique index after population. A missing index reads as -1.
    pub(crate) name_seed: u16,
    pub(crate) boss_no: Option<i16>,
    /// Final seed after population rolls, including groups, modifiers and preset delays.
    pub(crate) seed: Option<(u32, u32)>,
    /// Advance the live unit's stream by these rolls when no final seed is supplied.
    pub(crate) group_draws: u8,
    /// Modifier initializers in population order.
    pub(crate) umod_inits: Vec<combat::umod::UmodInit>,
    /// Initial mode supplied by population. Neutral arms the ordinary think timer.
    pub(crate) mode: Option<i32>,
    /// Whether the spawn counts as a summoner.
    pub(crate) summoner: bool,
    /// Other population actions in order, including states, AI, timers and quest hooks.
    pub(crate) hooks: Vec<crate::preset_resources::act1_town::moor_border::room_population::PopulationHook>,
}

/// Movement path and monster overrides.
#[derive(Clone, Debug, Default)]
struct Path {
    /// Current dynamic path.
    dynamic: Option<Box<DynamicPath>>,
    /// Walk and Run keep their recurring timer position across rider changes.
    walk_timer: bool,
    /// Player walks run outside the area. Keep their AI inputs without taking ownership
    /// of the walker's collision, path points or target unit.
    walk_target: [u16; 2],
    walk_saved_target: [u16; 2],
    walk_new_direction: u8,
    /// Charge and knockback borrow the player's fixed position and saved movement settings.
    /// Return the final path to the host before the next ordinary move.
    host_path: Option<Box<DynamicPath>>,
    combat_path_ended: bool,
    /// Path type, velocity and step overrides. Zero leaves the default.
    override_type: i32,
    override_velocity: i32,
    override_steps: u8,
    /// Cached target and coordinates used when counting path steps.
    last_target: (Option<TargetRef>, u16, u16),
    /// Base velocity used for percentage changes.
    velocity: i32,
}

/// Default path types for mode changes.
const PATH_TYPE_NONE: i32 = 100;
const PATH_TYPE_BEST: i32 = 101;

/// One pending combat entry on the attacker.
#[derive(Clone, Debug)]
struct CombatEntry {
    target: UnitId,
    damage: Damage,
}

/// What the area did, for assertions next to the wire.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Event {
    /// A mode change of a unit (monster or player) at a frame.
    Mode { frame: u32, unit: UnitId, mode: u32 },
    /// Hit flags and total damage applied at a frame.
    Hit { frame: u32, attacker: UnitId, victim: UnitId, result: u16, damage: i32, hit_class: i32 },
    Kill { frame: u32, victim: UnitId, killer: UnitId },
    Experience { frame: u32, unit: UnitId, gain: u32, total: u32, level_up: Option<i32> },
    /// The AI row or selected branch is unsupported.
    Unported { frame: u32, unit: UnitId, what: &'static str },
    /// A monster ran its AI decision.
    Think { frame: u32, unit: UnitId, function: &'static str },
    /// Unit overlay sent as 0x11 with the room update.
    Overlay { frame: u32, unit: UnitId, overlay: u16 },
}

#[derive(Clone, Debug)]
pub(crate) struct Unit {
    pub(crate) id: UnitId,
    pub(crate) kind: u32,
    pub(crate) guid: u32,
    pub(crate) class_id: i32,
    pub(crate) mode: u32,
    pub(crate) pos: (i32, i32),
    stats: BTreeMap<u32, i32>,
    /// Combat stats on the list with flag 1.
    combat: BTreeMap<u32, i32>,
    pub(crate) states: UnitStates,
    pub(crate) seed: Seed,
    anim: AnimState,
    direction: u8,
    target: Option<UnitId>,
    path: Path,
    last_hit_class: u8,
    ai_state: i32,
    /// Pending mode update.
    pub(crate) do_update: bool,
    /// Pending life and hit class update.
    pub(crate) upgrade_life: bool,
    /// Queued 0xAB, 0x99, 0x9A and 0xA4 messages.
    queue: Vec<QueuedMsg>,
    /// Hover text expiry frame.
    hover_expire: Option<u32>,
    /// Pending hover text update.
    hover_changed: bool,
    combat_queue: Vec<CombatEntry>,
    last_attacker: Option<UnitId>,
    ai: Option<AiMonster>,
    pub(crate) room: Option<u32>,
    /// Clients that received the unit's init packet.
    revealed: Vec<usize>,
    /// Clients whose room membership differs from their last assignment. A rider can
    /// follow its host silently, or a monster can appear after a client's updates.
    silent_membership: Vec<usize>,
    /// The transfer links the rider for updates until the end of this frame.
    followed_across_rooms: bool,
    pub(crate) client: Option<usize>,
    pub(crate) class: i32,
    /// Velocity percentage on the stat list with flag 0x4000.
    velocity_list: i32,
    /// Player-form run speed is a separate modifier for the duration of the mode.
    form_run_bonus: i32,
    /// Rolled appearance components.
    pub(crate) components: [u8; 16],
    /// Stats from attached item lists (`crate::item::stats`), `stat << 16 | param`.
    pub(crate) item_stats: BTreeMap<u32, i32>,
    /// Direct equipment bonuses that participate in percentage vital formulas.
    pub(crate) flat_item_life: i32,
    pub(crate) flat_item_mana: i32,
    pub(crate) flat_item_stamina: i32,
    /// Life and stamina per vitality and mana per energy (quarter points) of a player's class.
    pub(crate) vital_rates: (u8, u8, u8),
    /// Equipment flat bonuses of the stats that state percentages scale.
    pub(crate) flat_item_ops: BTreeMap<u32, i32>,
    /// State-list vital contributions last reconciled with current life, mana and stamina:
    /// `[maxhp, item_maxhp_percent, maxmana, item_maxmana_percent, maxstamina,
    /// skill_staminapercent, skill_passive_staminapercent]`, then the derived maxima.
    applied_state_vitals: [i32; 10],
    /// Keep the attached lists for weapon switches between equipment updates.
    pub(crate) weapon_graph: Option<Box<crate::item::statlist::Graph>>,
    /// The non-base `(states + item_stats)` bonus last written into `PlayerVitals`
    /// `[max_life, max_mana, max_stamina]` by `combat::sync_out`, subtracted back on `sync_in`
    /// so the unit's base maxima do not accumulate bonuses across frames.
    pub(crate) synced_max_bonus: [i32; 3],
    /// Area contributions already included in the client's flat recovery rates.
    synced_hpregen: i32,
    synced_manarecovery: i32,
    /// Frame on which a player stat-list expiry was queued before the regeneration tick.
    expiry_before_regen: i32,
    /// Room insertion stamp. Newer units appear nearer the head.
    pub(crate) room_link: u64,
    /// First insertion in the room's per-frame update list, independent of
    /// the longer-lived room membership and the unit's allocation order.
    update_link: u64,
    /// Placement in an occupied room can happen after the previous frame's updates.
    /// Keep initialization on the room update list until the next client pass finishes.
    pending_spawn: bool,
    /// Spawn attaches alignment after class initialization. A class change skips that step.
    spawn_alignment: bool,
    /// Restored monsters carry the resurrection flag.
    pub(crate) resurrect: bool,
    /// Summoner spawn marker (mask 2).
    pub(crate) summoner: bool,
    /// Queue enchantments (0x57) for this frame. Clear both summoner markers after sending.
    pub(crate) send_enchants: bool,
    /// Authoritative in-transport flag for a dead monster corpse (untargetable while airborne).
    pub(crate) airborne: bool,
    pub(crate) god_mode: bool,
    /// The level of the room a world spawn was made in: its death and resurrection count in
    /// that level's monster region wherever it walked since.
    pub(crate) level: Option<i32>,
    /// The original inputs to MonLvl scaling, retained across zone rotations.
    terror: Option<TerrorStats>,
}

/// Current equipment snapshot supplied when evaluating state-list deltas during `equipment_graph`.
#[derive(Clone, Copy)]
struct EquipOverlay<'a> {
    item_stats: &'a BTreeMap<u32, i32>,
    flat_ops: &'a BTreeMap<u32, i32>,
    flat_vitals: [i32; 3],
}

impl Unit {
    pub(crate) fn desecrated(&self) -> bool {
        self.terror.is_some()
    }

    fn known_in_room(&self, index: usize) -> bool {
        self.revealed.contains(&index) && !self.silent_membership.contains(&index)
    }

    fn room_viewer(&self, index: usize) -> bool {
        self.revealed.contains(&index) != self.silent_membership.contains(&index)
    }

    fn forget_viewer(&mut self, index: usize) {
        self.revealed.retain(|&c| c != index);
        self.silent_membership.retain(|&c| c != index);
    }

    /// A subsequent room transition must still initialize or remove the monster.
    fn record_room_viewer(&mut self, index: usize, holds: bool) {
        if holds == self.revealed.contains(&index) {
            self.silent_membership.retain(|&c| c != index);
        } else if !self.silent_membership.contains(&index) {
            self.silent_membership.push(index);
        }
    }

    fn link_for_update(&mut self) {
        if self.kind == UNIT_MONSTER && self.room.is_some() && self.update_link == 0 {
            self.update_link = crate::unit_guids::next_room_link();
        }
    }

    fn request_mode_update(&mut self) {
        self.link_for_update();
        self.do_update = true;
    }

    pub(crate) fn sync_player_room(&mut self, room: Option<u32>) {
        if room.is_some() && self.room != room {
            // Prepend to the new room's unit list.
            self.room_link = crate::unit_guids::next_room_link();
        }
        self.room = room;
    }

    pub(crate) fn mirror_walk_path(&mut self, path: &DynamicPath) {
        self.path.walk_target = path.target;
        self.path.walk_saved_target = path.saved_target;
        self.direction = path.direction;
        self.path.walk_new_direction = path.new_direction;
    }

    // Charge and knockback follow combat ownership even if hit recovery changes the mode.
    // Leaps release their path when they land, before the sequence ends.
    fn has_combat_path(&self, combat: &combat::CombatState) -> bool {
        combat.knockback.contains(&self.id) || self.path.dynamic.as_deref().is_some_and(|p| p.path_type == 9)
    }

    pub(crate) fn remember_host_path(&mut self, combat: &combat::CombatState, path: &DynamicPath) {
        if self.has_combat_path(combat) {
            return;
        }
        if let Some(saved) = &mut self.path.host_path {
            saved.as_mut().clone_from(path);
        } else {
            self.path.host_path = Some(Box::new(path.clone()));
        }
        self.path.combat_path_ended = false;
    }

    fn path_target_ref(&self) -> Option<TargetRef> {
        let kind = match self.kind {
            UNIT_PLAYER => UnitKind::Player,
            UNIT_MONSTER => UnitKind::Monster,
            k if k == u32::from(crate::item::pickup::UNIT_ITEM) => UnitKind::Item,
            _ => return None,
        };
        Some(TargetRef { kind, id: self.id })
    }

    /// Player movement and casts retain SP1 in the owning client's vitals. Monsters keep
    /// it on their dynamic path. The current cell can differ from either point.
    fn cast_sp1(&self, game: &Game) -> (u16, u16) {
        let client = self.client.and_then(|i| game.clients.get(i));
        if let Some((x, y)) = client.and_then(|c| c.unit.as_ref()).and_then(|v| v.path_sp1) {
            return (x as u16, y as u16);
        }
        let [x, y] = self.path.dynamic.as_ref().map_or([0, 0], |path| path.target);
        (x, y)
    }

    /// Current state-list values that affect maximum life, mana or stamina.
    fn state_vitals(&self) -> [i32; 10] {
        [
            self.states.stat(stat::MAXHP),
            self.states.stat(stat::ITEM_MAXHP_PERCENT),
            self.states.stat(combat::cstat::MAXMANA),
            self.states.stat(stat::ITEM_MAXMANA_PERCENT),
            self.states.stat(combat::cstat::MAXSTAMINA),
            self.states.stat(stat::SKILL_STAMINAPERCENT),
            self.states.stat(stat::SKILL_PASSIVE_STAMINAPERCENT),
            self.state_derived(stat::MAXHP, 0),
            self.state_derived(combat::cstat::MAXMANA, 0),
            self.state_derived(combat::cstat::MAXSTAMINA, 0),
        ]
    }

    /// State-list (flat + derived + vital %) contribution to `id` evaluated against a current equipment snapshot.
    pub(crate) fn state_formula_base_with(
        &self,
        id: u32,
        item_stats: &BTreeMap<u32, i32>,
        flat_ops: &BTreeMap<u32, i32>,
        flat_vitals: [i32; 3],
    ) -> i32 {
        let equip = EquipOverlay { item_stats, flat_ops, flat_vitals };
        if matches!(id, stat::MAXHP | combat::cstat::MAXMANA | combat::cstat::MAXSTAMINA) {
            let base = self.stats.get(&id).copied().unwrap_or(0);
            let combat = self.combat.get(&id).copied().unwrap_or(0);
            let item = item_stats.get(&(id << 16)).copied().unwrap_or(0);
            return self.stat_at_with(id, 0, Some(equip)).wrapping_sub(base.wrapping_add(combat).wrapping_add(item));
        }
        self.states.stat(id).wrapping_add(self.state_derived_with(id, 0, Some(equip)))
    }

    /// What the `op` formulas of the state lists add to `id` beyond the lists' own values.
    fn state_derived(&self, id: u32, depth: u8) -> i32 {
        self.state_derived_with(id, depth, None)
    }

    fn state_derived_with(&self, id: u32, depth: u8, equip: Option<EquipOverlay<'_>>) -> i32 {
        // The depth bound stops a cyclic table.
        if depth >= 4 || self.states.lists.is_empty() || !matches!(self.kind, UNIT_PLAYER | UNIT_MONSTER) {
            return 0;
        }
        let Some(ops) = self.states.ops.as_deref() else { return 0 };
        let mut total = 0i32;
        for link in ops.links(id) {
            // Defense and damage read these percentages themselves.
            if matches!(link.source, ITEM_ARMOR_PERCENT | combat::cstat::ITEM_MINDAMAGE_PERCENT | combat::cstat::ITEM_MAXDAMAGE_PERCENT) {
                continue;
            }
            // `vital_max_with_state` already applies these percentages.
            if matches!(
                (id, link.source),
                (stat::MAXHP, stat::ITEM_MAXHP_PERCENT)
                    | (combat::cstat::MAXMANA, stat::ITEM_MAXMANA_PERCENT)
                    | (combat::cstat::MAXSTAMINA, stat::SKILL_STAMINAPERCENT | stat::SKILL_PASSIVE_STAMINAPERCENT)
            ) {
                continue;
            }
            let source = self.states.stat(link.source).wrapping_add(self.state_derived_with(link.source, depth + 1, equip));
            match link.op {
                1 | 11 => total = total.wrapping_add(self.state_percent_with(id, link.source, source, equip)),
                2..=5 => {
                    if source == 0 || link.op_base == u16::MAX {
                        continue;
                    }
                    let base = self.stat_at_with(u32::from(link.op_base), depth + 1, equip) >> (u32::from(link.base_shift) & 31);
                    if base <= 0 {
                        continue;
                    }
                    let part = source.wrapping_mul(base) >> (u32::from(link.param) & 31);
                    total = total.wrapping_add(if link.op % 2 == 0 {
                        part
                    } else {
                        apply_percent(self.direct_stat_with(id, equip), part, 100)
                    });
                }
                8 | 9 => {
                    if self.kind != UNIT_PLAYER {
                        continue;
                    }
                    let (life, stamina, mana) = self.vital_rates;
                    let per = match (link.op, id) {
                        (8, _) => mana,
                        (_, combat::cstat::MAXSTAMINA) => stamina,
                        _ => life,
                    };
                    total = total.wrapping_add(source.wrapping_mul(i32::from(per)) << 6);
                }
                _ => {}
            }
        }
        total
    }

    /// Base, combat and state-list values of `id`, plus equipment flat bonuses.
    fn direct_stat_with(&self, id: u32, equip: Option<EquipOverlay<'_>>) -> i32 {
        let (item_stats, flat_ops) = match equip {
            Some(e) => (e.item_stats, e.flat_ops),
            None => (&self.item_stats, &self.flat_item_ops),
        };
        let item = flat_ops.get(&id).copied().unwrap_or_else(|| item_stats.get(&(id << 16)).copied().unwrap_or(0));
        self.stats
            .get(&id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(self.combat.get(&id).copied().unwrap_or(0))
            .wrapping_add(self.states.stat(id))
            .wrapping_add(item)
    }

    /// The state percentage of `source` over `id`, additive with the equipment percentage.
    fn state_percent_with(&self, id: u32, source: u32, state_pct: i32, equip: Option<EquipOverlay<'_>>) -> i32 {
        let item_stats = equip.map_or(&self.item_stats, |e| e.item_stats);
        let equipped = item_stats.get(&(source << 16)).copied().unwrap_or(0);
        let state_flat = self.states.stat(id);
        let extra = state_flat.wrapping_add(self.combat.get(&id).copied().unwrap_or(0));
        if state_pct == 0 && (equipped == 0 || extra == 0) {
            return 0;
        }
        let direct = self.direct_stat_with(id, equip);
        let equip_base = direct.wrapping_sub(extra);
        let percent = |value: i32, pct: i32| if value != 0 && pct != 0 { apply_percent(value, pct, 100) } else { 0 };
        percent(direct, equipped.wrapping_add(state_pct)).wrapping_sub(percent(equip_base, equipped))
    }

    /// Evaluate `MAXHP`, `MAXMANA` or `MAXSTAMINA` using the supplied state-list vital values.
    /// Percentage bonuses from equipment and state lists combine additively over direct
    /// (base + flat item + state + combat) maxima, while subtracting the equipment-only
    /// percentage share already folded into `item_stats`.
    fn vital_max_with_state(&self, maximum: u32, sv: [i32; 10]) -> i32 {
        self.vital_max_with_state_overlay(maximum, sv, None)
    }

    fn vital_max_with_state_overlay(&self, maximum: u32, sv: [i32; 10], equip: Option<EquipOverlay<'_>>) -> i32 {
        let item_stats = equip.map_or(&self.item_stats, |e| e.item_stats);
        let [flat_life, flat_mana, flat_stamina] = equip.map_or(
            [self.flat_item_life, self.flat_item_mana, self.flat_item_stamina],
            |e| e.flat_vitals,
        );
        let base = self.stats.get(&maximum).copied().unwrap_or(0);
        let combat = self.combat.get(&maximum).copied().unwrap_or(0);
        let item = item_stats.get(&(maximum << 16)).copied().unwrap_or(0);
        let (state_flat, derived, flat_item, pcts): (i32, i32, i32, &[(u32, i32)]) = match maximum {
            stat::MAXHP => (sv[0], sv[7], flat_life, &[(stat::ITEM_MAXHP_PERCENT, sv[1])]),
            combat::cstat::MAXMANA => (sv[2], sv[8], flat_mana, &[(stat::ITEM_MAXMANA_PERCENT, sv[3])]),
            combat::cstat::MAXSTAMINA => (
                sv[4],
                sv[9],
                flat_stamina,
                &[(stat::SKILL_STAMINAPERCENT, sv[5]), (stat::SKILL_PASSIVE_STAMINAPERCENT, sv[6])],
            ),
            _ => return base.wrapping_add(combat).wrapping_add(self.states.stat(maximum)).wrapping_add(item),
        };
        let mut total = base.wrapping_add(combat).wrapping_add(state_flat).wrapping_add(item).wrapping_add(derived);
        if !matches!(self.kind, UNIT_PLAYER | UNIT_MONSTER) {
            return total;
        }
        let direct_equip = base.wrapping_add(flat_item);
        let extra_direct = combat.wrapping_add(state_flat);
        let direct_total = direct_equip.wrapping_add(extra_direct);
        for &(source, state_pct) in pcts {
            let equipped = item_stats.get(&(source << 16)).copied().unwrap_or(0);
            let state_and_combat = state_pct.wrapping_add(self.combat.get(&source).copied().unwrap_or(0));
            if state_and_combat == 0 && (equipped == 0 || extra_direct == 0) {
                continue;
            }
            let total_pct = equipped.wrapping_add(state_and_combat);
            let combined = if direct_total != 0 && total_pct != 0 {
                apply_percent(direct_total, total_pct, 100)
            } else {
                0
            };
            let already = if direct_equip != 0 && equipped != 0 {
                apply_percent(direct_equip, equipped, 100)
            } else {
                0
            };
            total = total.wrapping_add(combined.wrapping_sub(already));
        }
        total
    }

    pub(crate) fn stat(&self, id: u32) -> i32 {
        self.stat_at_with(id, 0, None)
    }

    fn stat_at_with(&self, id: u32, depth: u8, equip: Option<EquipOverlay<'_>>) -> i32 {
        if matches!(id, stat::MAXHP | combat::cstat::MAXMANA | combat::cstat::MAXSTAMINA) {
            let mut sv = [
                self.states.stat(stat::MAXHP),
                self.states.stat(stat::ITEM_MAXHP_PERCENT),
                self.states.stat(combat::cstat::MAXMANA),
                self.states.stat(stat::ITEM_MAXMANA_PERCENT),
                self.states.stat(combat::cstat::MAXSTAMINA),
                self.states.stat(stat::SKILL_STAMINAPERCENT),
                self.states.stat(stat::SKILL_PASSIVE_STAMINAPERCENT),
                0,
                0,
                0,
            ];
            match id {
                stat::MAXHP => sv[7] = self.state_derived_with(stat::MAXHP, depth, equip),
                combat::cstat::MAXMANA => sv[8] = self.state_derived_with(combat::cstat::MAXMANA, depth, equip),
                combat::cstat::MAXSTAMINA => sv[9] = self.state_derived_with(combat::cstat::MAXSTAMINA, depth, equip),
                _ => {}
            }
            return self.vital_max_with_state_overlay(id, sv, equip);
        }
        let item_stats = equip.map_or(&self.item_stats, |e| e.item_stats);
        let list = if id == stat::VELOCITYPERCENT { self.velocity_list.wrapping_add(self.form_run_bonus) } else { 0 };
        self.stats
            .get(&id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(self.combat.get(&id).copied().unwrap_or(0))
            .wrapping_add(list)
            .wrapping_add(self.states.stat(id))
            // A layered id (`layer << 16 | stat`) reads the item-stat key `stat << 16 | layer`.
            .wrapping_add(item_stats.get(&(((id & 0xFFFF) << 16) | (id >> 16))).copied().unwrap_or(0))
            .wrapping_add(self.state_derived_with(id, depth, equip))
    }

    pub(crate) fn set(&mut self, id: u32, value: i32) {
        self.stats.insert(id, value);
    }

    /// A change to a resource maximum preserves the remaining fraction. The old
    /// divisor is at least one full point and each change truncates separately.
    pub(crate) fn rescale_resource(&mut self, current: u32, maximum: u32, old_max: i32) {
        let new_max = self.stat(maximum);
        let value = self.stat(current);
        if old_max > 0 && old_max != new_max && value > 0 {
            let scaled = (new_max as f32 / old_max.max(0x100) as f32 * value as f32) as i32;
            self.set(current, scaled.max(1).min(new_max));
        }
    }

    /// Replace a value on the flag-1 list independently of base, state and item bonuses.
    pub(crate) fn set_combat(&mut self, id: u32, value: i32) {
        if value == 0 {
            self.combat.remove(&id);
        } else {
            self.combat.insert(id, value);
        }
    }

    /// Resolve a random type immediately, before the next slot rolls its chance.
    fn set_combat_element(&mut self, mut kind: u8, min: i32, max: i32, mut length: i32) {
        use combat::cstat::*;

        if kind == 10 {
            kind = 1 + self.seed.draw_below(5) as u8;
            if length == 0 {
                length = 25;
            }
        }
        let (min_stat, max_stat) = match kind {
            1 => (FIREMINDAM, FIREMAXDAM),
            2 => (LIGHTMINDAM, LIGHTMAXDAM),
            3 => (MAGICMINDAM, MAGICMAXDAM),
            4 => {
                self.set_combat(COLDLENGTH, length);
                (COLDMINDAM, COLDMAXDAM)
            }
            5 => {
                self.set_combat(POISONMINDAM, min.wrapping_mul(10));
                self.set_combat(POISONMAXDAM, max.wrapping_mul(10));
                self.set_combat(POISONLENGTH, length.wrapping_mul(2));
                return;
            }
            6 => (LIFEDRAINMINDAM, LIFEDRAINMAXDAM),
            7 => (MANADRAINMINDAM, MANADRAINMAXDAM),
            8 => (STAMDRAINMINDAM, STAMDRAINMAXDAM),
            9 => return self.set_combat(STUNLENGTH, length),
            11 => {
                self.set_combat(FIRELENGTH, length);
                (BURNINGMIN, BURNINGMAX)
            }
            _ => return,
        };
        self.set_combat(min_stat, min);
        self.set_combat(max_stat, max);
    }

    /// The `(layer, value)` pairs of stat `id` over the layers the unit holds (its own, combat,
    /// state and item stats), in layer order, at most `max`; layers whose total is 0 are left
    /// out.
    pub(crate) fn stat_layers(&self, id: u16, max: usize) -> Vec<(i16, i32)> {
        let id32 = u32::from(id);
        let mut layers: std::collections::BTreeSet<u16> =
            self.stats.keys().chain(self.combat.keys()).filter(|&&k| k & 0xFFFF == id32).map(|&k| (k >> 16) as u16).collect();
        layers.extend(self.item_stats.keys().filter(|&&k| k >> 16 == id32).map(|&k| k as u16));
        layers.extend(self.states.stat_layers(id));
        layers
            .into_iter()
            .map(|layer| (layer as i16, self.stat((u32::from(layer) << 16) | id32)))
            .filter(|&(_, value)| value != 0)
            .take(max)
            .collect()
    }

    /// Layer-zero base stats for `crate::item::stats`.
    pub(crate) fn base_stats(&self) -> &BTreeMap<u32, i32> {
        &self.stats
    }

    pub(crate) fn state(&self, state: u32) -> bool {
        self.states.get(state)
    }

    pub(crate) fn dead(&self) -> bool {
        self.kind == UNIT_MONSTER && (self.mode == mode::DEATH || self.mode == mode::DEAD)
    }

    fn vitals_mode(&self) -> PlayerMode {
        match self.mode {
            combat::pmode::NEUTRAL => PlayerMode::Neutral,
            combat::pmode::TOWN_NEUTRAL => PlayerMode::TownNeutral,
            combat::pmode::WALK => PlayerMode::Walk,
            combat::pmode::TOWN_WALK => PlayerMode::TownWalk,
            _ => PlayerMode::Other,
        }
    }

    /// A paid aura suppresses natural recovery, including its bonuses. Flat recovery still applies.
    fn sync_mana_recovery(&self, vitals: &mut vitals::PlayerVitals) {
        vitals.no_mana_regen = self.state(combat::aura::STATE_NOMANAREGEN);
        vitals.manarecoverybonus = self.stat(combat::cstat::MANARECOVERYBONUS);
    }

    fn apply_player_recovery_tick(&mut self, game: &mut Game, client_recovery: i32) {
        let Some(client) = self.client else { return };
        let Some(unit) = game.clients[client].unit.as_mut() else { return };
        if matches!(self.mode, combat::pmode::DEATH | combat::pmode::DEAD) {
            return;
        }
        // An earlier animation completion can already have returned the player to idle.
        unit.mode = self.vitals_mode();
        unit.stamina = self.stat(combat::cstat::STAMINA);
        unit.max_stamina = self.stat(combat::cstat::MAXSTAMINA);
        vitals::recover_stamina(unit);
        self.set(combat::cstat::STAMINA, unit.stamina);
        let gfx = unit.state_gfx;
        unit.mana = self.stat(combat::cstat::MANA);
        unit.max_mana = self.stat(combat::cstat::MAXMANA);
        self.sync_mana_recovery(unit);
        let recovery = client_recovery.wrapping_add(self.stat(combat::cstat::MANARECOVERY));
        vitals::regen_mana_with_recovery(unit, recovery);
        self.set(combat::cstat::MANA, unit.mana);
        if unit.state_gfx != gfx {
            crate::egress::frame::link_unit(game, client);
        }
    }

    fn hp128(&self) -> u8 {
        // Life fraction scaled to 128.
        let hp = self.stat(stat::HITPOINTS) >> 8;
        let max = self.stat(stat::MAXHP) >> 8;
        if max > 0 && hp < max { ((hp << 7) / max) as u8 } else { 0x80 }
    }
}

/// The part of a barricade object needed to clear a path during combat.
pub(crate) struct Barricade {
    pub(crate) door_class: i32,
    pub(crate) guid: u32,
    pub(crate) room: u32,
    pub(crate) pos: (i32, i32),
    pub(crate) size: [i32; 2],
    pub(crate) mask: u16,
}

/// The area state outside the timer queue.
pub(crate) struct State {
    pub(crate) rules: Rules,
    /// Further monster classes of the area (a level's mixed population): the class-specific
    /// rows of a monster unit come from its own class's rules.
    pub(crate) classes: Vec<Rules>,
    pub(crate) frame: u32,
    pub(crate) units: Vec<Unit>,
    monster_views: BTreeMap<usize, monster_status::View>,
    /// Game-wide elemental damage type call count.
    hit_class_counter: u8,
    pub(crate) events: Vec<Event>,
    /// Ground items and treasure drops (`crate::item::ground`); `None` keeps drops off.
    pub(crate) loot: Option<crate::item::ground::Loot>,
    /// One interaction per player, independent of which path the player is following.
    pub(crate) pending_interacts: BTreeMap<usize, WalkRequest>,
    /// The area's subtile collision: one open room around the units with their footprints.
    pub(crate) map: CollisionMap,
    pub(crate) barricades: Vec<Barricade>,
    /// Object modes are published by the world after the unit timers.
    pub(crate) broken_barricades: Vec<u32>,
    /// Default monster roster for spawn counts. Empty until installed by the world.
    pub(crate) region: MonsterRegion,
    /// Loaded monster rosters by level ID. Look up the room's level first and fall back to `region`.
    pub(crate) level_regions: std::collections::BTreeMap<i32, MonsterRegion>,
    terror_zone: Option<(ActiveZone, i32)>,
    pub(crate) colossal: combat::colossal::Encounter,
    heralds: herald::Encounters,
    /// Optional custom difficulty scaling (`1..=8`); `None` scales automatically by actual players.
    pub(crate) custom_players: Option<u8>,
    /// The player combat state (`combat`); its rules stay `None` until installed.
    pub(crate) combat: combat::CombatState,
    /// The live AI hooks' state (`ai_view`).
    pub(crate) ai: ai_view::AiExt,
    /// Player and object link counts when a unit reserved its update position.
    /// Monsters without a saved position follow the player timers. Reset each frame.
    pub(crate) link_marks: std::collections::HashMap<usize, (usize, usize)>,
    /// Shop packets by vendor GUID and recipient, consumed on that monster's room turn.
    shop_updates: BTreeMap<u32, BTreeMap<usize, Vec<Vec<u8>>>>,
    /// Previous rooms for moves whose visibility changes are still pending.
    relocated: Vec<(UnitId, Option<u32>)>,
    /// Unit rooms are the collision map's rooms: set by [`Area::relocate_monsters`], which only
    /// the world hosts run (each frame start). Areas on one open grid keep their own room ids.
    pub(crate) map_rooms: bool,
    /// Unit count before room population. Later additions still need initialization packets during
    /// this frame's update pass.
    pub(crate) init_mark: usize,
    /// Unit count at the last frame boundary. Later additions retain creation changes such as
    /// alignment.
    pub(crate) frame_end_units: usize,
    /// Teleported monsters start their update with a warp (0x15). Players need their
    /// world path reset on the landing frame, even when they stay in the same cell.
    pub(crate) teleported: std::collections::BTreeSet<UnitId>,
    /// Optional quest state. Without it quest hooks are disabled.
    pub(crate) quests: Option<Box<crate::quest::Quests>>,
    /// Ladder flag for recipe and treasure eligibility.
    pub(crate) ladder: bool,
    /// Successful native Red Portal uses by recipe, shared across acts and players.
    pub(crate) cube_portal_counts: BTreeMap<usize, u32>,
    /// Difficulty resistance penalty from `DifficultyLevels.txt`.
    pub(crate) resist_penalty: i32,
    /// Rooms occupied by clients at the last player sync.
    pub(crate) occupied_rooms: std::collections::BTreeSet<u32>,
}

/// The rules of monster class `class_id`: one of `classes`, else the primary rules.
fn pick_rules<'r>(rules: &'r Rules, classes: &'r [Rules], class_id: i32) -> &'r Rules {
    if rules.class.id == class_id {
        return rules;
    }
    classes.iter().find(|r| r.class.id == class_id).unwrap_or(rules)
}

impl State {
    /// Whether this game is a closed non-ladder realm game.
    pub(crate) fn closed_non_ladder(&self) -> bool {
        !self.ladder && !self.quests.as_ref().is_some_and(|quests| quests.open_host)
    }

    /// The Valkyrie state counts only when the skill table has its summon (do 16).
    fn has_valkyrie_state(&self, unit: UnitId) -> bool {
        const SRV_DO_VALKYRIE: i32 = 16;
        self.units[unit as usize].state(combat::summon::STATE_VALKYRIE)
            && self.combat.rules.as_ref().map(|r| &r.skills).filter(|s| !s.is_empty())
                .is_none_or(|skills| skills.iter().any(|row| row.srvdofunc == SRV_DO_VALKYRIE))
    }

    /// Rescale current life, mana and stamina (and monster life regeneration) when attached
    /// state lists change a unit's effective vital maxima.
    pub(crate) fn reconcile_state_vitals(&mut self, unit: UnitId) {
        let Some(u) = self.units.get(unit as usize) else { return };
        let now = u.state_vitals();
        let prev = u.applied_state_vitals;
        if now == prev {
            return;
        }
        let old_hp = u.vital_max_with_state(stat::MAXHP, prev);
        let old_mana = u.vital_max_with_state(combat::cstat::MAXMANA, prev);
        let old_stamina = u.vital_max_with_state(combat::cstat::MAXSTAMINA, prev);
        let damage_regen = if u.kind == UNIT_MONSTER { self.class_rules(unit).class.damage_regen } else { 0 };
        let u = &mut self.units[unit as usize];
        u.applied_state_vitals = now;
        let new_hp = u.stat(stat::MAXHP);
        let hp_before = u.stat(stat::HITPOINTS);
        if old_hp > 0 && old_hp != new_hp && hp_before > 0 {
            u.rescale_resource(stat::HITPOINTS, stat::MAXHP, old_hp);
            if u.kind == UNIT_MONSTER && damage_regen != 0 {
                u.set(stat::HPREGEN, (new_hp >> 8).wrapping_mul(damage_regen) >> 4);
            }
        }
        u.rescale_resource(combat::cstat::MANA, combat::cstat::MAXMANA, old_mana);
        u.rescale_resource(combat::cstat::STAMINA, combat::cstat::MAXSTAMINA, old_stamina);
    }

    // Object slots can move between decisions. Their paths retain the object's GUID.
    fn path_object(&self, guid: u32) -> Option<&ai_view::LiveObject> {
        self.ai.objects.iter().find(|o| o.guid == guid)
    }

    /// Death leaves an actor registered. Departure or removal can leave only
    /// its storage slot. Player bodies have a separate list and GUIDs.
    pub(crate) fn actor_by_guid(&self, kind: u32, guid: u32) -> Option<&Unit> {
        self.units.iter()
            .filter(|u| u.kind == kind && u.guid == guid)
            .find_map(|u| combat::registered_actor(self, u.id))
    }

    /// Look up a live carried or socketed item that has no ground room.
    fn carried_item_by_guid<'a>(&'a self, loot: &'a crate::item::ground::Loot, guid: u32) -> Option<&'a crate::item::generate::Item> {
        fn find_item<'a>(item: &'a crate::item::generate::Item, guid: u32) -> Option<&'a crate::item::generate::Item> {
            if item.guid == guid {
                return Some(item);
            }
            item.socketed.iter().find_map(|child| find_item(child, guid))
        }

        if let Some(filler) = loot.items.iter().find_map(|g| g.item.socketed.iter().find_map(|c| find_item(c, guid))) {
            return Some(filler);
        }
        if let Some(item) = loot.inventories.iter().find_map(|inv| {
            let active = self.units.iter().any(|u| u.client == Some(inv.client) && combat::registered_actor(self, u.id).is_some());
            active.then(|| inv.items.iter().find_map(|item| find_item(item, guid))).flatten()
        }) {
            return Some(item);
        }
        if let Some(item) = loot.corpses.iter().find_map(|body| {
            let active = self.combat.corpses.iter().any(|c| c.guid == body.guid);
            active.then(|| body.inventory.items.iter().find_map(|item| find_item(item, guid))).flatten()
        }) {
            return Some(item);
        }
        if let Some(item) = loot.hirelings.iter().find_map(|merc| {
            let active = self.actor_by_guid(UNIT_MONSTER, merc.guid).is_some();
            active.then(|| merc.inventory.items.iter().find_map(|item| find_item(item, guid))).flatten()
        }) {
            return Some(item);
        }
        self.combat.summon.equipment.iter().find_map(|(&id, items)| {
            let active = combat::registered_actor(self, id).is_some();
            active.then(|| items.iter().find_map(|item| find_item(item, guid))).flatten()
        })
    }

    /// Resolve queued casts at delivery so each observer can receive the target identity
    /// or the target's current point according to room visibility.
    pub(super) fn queued_cast_target(
        &self,
        game: &Game,
        caster_room: Option<u32>,
        kind: u8,
        guid: u32,
    ) -> Option<(Option<u32>, (u16, u16))> {
        const UNIT_MISSILE: u8 = 3;
        match kind {
            k if u32::from(k) == UNIT_PLAYER => {
                if let Some(target) = self.actor_by_guid(UNIT_PLAYER, guid) {
                    return Some((target.room, target.cast_sp1(game)));
                }
                let body = self.combat.corpses.iter().find(|c| c.guid == guid)?;
                Some((body.room, (body.pos.0 as u16, body.pos.1 as u16)))
            }
            k if u32::from(k) == UNIT_MONSTER => {
                let target = self.actor_by_guid(UNIT_MONSTER, guid)?;
                Some((target.room, target.cast_sp1(game)))
            }
            k if k == combat::skill_sor::UNIT_OBJECT => {
                if let Some(object) = self.ai.objects.iter().find(|o| o.guid == guid) {
                    return Some((object.room, (object.pos.0 as u16, object.pos.1 as u16)));
                }
                if let Some(barricade) = self.barricades.iter().find(|b| b.guid == guid) {
                    return Some((Some(barricade.room), (barricade.pos.0 as u16, barricade.pos.1 as u16)));
                }
                if let Some(object) = self.combat.summon.skill_objects.get(&guid) {
                    let (x, y) = object.pos;
                    let room = if !self.map_rooms && self.map.rooms.len() == 1 {
                        caster_room
                    } else {
                        self.map.room_at_near(caster_room.map(|r| r as usize), x, y).map(|r| r as u32)
                    };
                    return Some((room, (x as u16, y as u16)));
                }
                let target = self.actor_by_guid(u32::from(kind), guid)?;
                Some((target.room, target.cast_sp1(game)))
            }
            UNIT_MISSILE => {
                let shared_grid = !self.map_rooms && self.map.rooms.len() == 1;
                if let Some(target) = self.combat.flight_target(guid, shared_grid) {
                    return Some(target);
                }
                let target = self.actor_by_guid(u32::from(kind), guid)?;
                Some((target.room, target.cast_sp1(game)))
            }
            k if k == crate::item::pickup::UNIT_ITEM => {
                if let Some(loot) = &self.loot {
                    if let Some(index) = loot.find(guid) {
                        let ground = &loot.items[index];
                        return Some((ground.room, (ground.item.pos.0 as u16, ground.item.pos.1 as u16)));
                    }
                    if let Some(item) = self.carried_item_by_guid(loot, guid) {
                        return Some((None, (item.pos.0 as u16, item.pos.1 as u16)));
                    }
                }
                let target = self.actor_by_guid(u32::from(kind), guid)?;
                Some((target.room, target.cast_sp1(game)))
            }
            _ => {
                let target = self.actor_by_guid(u32::from(kind), guid)?;
                Some((target.room, target.cast_sp1(game)))
            }
        }
    }

    fn has_cursor_item(&self, client: usize) -> bool {
        let inventory = self.loot.as_ref().and_then(|loot| loot.inventories.iter().find(|inv| inv.client == client));
        inventory.is_some_and(|inv| inv.hand_item().is_some())
    }

    /// The class rules of a unit: a monster's own class; players read the primary rules'
    /// game-wide fields only.
    pub(crate) fn rules_for(&self, unit: &Unit) -> &Rules {
        if unit.kind == UNIT_MONSTER { pick_rules(&self.rules, &self.classes, unit.class_id) } else { &self.rules }
    }

    pub(crate) fn class_rules(&self, unit: UnitId) -> &Rules {
        self.rules_for(&self.units[unit as usize])
    }

    /// Reserve the first room update before a command or timer sets the dirty flag.
    /// Earlier egress links and pending area updates keep their original position.
    pub(crate) fn link_player_for_update(&mut self, game: &Game, unit: UnitId) {
        let player = &self.units[unit as usize];
        if player.kind == UNIT_PLAYER
            && let Some(client) = player.client
            && player.room.is_some()
            && player.update_link == 0
            && !game.clients[client].linked
            && !combat::player_linked(self, player)
        {
            self.link_marks.insert(unit as usize, crate::egress::frame::link_mark(game));
            self.units[unit as usize].update_link = crate::unit_guids::next_room_link();
        }
    }

    /// Keep a monster's first link relative to player and object updates during commands.
    /// Return whether the monster has a room to receive the update.
    pub(crate) fn link_monster_for_update(&mut self, game: &Game, unit: UnitId) -> bool {
        let id = unit as usize;
        if self.units[id].room.is_none() {
            return false;
        }
        self.units[id].link_for_update();
        self.link_marks.entry(id).or_insert(crate::egress::frame::link_mark(game));
        true
    }

    /// Monster initialization applies its own minimum to the current living count,
    /// unless a custom difficulty scaling override (`1..=8`) is active.
    pub(crate) fn monster_player_count(&self) -> usize {
        match self.custom_players {
            Some(n) => usize::from(n.clamp(1, 8)),
            None => dead_state::count_living_players(self) as usize,
        }
    }

    /// Effective player count used for treasure/NoDrop scaling.
    pub(crate) fn effective_drop_players(&self) -> i32 {
        match self.custom_players {
            Some(n) => i32::from(n.clamp(1, 8)),
            None => dead_state::count_living_players(self),
        }
    }
}

const EVENT_REMOVE_SKILL_COOLDOWN: u8 = 14;
const REVEAL_FRAMES: u32 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimerCallback {
    CancelMapReveal,
}

/// The monster and player unit timers of the area.
pub(crate) type Timers = UnitTimerQueue<UnitId, TimerCallback>;
type LiveTimer = UnitTimer<UnitId, Option<TimerCallback>>;

/// Timer edits a handler makes, either inside a dispatch or at a fixed frame outside it.
trait TimerApi {
    fn schedule_timer(&mut self, frame: i32, timer: LiveTimer);
    fn schedule(&mut self, family: TimerFamily, unit: UnitId, kind: u8, frame: i32, arg1: i32, arg2: i32) {
        self.schedule_timer(frame, timer(family, unit, kind, arg1, arg2));
    }
    fn cancel(&mut self, family: TimerFamily, unit: UnitId, kind: u8);
    /// Remove timers of the given kind. Zero matches every first argument.
    fn cancel_arg(&mut self, family: TimerFamily, unit: UnitId, kind: u8, arg1: i32);
    fn pending(&self, family: TimerFamily, unit: UnitId, kind: u8) -> i32;
}

fn timer(family: TimerFamily, unit: UnitId, kind: u8, arg1: i32, arg2: i32) -> LiveTimer {
    UnitTimer { family, unit, kind, arg1, arg2, callback: None }
}

impl TimerApi for UnitTimerEdits<'_, UnitId, TimerCallback> {
    fn schedule_timer(&mut self, frame: i32, timer: LiveTimer) {
        UnitTimerEdits::schedule(self, frame, timer).expect("valid unit timer");
    }
    fn cancel(&mut self, family: TimerFamily, unit: UnitId, kind: u8) {
        UnitTimerEdits::cancel(self, family, &unit, kind, 0);
    }
    fn cancel_arg(&mut self, family: TimerFamily, unit: UnitId, kind: u8, arg1: i32) {
        UnitTimerEdits::cancel(self, family, &unit, kind, arg1);
    }
    fn pending(&self, family: TimerFamily, unit: UnitId, kind: u8) -> i32 {
        self.pending_frame(family, &unit, kind)
    }
}

struct QueueAt<'a> {
    queue: &'a mut Timers,
    now: i32,
}

impl TimerApi for QueueAt<'_> {
    fn schedule_timer(&mut self, frame: i32, timer: LiveTimer) {
        self.queue.schedule(self.now, frame, timer).expect("valid unit timer");
    }
    fn cancel(&mut self, family: TimerFamily, unit: UnitId, kind: u8) {
        self.queue.cancel(family, &unit, kind, 0);
    }
    fn cancel_arg(&mut self, family: TimerFamily, unit: UnitId, kind: u8, arg1: i32) {
        self.queue.cancel(family, &unit, kind, arg1);
    }
    fn pending(&self, family: TimerFamily, unit: UnitId, kind: u8) -> i32 {
        self.queue.pending_frame(family, &unit, kind)
    }
}

/// Build initialization packets for player `unit` as seen by `recipient`.
pub(crate) type PlayerInit<'a> = dyn FnMut(&Area, &Game, usize, usize) -> Vec<Vec<u8>> + 'a;

/// Resolve each tower chest effect in its flight room while the timer queue is borrowed.
pub(crate) type TowerChestHandler<'a> = dyn FnMut(&mut State, &Game, usize, combat::missile_extra::TowerChestEffect) + 'a;

/// Isolated timer dispatch can observe chest effects without a live game.
type TimerChestHandler<'a> = dyn FnMut(&mut State, Option<&Game>, usize, combat::missile_extra::TowerChestEffect) + 'a;

#[derive(Default)]
struct PlayerTicks {
    recovery: Vec<(UnitId, i32)>,
    party_life: Vec<(UnitId, i32)>,
}

/// The area plus its timers.
pub(crate) struct Area {
    pub(crate) st: State,
    pub(crate) timers: Timers,
    /// Pending trade checks as (client, target GUID) for `character::live_trade`.
    pub(crate) trade_starts: Vec<(usize, u32)>,
}

/// A handler's view: the state and the timer edits.
pub(crate) struct Ctx<'a> {
    pub(crate) st: &'a mut State,
    timers: &'a mut dyn TimerApi,
    /// Live movement and timers can change visibility in the middle of an effect.
    game: Option<&'a mut Game>,
}

/// Monster initialization and mode output can run while the timer queue is borrowed.
struct MonsterOutput<'a> {
    st: &'a mut State,
}

fn family(kind: u32) -> TimerFamily {
    if kind == UNIT_PLAYER { TimerFamily::Player } else { TimerFamily::Monster }
}

/// Unit width.
fn size_x(st: &State, unit: &Unit) -> i32 {
    match unit.kind {
        UNIT_PLAYER => 2,
        _ => i32::from(st.rules_for(unit).class.size_x),
    }
}

/// Distance between unit footprints.
pub(crate) fn distance_between(a: ((i32, i32), i32), b: ((i32, i32), i32)) -> i32 {
    let dx = a.0.0.wrapping_sub(b.0.0).wrapping_abs();
    let dy = a.0.1.wrapping_sub(b.0.1).wrapping_abs();
    let (s1, s2) = (a.1, b.1);
    if dx < 8 && dy < 8 && s1 < 4 && s2 < 4 {
        let mut value = i32::from(DISTANCE_GRID[(dx + dy * 8) as usize]);
        if value < 0 {
            return 0;
        }
        if s1 == 3 || s2 == 3 {
            value -= 1;
        }
        value = value.max(0);
        if s1 <= 1 || s2 <= 1 {
            return value + 1;
        }
        return value;
    }
    let half = (s1 >> 1) + (s2 >> 1);
    let ex = (dx - half).max(0);
    let ey = (dy - half).max(0);
    if ex > ey { ey + ex * 2 } else { ex + ey * 2 }
}

/// Direction from the unit to the given coordinates.
fn direction_to(from: (i32, i32), to: (i32, i32)) -> u8 {
    crate::path::direction_from_coords(from.0, from.1, to.0, to.1) as u8
}

/// Player collision footprint for a small unit.
const PLAYER_FOOTPRINT: Footprint = Footprint::Type { pattern: PATTERN_SMALL_UNIT, flag: COLLIDE_PLAYER };

/// The open-field margin around the units of an area.
const AREA_MARGIN: i32 = 0x40;

fn monster_can_be_in_town(class: &MonClass, revived: bool) -> bool {
    class.flag(flag::NPC) || class.flag(flag::IN_TOWN) || revived
}

fn uses_pet_collision(class: &MonClass, revived: bool) -> bool {
    monster_can_be_in_town(class, revived) && !class.flag(9) // Noninteractive town monsters use the pet footprint.
}

/// Recompute the footprint from the path width without changing the movement mask.
fn refresh_monster_collision(st: &mut State, unit: UnitId) {
    let revived = st.combat.summon.has_flag(unit, combat::summon::uflag::ISREVIVE);
    let pet = uses_pet_collision(&st.class_rules(unit).class, revived);
    let Some(path) = st.units[unit as usize].path.dynamic.as_mut() else { return };
    if path.room.is_some() {
        path.remove_unit_collision(&mut st.map);
    }
    path.collision_pattern = crate::path::interact_size(path.unit_size, pet);
    if path.room.is_some() {
        path.add_unit_collision(&mut st.map);
    }
}

/// Choose a monster collision pattern and movement mask. Base ID 0x26 uses pattern 5 and mask 0x804.
/// Other classes use their monster stats.
fn monster_path(class: &MonClass, x: i32, y: i32, room: Option<usize>) -> DynamicPath {
    let size = i32::from(class.size_x);
    let (pattern, mask) = if class.base_id == 0x26 {
        (PATTERN_SMALL_NO_PRESENCE, 0x804)
    } else {
        let mask = if class.flags[1] & (1 << 6) != 0 {
            0x1804
        } else if class.flags[0] & (1 << 3) != 0 {
            0x3401
        } else {
            0x3c01
        };
        (crate::path::interact_size(size, uses_pet_collision(class, false)), mask)
    };
    DynamicPath::new_monster(x as u16, y as u16, room, size, pattern, mask)
}

/// Check the mode's movement sequence flag in MonStats2.
fn has_anim_mode_sequence(class: &MonClass, anim_mode: u32) -> bool {
    const SEQUENCE: u16 = 1 << 2 | 1 << 13 | 1 << 14 | 1 << 15;
    const ALT: u16 = 1 << 0 | 1 << 1 | 1 << 3 | 1 << 6 | 1 << 12;
    if anim_mode >= 16 {
        return false;
    }
    if SEQUENCE & (1 << anim_mode) != 0 {
        return true;
    }
    if ALT & (1 << anim_mode) != 0 {
        return false;
    }
    class.a1mv[(anim_mode >> 3) as usize] & (1 << (anim_mode & 7)) != 0
}

/// Resolve the path target's position, size and removable collision.
pub(crate) fn path_target(st: &State, target: UnitId) -> PathTarget {
    let t = &st.units[target as usize];
    let pos = [t.pos.0 as u16, t.pos.1 as u16];
    let (kind, removable) = match &t.path.dynamic {
        Some(path) => (
            UnitKind::Monster,
            Footprint::Type { pattern: path.collision_pattern, flag: path.collision_flag },
        ),
        None => (UnitKind::Player, PLAYER_FOOTPRINT),
    };
    // A corpse still has its old path data. Lifting and restoring that footprint
    // would put a living unit's presence bit back on the corpse.
    let death_mode = t.dead() || (t.kind == UNIT_PLAYER && matches!(t.mode, combat::pmode::DEATH | combat::pmode::DEAD));
    PathTarget {
        kind,
        pos,
        size_x: size_x(st, t),
        door_orientation_1: None,
        room: st.map.room_at_near(t.room.map(|r| r as usize), t.pos.0, t.pos.1),
        removable: (!death_mode).then_some(removable),
    }
}

/// Runs `f` on the unit's dynamic path with the area map and its target unit, then
/// copies the position, direction and any replan refresh back to the unit.
fn with_dynamic_path<R>(st: &mut State, unit: UnitId, f: impl FnOnce(&mut DynamicPath, &mut PathEnv<'_>) -> R) -> R {
    try_with_dynamic_path(st, unit, f).expect("monster dynamic path")
}

/// [`with_dynamic_path`] for a unit whose dynamic path may have been released: `None` without one.
fn try_with_dynamic_path<R>(st: &mut State, unit: UnitId, f: impl FnOnce(&mut DynamicPath, &mut PathEnv<'_>) -> R) -> Option<R> {
    let mut path = st.units[unit as usize].path.dynamic.take()?;
    let target = path.target_unit.and_then(|t| {
        if t.kind != UnitKind::Object {
            return Some(path_target(st, t.id));
        }
        let object = st.path_object(t.id)?;
        Some(PathTarget {
            kind: UnitKind::Object,
            pos: [object.pos.0 as u16, object.pos.1 as u16],
            size_x: object.size_x,
            door_orientation_1: None,
            room: st.map.room_at_near(object.room.map(|r| r as usize), object.pos.0, object.pos.1),
            removable: object.footprint,
        })
    });
    let previous_room = path.room;
    let removable = !st.units[unit as usize].dead();
    // A moving target can enter town between the initial search and a pursuit replan.
    let can_be_in_town = path.owner != UnitKind::Monster || monster_can_be_in_town(
        &st.class_rules(unit).class,
        st.combat.summon.has_flag(unit, combat::summon::uflag::ISREVIVE),
    );
    let result = {
        let mut env = PathEnv { map: &mut st.map, target, owner_collision_removable: removable, can_be_in_town, seed: None };
        f(&mut path, &mut env)
    };
    let u = &mut st.units[unit as usize];
    let [x, y] = path.subtile();
    u.pos = (i32::from(x), i32::from(y));
    if u.kind == UNIT_PLAYER {
        // Keep the last destination when a temporary movement path ends.
        u.mirror_walk_path(&path);
    } else {
        u.direction = path.direction;
        if u.kind == UNIT_MONSTER && st.map_rooms && path.room != previous_room {
            // A transfer replaces the old link, including its position relative to
            // player and object updates already queued in the destination room.
            st.link_marks.remove(&(unit as usize));
            u.update_link = path.room.map_or(0, |_| crate::unit_guids::next_room_link());
        }
    }
    if path.take_owner_update() {
        u.request_mode_update();
    }
    u.path.dynamic = Some(path);
    Some(result)
}

impl Area {
    /// Only future spawns see the new zone and reference level.
    pub fn set_terror_zone(&mut self, zone: Option<&ActiveZone>, reference: i32) {
        if self.st.terror_zone.as_ref().map(|(zone, _)| zone) != zone {
            self.st.heralds.rotate();
        }
        self.st.terror_zone = zone.cloned().map(|zone| (zone, reference));
    }

    /// Allocate corpse IDs from the same atomic counter as player IDs.
    pub(crate) fn set_player_guid_counter(&mut self, counter: std::sync::Arc<std::sync::atomic::AtomicU32>) {
        self.st.combat.player_guids = Some(counter);
    }

    /// Install `DifficultyLevels.txt` `ResistPenalty` for this game's difficulty.
    #[cfg(test)]
    pub(crate) fn set_resist_penalty(&mut self, penalty: i32) {
        self.st.resist_penalty = penalty;
    }

    /// Summon and paladin overrides take precedence over the class alignment.
    pub(crate) fn unit_alignment(&self, unit: UnitId) -> i32 {
        quest_hooks::alignment(&self.st, unit)
    }

    /// Count linked allies from current membership so transfers, alignment changes and
    /// removals take effect together. Death alone does not unlink a unit.
    pub(crate) fn room_allied_count(&self, room: u32) -> usize {
        self.st.units.iter()
            .filter(|u| u.room == Some(room) && (u.kind == UNIT_PLAYER || (u.kind == UNIT_MONSTER && self.unit_alignment(u.id) == 1)))
            .count()
    }

    /// Monster type flags.
    pub(crate) fn monster_type_flags(&self, unit: UnitId) -> u16 {
        self.st.combat.summon.mon_type.get(&unit).copied().unwrap_or(0)
    }

    /// Promote a live monster at a monster shrine.
    ///
    /// Set the unique flags and pass the previous status to the region counter. Roll modifiers with
    /// the unit's seed and set the champion flag if rolled. Apply initializers 1 through 4, then the
    /// modifiers up to the first zero. No new minions spawn. Existing minions of a monster AI owner
    /// receive the secondary effects. Queue 0x57 for this frame.
    ///
    /// Returns false for a unit that is not a monster.
    pub(crate) fn promote_monster_to_unique(
        &mut self,
        unit: UnitId,
        count_region: impl FnOnce(bool),
        roll: impl FnOnce(&mut crate::seed::Seed, &mut [u8; 9]) -> bool,
    ) -> bool {
        if self.st.units.get(unit as usize).is_none_or(|u| u.kind != UNIT_MONSTER) {
            return false;
        }
        use combat::summon::montype;
        self.with_ctx(|ctx| {
            ctx.set_monster_data_flags(unit, 1, true);
            count_region(ctx.check_monster_type(unit, montype::UNIQUE));
            ctx.set_monster_data_flags(unit, montype::UNIQUE, true);
            let mut list = [0u8; 9];
            for (slot, &id) in list.iter_mut().zip(ctx.st.combat.summon.umods.get(&unit).map(Vec::as_slice).unwrap_or(&[])) {
                *slot = id;
            }
            let champion = roll(&mut ctx.um(unit).seed, &mut list);
            if champion {
                ctx.set_monster_data_flags(unit, montype::CHAMPION, true);
            }
            let active: Vec<u8> = list.iter().copied().take_while(|&id| id != 0).collect();
            ctx.st.combat.summon.umods.insert(unit, active.clone());
            for id in [1u8, 2, 3, 4].into_iter().chain(active) {
                ctx.umod_init(unit, combat::umod::UmodInit { umod: id, apply: true, ..Default::default() }, false);
                ctx.dispatch_init_to_minions(unit, id);
            }
            ctx.um(unit).send_enchants = true;
        });
        true
    }

    /// Spawn players and monsters. Monsters start in Neutral and wait for room reveal before
    /// thinking.
    pub(crate) fn new(rules: Rules, game: &Game, players: &[PlayerSpec], spawns: &[SpawnSpec]) -> Self {
        Self::in_region(rules, game, players, spawns, MonsterRegion::default())
    }

    /// [`Area::new`] with the level's monster region roster.
    pub(crate) fn in_region(rules: Rules, game: &Game, players: &[PlayerSpec], spawns: &[SpawnSpec], region: MonsterRegion) -> Self {
        Self::with_classes(rules, Vec::new(), game, players, spawns, region)
    }

    /// [`Area::in_region`] with further monster classes; a spawn names its class in
    /// [`SpawnSpec::class`].
    pub(crate) fn with_classes(
        rules: Rules,
        classes: Vec<Rules>,
        game: &Game,
        players: &[PlayerSpec],
        spawns: &[SpawnSpec],
        region: MonsterRegion,
    ) -> Self {
        Self::build(rules, classes, game, players, spawns, region, None, None)
    }

    /// [`Area::with_classes`] on a supplied room collision map (a generated level's rooms)
    /// instead of the one open room around the units.
    pub(crate) fn with_map(
        rules: Rules,
        classes: Vec<Rules>,
        game: &Game,
        players: &[PlayerSpec],
        spawns: &[SpawnSpec],
        region: MonsterRegion,
        map: CollisionMap,
    ) -> Self {
        Self::build(rules, classes, game, players, spawns, region, Some(map), None)
    }

    pub(super) fn build(
        rules: Rules,
        classes: Vec<Rules>,
        game: &Game,
        players: &[PlayerSpec],
        spawns: &[SpawnSpec],
        region: MonsterRegion,
        map: Option<CollisionMap>,
        loot: Option<crate::item::ground::Loot>,
    ) -> Self {
        let mut st = State {
            rules,
            classes,
            frame: game.frame,
            units: Vec::new(),
            monster_views: BTreeMap::new(),
            hit_class_counter: 0,
            pending_interacts: Default::default(),
            events: Vec::new(),
            loot,
            map: CollisionMap::default(),
            barricades: Vec::new(),
            broken_barricades: Vec::new(),
            region,
            level_regions: std::collections::BTreeMap::new(),
            terror_zone: None,
            colossal: combat::colossal::Encounter::default(),
            heralds: herald::Encounters::default(),
            custom_players: None,
            combat: combat::CombatState::default(),
            ai: ai_view::AiExt::default(),
            link_marks: std::collections::HashMap::new(),
            shop_updates: BTreeMap::new(),
            relocated: Vec::new(),
            map_rooms: false,
            init_mark: 0,
            frame_end_units: 0,
            teleported: std::collections::BTreeSet::new(),
            quests: None,
            ladder: false,
            cube_portal_counts: BTreeMap::new(),
            resist_penalty: 0,
            occupied_rooms: std::collections::BTreeSet::new(),
        };
        for spec in players {
            push_player(&mut st, game, spec);
        }
        let player_count = st.monster_player_count();
        let created: Vec<_> = spawns.iter().map(|spawn| push_monster(&mut st, spawn, player_count)).collect();
        // Place unit collision in a single open fixture room.
        let xs = st.units.iter().map(|u| u.pos.0);
        let ys = st.units.iter().map(|u| u.pos.1);
        let (x0, x1) = (xs.clone().min().unwrap_or(0), xs.max().unwrap_or(0));
        let (y0, y1) = (ys.clone().min().unwrap_or(0), ys.max().unwrap_or(0));
        let (x0, y0) = ((x0 - AREA_MARGIN).max(0), (y0 - AREA_MARGIN).max(0));
        match map {
            Some(map) => st.map = map,
            None => {
                st.map.add_room(RoomGrid::new(x0, y0, x1 + AREA_MARGIN - x0, y1 + AREA_MARGIN - y0, false));
            }
        }
        for i in 0..st.units.len() {
            if st.units[i].kind == UNIT_PLAYER {
                let (x, y) = st.units[i].pos;
                let room = st.map.room_at(x, y);
                PLAYER_FOOTPRINT.add(&mut st.map, room, x, y);
            } else {
                attach_monster_path(&mut st, i);
            }
        }
        let players: Vec<UnitId> = st.units.iter().filter(|u| u.kind == UNIT_PLAYER).map(|u| u.id).collect();
        // Initial units predate the first frame, so their creation flags have cleared by first
        // reveal.
        st.frame_end_units = st.units.len();
        let mut area = Self { st, timers: Timers::default(), trade_starts: Vec::new() };
        // Schedule the player's party update (event 0xB) 250 frames after placement.
        area.with_ctx(|ctx| {
            for monster in created {
                let unit = ctx.finish_monster_init(monster);
                ctx.set_neutral_spawn_target(unit);
            }
            let at = ctx.now() + combat::summon::ALLY_INFO_FIRST;
            for id in players {
                ctx.set_event_kind(id, combat::summon::EVENT_ALLY_INFO, at, 0, 0);
            }
        });
        area
    }

    /// Add monsters with their paths and collision during room population. Schedule AI immediately
    /// if any client occupies the room, including a room revealed by an act change before
    /// population.
    pub(crate) fn add_spawns(&mut self, game: &Game, spawns: &[SpawnSpec], player_slots: usize) {
        self.add_spawns_with_restores(game, spawns, player_slots, &[]);
    }

    /// Reopened rooms can mix new monsters and saved ones from a different zone rotation.
    pub(crate) fn add_spawns_with_restores(
        &mut self,
        game: &Game,
        spawns: &[SpawnSpec],
        player_slots: usize,
        restored: &[inactive::InactiveMonster],
    ) {
        if spawns.is_empty() {
            return;
        }
        // A single slot scales as one player in Auto mode, even while that player is dead.
        // An explicit custom scaling override (1..=8) always takes precedence.
        let player_count = match self.st.custom_players {
            Some(n) => usize::from(n.clamp(1, 8)),
            None if player_slots <= 1 => 1,
            None => self.st.monster_player_count(),
        };
        for spawn in spawns {
            let record = restored.iter().find(|record| record.guid == spawn.guid);
            if record.is_some_and(|record| record.expired_colossal_participant(&self.st.colossal)) {
                continue;
            }
            let monster = push_monster_with_region(&mut self.st, spawn, player_count, true, record);
            let id = monster.id;
            if record.is_none() && self.st.rules.native_d2r {
                self.st.register_herald_population(id, spawn);
            }
            attach_monster_path(&mut self.st, id as usize);
            self.with_ctx(|ctx| {
                ctx.finish_monster_init(monster);
                ctx.set_neutral_spawn_target(id);
            });
            if self.st.units[id as usize].room.is_some_and(|room| room_has_clients(game, room)) {
                self.st.units[id as usize].pending_spawn = true;
                self.with_ctx(|ctx| ctx.reschedule_think(id));
            }
        }
    }

    /// The monsters [`Area::add_spawns`] created take the level of their room (`level`, by
    /// global room id); each one neither dying nor dead joins that level's quest.
    pub(crate) fn attach_level_quests(&mut self, spawns: &[SpawnSpec], level: impl Fn(u32) -> Option<i32>) {
        for spawn in spawns {
            let Some(id) = self.with_ctx(|ctx| ctx.find_monster(spawn.guid)) else { continue };
            let Some(level) = level(spawn.room) else { continue };
            self.st.units[id as usize].level = Some(level);
            if matches!(self.st.units[id as usize].mode, mode::DEATH | mode::DEAD) {
                continue;
            }
            quest_hooks::attach_to_level(&mut self.st, id, level);
        }
    }

    /// Apply [`MonsterTraits`] in creation order so each leader exists before its minions are
    /// linked.
    pub(crate) fn apply_monster_traits(&mut self, traits: &[MonsterTraits]) {
        let paths = self.with_ctx(|ctx| {
            let mut paths = Vec::new();
            for t in traits {
                ctx.apply_world_traits(t);
                if let Some(unit) = ctx.find_monster(t.guid) {
                    if t.herald_tier != 0 {
                        ctx.apply_herald_tier(unit, t.herald_tier);
                    }
                    let unit = &mut ctx.st.units[unit as usize];
                    if let (Some((room, slot)), Some(ai)) = (t.spawn_coord, &mut unit.ai) {
                        ai.vision = ctx.st.ai.spawn_vision(room, slot);
                    }
                    unit.resurrect |= t.resurrect;
                    unit.summoner |= t.summoner;
                }
                if let (Some(path), Some(unit)) = (&t.map_ai, ctx.find_monster(t.guid)) {
                    paths.push((unit, path.clone()));
                }
            }
            paths
        });
        for (unit, path) in paths {
            self.set_map_ai(unit, path);
        }
        self.with_ctx(|ctx| {
            for t in traits {
                if let Some(unit) = ctx.find_monster(t.guid) {
                    ctx.population_hooks(unit, &t.hooks);
                }
            }
        });
    }

    /// Place a joining player from the egress record, including collision and additional saved base
    /// stats.
    pub(crate) fn add_player(&mut self, game: &Game, spec: &PlayerSpec, stats: &[(u32, i32)]) -> UnitId {
        let id = push_player(&mut self.st, game, spec);
        let room_hint = self.st.units[id as usize].room.map(|r| r as usize);
        // A restored cursor item blocks the placement mode change, leaving the loaded neutral mode.
        let holding_item = self.st.has_cursor_item(spec.client);
        if !holding_item {
            self.st.units[id as usize].mode = self.player_idle_mode(room_hint);
        }
        // Legacy character loading already queued neutral. A blocked change to town idle
        // leaves that update pending for observers after player initialization.
        if !self.st.rules.native_d2r || !holding_item {
            self.st.units[id as usize].do_update = true;
        }
        let unit = &mut self.st.units[id as usize];
        for &(stat, value) in stats {
            unit.set(stat, value);
        }
        let (x, y) = unit.pos;
        let room = self.st.map.room_at_near(room_hint, x, y);
        PLAYER_FOOTPRINT.add(&mut self.st.map, room, x, y);
        // Schedule the party update 250 frames after placement.
        self.with_ctx(|ctx| {
            let at = ctx.now() + combat::summon::ALLY_INFO_FIRST;
            ctx.set_event_kind(id, combat::summon::EVENT_ALLY_INFO, at, 0, 0);
        });
        id
    }

    /// Remove the player's room link, collision and timers. Retain the unit record to keep client
    /// indices stable.
    pub(crate) fn remove_player(&mut self, client: usize) {
        self.st.monster_views.remove(&client);
        let Some(id) = self.st.units.iter().position(|unit| unit.client == Some(client) && unit.kind == UNIT_PLAYER) else {
            return;
        };
        let (x, y) = self.st.units[id].pos;
        if let Some(unit_room) = self.st.units[id].room {
            let room = self.st.map.room_at_near(Some(unit_room as usize), x, y);
            PLAYER_FOOTPRINT.remove(&mut self.st.map, room, x, y);
        }
        self.st.units[id].room = None;
        self.st.units[id].client = None;
        self.st.combat.summon.untrack_player(id as UnitId);
        self.st.pending_interacts.remove(&client);
        self.st.combat.party_life.remove(&(id as UnitId));
        self.st.ai.player_reveals.remove(&(id as UnitId));
        // Clear all player event kinds, which are below 15.
        for kind in 0..15 {
            self.timers.cancel(TimerFamily::Player, &(id as UnitId), kind, 0);
        }
        // The departed client no longer holds any revealed unit.
        for unit in &mut self.st.units {
            unit.forget_viewer(client);
        }
        // The leave save already owns its copy. Even an empty body without an inventory
        // needs a room deletion, and its room can be in a different act from the owner.
        let owner = self.st.units[id].id;
        self.st.combat.new_corpses.retain(|&(unit, _)| unit != owner);
        self.st.combat.corpses.retain(|body| {
            if body.owner != owner {
                return true;
            }
            if let Some((room, (x, y))) = body.placement() {
                if let Some(loot) = self.st.loot.as_mut() {
                    loot.deleted.push((Some(room), UNIT_PLAYER as u8, body.guid));
                }
                // Freeing the body unlinks its path. Only an actual pickup also
                // removes the size vector before unlinking it.
                let grid = self.st.map.room_at_near(Some(room as usize), x, y);
                PLAYER_FOOTPRINT.remove(&mut self.st.map, grid, x, y);
            }
            false
        });
        if let Some(loot) = self.st.loot.as_mut() {
            loot.corpses.retain(|body| {
                if body.owner_client != client {
                    return true;
                }
                for item in &body.inventory.items {
                    crate::item::replenish::cancel_replenish_in_map(&mut loot.replenish_timers, item);
                }
                false
            });
            if let Some(inv) = loot.inventories.iter().find(|inv| inv.client == client) {
                for item in &inv.items {
                    crate::item::replenish::cancel_replenish_in_map(&mut loot.replenish_timers, item);
                }
            }
            loot.remove_client_ground_views(client);
        }
    }

    /// Publish the route on calculation and after each step, including replans.
    pub(crate) fn mirror_player_path(&mut self, client: usize, path: &DynamicPath) {
        if let Some(unit) = self.st.units.iter_mut().find(|u| u.client == Some(client) && u.kind == UNIT_PLAYER) {
            unit.mirror_walk_path(path);
            unit.remember_host_path(&self.st.combat, path);
        }
    }

    /// Mirror the path while combat owns it, then return it once on landing or reaching idle.
    /// Charge keeps the ordinary path type, and hit recovery can replace either animation.
    pub(crate) fn take_player_combat_path(&mut self, player: UnitId) -> Option<DynamicPath> {
        let unit = &mut self.st.units[player as usize];
        let moving = unit.has_combat_path(&self.st.combat);
        let path = &mut unit.path;
        if moving {
            let active = path.dynamic.as_deref_mut()?;
            let current = active.clone();
            active.flags &= !crate::path::FLAG_ROOM_CHANGED;
            Some(current)
        } else if std::mem::take(&mut path.combat_path_ended) {
            path.host_path.take().map(|p| *p)
        } else {
            None
        }
    }

    /// Moving to another room removes the old update link. Reserve the new
    /// position even on a quiet step, in case the player is hit later this frame.
    /// The client's visible rooms still change during the room visit.
    pub(crate) fn transfer_walker(&mut self, game: &mut Game, client: usize, room: Option<usize>) {
        game.clients[client].unit_room = room.map(|id| id as u32);
        if room.is_some() && !self.st.rules.native_d2r
            && let Some(player) = self.st.units.iter_mut().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))
        {
            self.st.link_marks.insert(player.id as usize, crate::egress::frame::link_mark(game));
            player.update_link = crate::unit_guids::next_room_link();
        }
    }

    /// Sample a host-managed walk or run before handling arrival.
    pub(crate) fn record_player_step(&mut self, client: usize, at: [u16; 2]) {
        if let Some(unit) = self.st.units.iter().find(|u| u.client == Some(client) && u.kind == UNIT_PLAYER) {
            self.st.ai.record_player_history(unit.id, (i32::from(at[0]), i32::from(at[1])));
        }
    }

    /// Record a successful relocation after the host has resolved the landing point.
    pub(crate) fn record_player_relocation(&mut self, client: usize, at: (i32, i32)) {
        if let Some(unit) = self.st.units.iter().find(|u| u.client == Some(client) && u.kind == UNIT_PLAYER).map(|u| u.id) {
            self.with_ctx(|ctx| ctx.record_relocation(unit, at));
        }
    }

    /// Move the player's position and collision to `(x, y)`.
    #[allow(dead_code)]
    pub(crate) fn relocate_player(&mut self, client: usize, x: i32, y: i32) {
        self.relocate_player_to_room(client, x, y, None);
    }

    /// Relocate the player using a global room hint to distinguish overlapping act coordinates.
    pub(crate) fn relocate_player_to_room(&mut self, client: usize, x: i32, y: i32, dest_room: Option<u32>) {
        let Some(id) = self.st.units.iter().position(|unit| unit.client == Some(client) && unit.kind == UNIT_PLAYER) else {
            return;
        };
        let (old_x, old_y) = self.st.units[id].pos;
        let old_hint = self.st.units[id].room.map(|r| r as usize);
        let old_room = self.st.map.room_at_near(old_hint, old_x, old_y);
        PLAYER_FOOTPRINT.remove(&mut self.st.map, old_room, old_x, old_y);
        let new_hint = dest_room.map(|r| r as usize).or(old_hint);
        let room = self.st.map.room_at_near(new_hint, x, y);
        PLAYER_FOOTPRINT.add(&mut self.st.map, room, x, y);
        self.st.units[id].pos = (x, y);
        if let Some(dest) = dest_room {
            self.st.units[id].sync_player_room(Some(dest));
        }
    }

    /// Player animation mode for hosts that manage movement themselves.
    pub(crate) fn player_mode_mut(&mut self, client: usize) -> Option<&mut u32> {
        self.st.units.iter_mut().find(|unit| unit.client == Some(client)).map(|unit| &mut unit.mode)
    }

    /// A client without an area unit still needs an empty cursor.
    pub(crate) fn player_move_gate(&mut self, client: usize, new: u32) -> bool {
        let Some(unit) = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id) else {
            return !self.st.has_cursor_item(client);
        };
        self.with_ctx(|ctx| ctx.player_move_gate(unit, new))
    }

    /// An interaction requests Run before the stamina check. A held item blocks the
    /// approach before it can cancel the current skill or its animation timers.
    pub(crate) fn interaction_move_gate(&mut self, client: usize) -> bool {
        self.player_move_gate(client, combat::pmode::RUN)
    }

    /// The path can enter a new room before the area synchronizes the player's position.
    pub(crate) fn player_idle_mode(&self, room: Option<usize>) -> u32 {
        if self.st.map.room_in_town(room) { combat::pmode::TOWN_NEUTRAL } else { PLAYER_NEUTRAL }
    }

    /// Return the client's player to idle mode.
    pub(crate) fn player_set_idle(&mut self, client: usize) {
        if let Some(unit) = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id) {
            self.with_ctx(|ctx| ctx.player_set_idle(unit));
        }
    }

    /// Complete an animation before its scheduled markers and end event fire.
    pub(crate) fn finish_player_animation(&mut self, client: usize) {
        if let Some(unit) = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id) {
            self.with_ctx(|ctx| {
                ctx.remove_kind(unit, EVENT_MODE_CHANGE);
                ctx.player_end_anim(unit);
            });
        }
    }

    /// Check command `id` against [`dead_state::packet_passes`]. Allow it without an area unit.
    pub(crate) fn player_packet_gate(&self, client: usize, id: u8) -> bool {
        let Some(u) = self.st.units.iter().find(|u| u.client == Some(client)) else { return true };
        dead_state::packet_passes(id, u.mode, u.state(STATE_UNINTERRUPTABLE))
    }

    /// The area's room collision (the generated level host keeps its room grids here).
    pub(crate) fn map_mut(&mut self) -> &mut CollisionMap {
        &mut self.st.map
    }

    pub(crate) fn map(&self) -> &CollisionMap {
        &self.st.map
    }

    /// Queue a unit message outside a dispatch (see `Ctx::queue_message`).
    pub(crate) fn queue_message(&mut self, unit: UnitId, message: QueuedMsg) {
        self.with_ctx(|ctx| ctx.queue_message(unit, message));
    }

    /// Schedule hover text removal at `expire` (event 6). This does not send the initial chat text.
    pub(crate) fn set_hover_text(&mut self, unit: UnitId, expire: u32) {
        self.with_ctx(|ctx| {
            ctx.um(unit).hover_expire = Some(expire);
            ctx.set_event_kind(unit, EVENT_FREE_HOVER, expire, 0, 0);
        });
    }

    /// Attach a timed state without a skill or stat for fixtures.
    pub(crate) fn timed_state(&mut self, source: UnitId, target: UnitId, state: u32, frames: i32) {
        let args = StateArgs { unit: source, target, skill: 0, skill_level: 0, duration_frames: frames, stat: u32::MAX, skill_calc: 0, state };
        self.with_ctx(|ctx| HitHost::set_state_with_expiry(ctx, args));
    }

    pub(crate) fn monster_hitpoints(&self, id: UnitId) -> i32 {
        self.st.units[id as usize].stat(stat::HITPOINTS)
    }

    pub(crate) fn monster_max_hitpoints(&self, id: UnitId) -> i32 {
        self.st.units[id as usize].stat(stat::MAXHP)
    }

    /// Run `f` with timer edits at the current frame (outside a dispatch).
    pub(crate) fn with_ctx<R>(&mut self, f: impl FnOnce(&mut Ctx<'_>) -> R) -> R {
        self.with_game_ctx(None, f)
    }

    pub(crate) fn with_game_ctx<R>(&mut self, game: Option<&mut Game>, f: impl FnOnce(&mut Ctx<'_>) -> R) -> R {
        let now = self.st.frame as i32;
        let mut queue = QueueAt { queue: &mut self.timers, now };
        let mut ctx = Ctx { st: &mut self.st, timers: &mut queue, game };
        f(&mut ctx)
    }

    /// Player inputs for interaction and inventory pickup.
    pub(crate) fn picker(&self, game: &Game, client: usize) -> Option<(UnitId, crate::item::pickup::Picker)> {
        use crate::item::pickup::{PartyMember, Picker};
        let player = self.st.units.iter().find(|u| u.client == Some(client))?;
        let unit = player.id;
        let me = &game.clients[client];
        // Visit party members with rooms in this area, newest first when party lists are available.
        let my_level = player.room.and_then(|r| self.st.ai.rooms.get(&r)).map(|r| r.level);
        let party = if me.party_id == crate::egress::frame::NO_PARTY {
            Vec::new()
        } else {
            let mut members: Vec<(usize, PartyMember)> = self
                .st
                .units
                .iter()
                .filter(|u| u.kind == UNIT_PLAYER && u.room.is_some())
                .filter(|u| {
                    my_level.is_none()
                        || u.room.and_then(|r| self.st.ai.rooms.get(&r)).map(|r| r.level) == my_level
                })
                .filter_map(|u| u.client.filter(|&c| c != client && game.clients[c].party_id == me.party_id).map(|c| (c, u)))
                .map(|(c, u)| {
                    let rank = self.st.combat.party_lists.get(&me.party_id).and_then(|list| list.iter().position(|&m| m == u.id));
                    (rank.unwrap_or(usize::MAX), PartyMember { client: c, level: u.stat(stat::LEVEL), alive: dead_state::unit_alive(&self.st, u.id) })
                })
                .collect();
            members.sort_by_key(|(rank, _)| *rank);
            members.into_iter().map(|(_, member)| member).collect()
        };
        let wearer = combat::item_bridge::wearer(&self.st, unit);
        let picker = Picker {
            guid: player.guid,
            pos: player.pos,
            room: player.room,
            level: wearer.level,
            class_id: wearer.class_id,
            expansion: wearer.expansion,
            strength: wearer.strength,
            dexterity: wearer.dexterity,
            weapon_req_percent: wearer.weapon_req_percent,
            // NPC dialogue can advance the current difficulty's record between item events.
            quest_record: self
                .quests()
                .and_then(|q| q.player_by_client(client).map(|p| q.players[p].record.to_vec()))
                .unwrap_or_else(|| me.quest_record.clone()),
            world_busy: quest_hooks::world_busy(&self.st, client),
            alive: dead_state::unit_alive(&self.st, player.id),
            party_id: me.party_id,
            party,
        };
        Some((unit, picker))
    }

    /// Handle entity interaction (0x16) and send pickup packets immediately. Return `None` without
    /// loot.
    pub(crate) fn interact(&mut self, game: &mut Game, client: usize, unit_type: u32, guid: u32, to_cursor: bool) -> Option<crate::item::pickup::Status> {
        self.interact_and_walk(game, client, unit_type, guid, to_cursor).0
    }

    pub(crate) fn retry_interact(&mut self, game: &mut Game, request: WalkRequest) {
        let to_cursor = match request.action {
            WalkAction::Interact { to_cursor } => to_cursor,
            WalkAction::Skill { id, left } => {
                if self.with_ctx(|ctx| ctx.finish_skill_approach(request.client, u32::from(request.unit_type), request.guid, id, left)) {
                    // The new cast replaces the walker's idle message this frame.
                    game.clients[request.client].mode_message = None;
                    game.clients[request.client].mode_near_target = None;
                }
                return;
            }
        };
        self.interact(game, request.client, u32::from(request.unit_type), request.guid, to_cursor);
        // A retry can start another path, but the action is consumed once.
        self.st.pending_interacts.remove(&request.client);
    }

    /// Standalone hosts advance their own player paths.
    pub(crate) fn interact_and_walk(
        &mut self,
        game: &mut Game,
        client: usize,
        unit_type: u32,
        guid: u32,
        to_cursor: bool,
    ) -> (Option<crate::item::pickup::Status>, bool) {
        let (status, movement) = self.interact_or_approach(game, client, unit_type, guid, to_cursor, |_| Vec::new());
        let started = match movement {
            InteractionMove::Approach(request) => crate::item::walk::start(self, game, request),
            _ => false,
        };
        (status, started)
    }

    /// Resolve range and immediate effects before asking the movement host to
    /// change the route. Nearby pickups and trades leave the path intact.
    pub(crate) fn interact_or_approach(
        &mut self,
        game: &mut Game,
        client: usize,
        unit_type: u32,
        guid: u32,
        to_cursor: bool,
        offers: impl FnOnce(i32) -> Vec<Vec<u8>>,
    ) -> (Option<crate::item::pickup::Status>, InteractionMove) {
        self.sync_players_in(game);
        if unit_type == UNIT_MONSTER {
            let Some(npc) = self.st.actor_by_guid(UNIT_MONSTER, guid).map(|u| u.id) else {
                return (Some(crate::item::pickup::Status::BadTarget), InteractionMove::Keep);
            };
            let request = WalkRequest::interact(client, UNIT_MONSTER as u8, guid, to_cursor);
            let movement = self.npc_interact_or_pick(game, npc, request, offers);
            return (Some(crate::item::pickup::Status::Ok), movement);
        }
        if let Some(loot) = self.st.loot.as_mut() {
            loot.current_frame = game.frame;
        }
        let Some((unit, picker)) = self.picker(game, client) else { return (None, InteractionMove::Keep) };
        // Handle live players and corpses.
        if unit_type == UNIT_PLAYER && guid != picker.guid && self.st.loot.is_some() {
            let status = self.interact_player(game, client, unit, &picker, guid, to_cursor);
            let walk = crate::item::walk::take_request(&mut self.st, client, UNIT_PLAYER as u8, guid);
            return (Some(status), walk);
        }
        // Check the line in the player's room with mask 0x804. Size each endpoint by the opposite
        // unit.
        let blocked = |map: &crate::path::CollisionMap, from: (i32, i32), to: (i32, i32)| {
            map.room_at(from.0, from.1).is_some_and(|room| crate::path::unit_line_collision(map, Some(room), from, 1, to, 2, 0x804))
        };
        let Some(loot) = self.st.loot.as_mut() else { return (None, InteractionMove::Keep) };
        let ammunition = !to_cursor && unit_type == u32::from(crate::item::pickup::UNIT_ITEM) && loot.can_refill_arms(guid);
        let status = loot.interact(&mut self.st.map, client, &picker, unit_type, guid, to_cursor, &blocked);
        let frame = game.frame;
        for (_, what) in loot.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit, what });
        }
        let inventory = loot.inventory(client);
        // The pickup sound or inventory refresh links the player during interaction.
        // Later monster updates in this room go ahead of the player's packets.
        if inventory.sound.is_some() || inventory.refresh {
            crate::egress::frame::link_unit(game, client);
        }
        let direct = std::mem::take(&mut inventory.direct);
        for packet in &direct {
            game.clients[client].queue_packet(packet);
        }
        let carried = !to_cursor && status == crate::item::pickup::Status::Ok;
        let active = carried && unit_type == u32::from(crate::item::pickup::UNIT_ITEM)
            && self.sync_active_pickup(game, client, unit, guid);
        if !active {
            if ammunition {
                combat::item_bridge::sync_arms(&mut self.st, unit);
            } else if carried {
                combat::item_bridge::sync_boots(&mut self.st, unit);
            }
        }
        quest_hooks::flush_pickup(&mut self.st, game, client, 0, to_cursor);
        combat::flush_direct(&mut self.st, game);
        let walk = crate::item::walk::take_request(&mut self.st, client, crate::item::pickup::UNIT_ITEM, guid);
        (Some(status), walk)
    }

    /// Return whether this pickup activated equipment and refreshed the combat arms.
    /// Ground placement changes the inventory before its bonuses reach the unit.
    fn sync_active_pickup(&mut self, game: &mut Game, client: usize, unit: UnitId, guid: u32) -> bool {
        use crate::item::{generate::mode, stats};
        if self.st.rules.native_d2r {
            return false;
        }
        let Some(loot) = self.st.loot.as_ref() else { return false };
        let Some(inventory) = loot.inventories.iter().find(|inv| inv.client == client) else { return false };
        let Some(item) = inventory.items.iter().find(|item| item.guid == guid) else { return false };
        let player = &self.st.units[unit as usize];
        let equipped = item.mode == mode::EQUIPMENT;
        if !equipped && !stats::active_charm(&loot.data.tables, item, &stats::equipment_wearer(player, self.st.rules.expansion, 0)) {
            return false;
        }
        let old = combat::item_bridge::EquipmentMaxima::capture(player);
        if equipped {
            // Attach the new item's bonuses and grant skills before validating the hands.
            // Unlike a charm, an automatic equip does not recheck disabled gear.
            let before = combat::item_bridge::EquipmentSkills::capture(inventory, &loot.data.tables);
            stats::sync_player(&mut self.st, unit, client);
            combat::item_events::sync_player_item_events(&mut self.st, unit);
            self.apply_equipment_skills(game, client, unit, before, None);
            combat::item_bridge::sync_arms(&mut self.st, unit);
        } else {
            // A charm can qualify disabled gear. Apply the full change before rescaling.
            self.with_game_ctx(Some(game), |ctx| ctx.refresh_carried_equipment(unit));
        }
        old.rescale(&mut self.st.units[unit as usize], Some(game));
        true
    }

    /// Use a belt item (0x26) and schedule drink effects. Return `None` without loot.
    pub(crate) fn use_belt(&mut self, game: &mut Game, client: usize, guid: u32, use_merc: bool) -> Option<crate::item::pickup::Status> {
        self.use_belt_at(game, client, guid, use_merc, false, None)
    }

    /// [`Self::use_belt`] with the player's room in town or not and the world's town portal
    /// cast (a Town Portal scroll in the belt).
    pub(crate) fn use_belt_at(
        &mut self,
        game: &mut Game,
        client: usize,
        guid: u32,
        use_merc: bool,
        in_town: bool,
        town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
    ) -> Option<crate::item::pickup::Status> {
        self.sync_players_in(game);
        let unit = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id);
        let previous = unit.and_then(|u| self.st.combat.right_skill.get(&u).copied());
        let used = crate::item::belt_use::use_belt_in_area(&mut self.st, game, client, guid, use_merc, in_town, town_portal)?;
        // Emptying the selected right-hand item skill refreshes the aura just like a manual
        // selection.
        if let Some(unit) = unit
            && self.st.combat.right_skill.get(&unit).copied() != previous
        {
            self.init_right_aura(Some(game), unit, previous);
        }
        combat::item_events::sync_player_item_events(&mut self.st, used.player);
        self.with_ctx(|ctx| {
            if let Some(at) = used.state_event {
                ctx.set_event_kind(used.player, EVENT_REMOVE_STATE, at, 0, 0);
            }
            if let Some(merc) = used.merc {
                if let Some(at) = used.merc_regen {
                    ctx.remove_kind(merc, EVENT_STAT_REGEN);
                    ctx.set_event_kind(merc, EVENT_STAT_REGEN, at, 0, 0);
                }
                if let Some(at) = used.merc_state_event {
                    ctx.set_event_kind(merc, EVENT_REMOVE_STATE, at, 0, 0);
                }
            }
        });
        self.award_item_experience(game, &used);
        self.sync_players_in(game);
        used.status
    }

    /// Award experience from a used item, with any level-up, between the item's vitals syncs.
    pub(crate) fn award_item_experience(&mut self, game: &mut Game, used: &crate::item::belt_use::AreaUse) {
        if used.experience == 0 {
            return;
        }
        self.sync_players_in(game);
        let level = self.st.units[used.player as usize].stat(stat::LEVEL);
        self.with_ctx(|ctx| ctx.player_update_experience(used.player, level, used.experience));
        self.sync_players_out(game);
    }

    /// Use a stored item (0x20) with the player's town status and the world's portal handler.
    pub(crate) fn use_stored_item(
        &mut self,
        game: &mut Game,
        client: usize,
        guid: u32,
        in_town: bool,
        town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
    ) -> Option<crate::item::pickup::Status> {
        let (status, respec) = self.use_stored_item_with_respec(game, client, guid, in_town, town_portal)?;
        if respec {
            self.consume_respec_token(game, client, guid);
        }
        status
    }

    /// Queue the removal after the reset's direct skill messages and before the inventory refresh.
    pub(crate) fn consume_respec_token(&mut self, game: &mut Game, client: usize, guid: u32) {
        let Some(loot) = self.st.loot.as_mut() else { return };
        let target = &mut game.clients[client];
        for packet in loot.consume_respec_token(client, target.guid, guid) {
            target.queue_packet(&packet);
        }
        for (_, what) in loot.unported.drain(..) {
            if let Some(player) = self.st.units.iter().find(|u| u.client == Some(client)) {
                self.st.events.push(Event::Unported { frame: game.frame, unit: player.id, what });
            }
        }
    }

    /// Report whether the caller must reset skills and stats, then consume the token.
    pub(crate) fn use_stored_item_with_respec(
        &mut self,
        game: &mut Game,
        client: usize,
        guid: u32,
        in_town: bool,
        town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
    ) -> Option<(Option<crate::item::pickup::Status>, bool)> {
        self.sync_players_in(game);
        let used = crate::item::belt_use::use_stored_in_area(&mut self.st, game, client, guid, in_town, town_portal)?;
        combat::item_events::sync_player_item_events(&mut self.st, used.player);
        self.with_ctx(|ctx| {
            if let Some(at) = used.state_event {
                ctx.set_event_kind(used.player, EVENT_REMOVE_STATE, at, 0, 0);
            }
        });
        self.award_item_experience(game, &used);
        self.sync_players_in(game);
        Some((used.status, used.respec))
    }

    /// Apply a timed state to the player and its stat list. Schedule event 0xC at the expiry frame
    /// to remove it.
    pub(crate) fn add_player_timed_state(&mut self, game: &Game, client: usize, state: u32, frames: u32, owner: (u32, u32)) {
        self.sync_players_in(game);
        let Some(unit) = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id) else { return };
        let timeout = self.st.frame.wrapping_add(frames);
        self.with_ctx(|ctx| {
            ctx.set_event_kind(unit, EVENT_REMOVE_STATE, timeout, 0, 0);
            ctx.set_state(unit, state, true);
            let mut list = StatList::new(2, timeout as i32, owner.0, owner.1);
            list.state = state;
            list.expire = Expire::Default;
            ctx.um(unit).states.attach(list);
        });
    }

    /// Select a skill (0x3C). Without loot, skip ownership checks and return no status.
    pub(crate) fn select_skill_packet(&mut self, game: &mut Game, client: usize, packet: &[u8]) -> Option<crate::item::pickup::Status> {
        if self.st.loot.is_none() {
            let skill = u16::from_le_bytes([packet[1], packet[2]]);
            let hand = u16::from_le_bytes([packet[3], packet[4]]);
            self.select_unchecked(Some(game), client, i32::from(skill), hand & 0x8000 != 0);
            return None;
        }
        self.sync_players_in(game);
        let unit = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id);
        let previous = unit.and_then(|u| self.st.combat.right_skill.get(&u).copied());
        let status = crate::item::skill_select::select_in_area(&mut self.st, game, client, packet);
        if let Some(unit) = unit
            && status == crate::item::pickup::Status::Ok
            && u16::from_le_bytes([packet[3], packet[4]]) & 0x8000 == 0
        {
            self.init_right_aura(Some(game), unit, previous);
        }
        Some(status)
    }

    /// Resolve active skills only after learned ranks and equipment are available. The saved
    /// fallback and switch pairs survive even if a skill cannot currently be selected.
    pub(crate) fn restore_hand_skills(&mut self, unit: UnitId, client: usize) {
        use crate::item::skill_select::{self, Hand, SKILL_ATTACK, SKILL_LEFT_HAND_SWING};

        let hands = &self.st.loot.as_mut().expect("live inventory").inventory(client).hands;
        let saved = [hands.left_data, hands.right_data];
        let [left, right] = saved.map(|hand| {
            if hand.skill > SKILL_ATTACK && hand.skill != SKILL_LEFT_HAND_SWING
                && skill_select::skill_level(&self.st, unit, hand.skill, hand.owner).is_some()
            {
                hand
            } else {
                Hand::default()
            }
        });
        let hands = &mut self.st.loot.as_mut().expect("live inventory").inventory(client).hands;
        hands.left = left;
        hands.right = right;
        skill_select::apply_selection(&mut self.st, client);
        if right.skill != SKILL_ATTACK {
            self.init_right_aura(None, unit, None);
        }
    }

    /// Initialize the aura after a right-hand selection.
    fn init_right_aura(&mut self, game: Option<&mut Game>, unit: UnitId, previous: Option<i32>) {
        if self.st.combat.rules.is_none() {
            return;
        }
        let Some(skill) = self.st.combat.right_skill.get(&unit).copied() else { return };
        self.with_game_ctx(game, |ctx| ctx.select_right_aura(unit, previous, skill));
    }

    /// Make `unit` the player's hireling for fixtures.
    pub(crate) fn hire(&mut self, client: usize, unit: UnitId) {
        let guid = self.st.units[unit as usize].guid;
        if let Some(loot) = self.st.loot.as_mut() {
            loot.inventory(client).hireling = Some(guid);
        }
    }

    /// Direct stationary attacks for area fixtures.
    pub(crate) fn player_attack(&mut self, game: &Game, client: usize, unit_type: u32, guid: u32) {
        self.player_attack_hand(game, client, 0x07, unit_type, guid);
    }

    pub(crate) fn player_right_attack(&mut self, game: &Game, client: usize, unit_type: u32, guid: u32) {
        self.player_attack_hand(game, client, 0x0E, unit_type, guid);
    }

    /// Return a pending skill when the host needs to start an entity path.
    pub(crate) fn player_attack_hand(&mut self, game: &Game, client: usize, opcode: u8, unit_type: u32, guid: u32) -> Option<WalkRequest> {
        self.sync_players_in(game);
        self.with_ctx(|ctx| ctx.player_attack_hand(client, opcode, unit_type, guid))
    }

    /// Kick the trap chest at `pos` with the client's player.
    pub(crate) fn kick_object(&mut self, game: &mut Game, client: usize, guid: u32, pos: (i32, i32)) {
        self.sync_players_in(game);
        self.with_ctx(|ctx| ctx.kick_object(client, guid, pos));
        self.write_back_command_costs(game, client);
    }

    /// Preserve the cast point and costs paid at skill start across the next player sync,
    /// including life spent under Blood Mana even when payment removes the curse.
    pub(crate) fn write_back_command_costs(&mut self, game: &mut Game, client: usize) {
        let Some(unit) = self.st.units.iter_mut().find(|u| u.client == Some(client)) else { return };
        if let Some(vitals) = game.clients.get_mut(client).and_then(|c| c.unit.as_mut()) {
            vitals.hitpoints = unit.stat(stat::HITPOINTS);
            vitals.mana = unit.stat(combat::cstat::MANA);
            combat::write_cast_sp1(&mut self.st.combat.sorc, unit, vitals);
            // Link the mode change before timers, even when only observers see
            // the cast. Later hits keep the player's place in the update list.
            if unit.do_update {
                crate::egress::frame::link_unit(game, client);
            }
        }
    }

    fn dispatch_timer_families(&mut self, frame: i32, families: &[TimerFamily]) {
        self.dispatch_timer_families_with(frame, families, &mut |_, _, _| {});
    }

    fn dispatch_timer_families_with(
        &mut self,
        frame: i32,
        families: &[TimerFamily],
        tower_chest: &mut dyn FnMut(&mut State, usize, combat::missile_extra::TowerChestEffect),
    ) {
        self.dispatch_timers(frame, families, None, &mut |st, _, room, effect| tower_chest(st, room, effect));
    }

    fn dispatch_timers(
        &mut self,
        frame: i32,
        families: &[TimerFamily],
        game: Option<&mut Game>,
        tower_chest: &mut TimerChestHandler<'_>,
    ) {
        self.dispatch_timers_with_recovery(frame, families, game, &PlayerTicks::default(), tower_chest, &mut |_, _| {});
    }

    fn run_unit_timer(
        &mut self,
        edits: &mut UnitTimerEdits<'_, UnitId, TimerCallback>,
        timer: &UnitTimer<UnitId, Option<TimerCallback>>,
        game: Option<&mut Game>,
        ticks: &PlayerTicks,
        tower_chest: &mut TimerChestHandler<'_>,
        rescue: &mut dyn FnMut(&mut Area, &mut Game),
    ) {
        let mut game = game;
        let st = &mut self.st;
        if timer.family == TimerFamily::Player && timer.kind == EVENT_STAT_REGEN {
            if let Some(game) = game.as_deref_mut()
                && let Some(&(_, recovery)) = ticks.recovery.iter().find(|&&(id, _)| id == timer.unit)
            {
                st.units[timer.unit as usize].apply_player_recovery_tick(game, recovery);
            }
            return;
        }
        if let Some(callback @ TimerCallback::CancelMapReveal) = timer.callback {
            // The oldest callback clears even a newer destination and cancels its expiry.
            st.ai.player_reveals.remove(&timer.unit);
            edits.cancel_delayed_callback(timer.family, &timer.unit, timer.kind, &callback);
            return;
        }
        let prev_act = st.map.active_act;
        if !st.map.room_acts.is_empty() {
            st.map.active_act = match timer.family {
                TimerFamily::Missile => st
                    .combat
                    .flights
                    .get(&timer.unit)
                    .and_then(|m| m.room.or_else(|| st.units.get(m.owner as usize)?.room.map(|r| r as usize)))
                    .map(|r| st.map.room_act(r)),
                TimerFamily::Player | TimerFamily::Monster => st
                    .units
                    .get(timer.unit as usize)
                    .and_then(|u| u.room)
                    .map(|r| st.map.room_act(r as usize)),
                _ => None,
            };
        }
        let mut ctx = Ctx { st, timers: edits, game: game.as_deref_mut() };
        match timer.family {
            TimerFamily::Missile => ctx.missile_step_with(timer.unit, tower_chest),
            TimerFamily::Item => ctx.item_timer(timer.unit, timer.kind),
            TimerFamily::Player if timer.kind == combat::summon::EVENT_ALLY_INFO => {
                ctx.broadcast_ally_info(timer.unit, timer.arg1 as u32, &ticks.party_life);
            }
            _ => ctx.on_timer(timer.unit, timer.kind, timer.arg1, timer.arg2),
        }
        ctx.st.map.active_act = prev_act;
        if timer.family == TimerFamily::Monster
            && (self.st.ai.cain_cage_room.is_some()
                || !self.st.ai.barricade_checks.is_empty()
                || self.anya_river_portal_pending())
            && let Some(game) = game.as_deref_mut()
        {
            // The next monster can already walk to the new object. Preserve
            // the earlier monsters' place behind its room update.
            let mark = crate::egress::frame::link_mark(game);
            for (id, unit) in self.st.units.iter().enumerate() {
                if unit.kind == UNIT_MONSTER && unit.update_link != 0 {
                    self.st.link_marks.entry(id).or_insert(mark);
                }
            }
            rescue(self, game);
        }
    }

    fn flush_player_objects(
        &mut self,
        game: &mut Game,
        world_skills: bool,
        player_objects: &mut dyn FnMut(&mut Area, &mut Game),
    ) {
        // Telekinesis and classic scroll or book casts resolve during the player turn.
        // Link the results before later player or monster timers and this frame's room updates.
        self.mark_linked_monsters(crate::egress::frame::link_mark(game));
        self.sync_players_out(game);
        if world_skills {
            // Earlier player timers can report party positions before an
            // object operation reveals the destination to either player.
            combat::flush_direct(&mut self.st, game);
        }
        player_objects(self, game);
        if world_skills {
            combat::flush_direct(&mut self.st, game);
        }
    }

    fn dispatch_player_timers_with_objects(
        &mut self,
        frame: i32,
        game: &mut Game,
        ticks: &PlayerTicks,
        player_objects: &mut dyn FnMut(&mut Area, &mut Game),
        rescue: &mut dyn FnMut(&mut Area, &mut Game),
    ) {
        let mut timers = std::mem::take(&mut self.timers);
        let before = (self.st.combat.summon.object_operates.len(), self.st.combat.world_skill_uses.len());
        timers
            .dispatch_recurring(frame, TimerFamily::Player, |edits, timer| {
                self.run_unit_timer(edits, timer, Some(&mut *game), ticks, &mut |_, _, _, _| {}, rescue);
            })
            .expect("timer bucket");
        self.timers = timers;
        let queued_objects = self.st.combat.summon.object_operates.len() > before.0;
        let queued_world_skills = !self.st.rules.native_d2r && self.st.combat.world_skill_uses.len() > before.1;
        if queued_objects || queued_world_skills {
            self.flush_player_objects(game, queued_world_skills, player_objects);
            self.import_players(game, false);
        }
        // Resolve each player timer's world skill or object action before the next
        // player timer runs so portal spawns, warps, and execution flags keep timer order.
        while let Some(timer) = self.timers.pop_delayed(frame, TimerFamily::Player).expect("timer bucket") {
            let before = (self.st.combat.summon.object_operates.len(), self.st.combat.world_skill_uses.len());
            let mut timers = std::mem::take(&mut self.timers);
            timers.with_delayed_edits(frame, &timer, |edits| {
                self.run_unit_timer(edits, &timer, Some(&mut *game), ticks, &mut |_, _, _, _| {}, rescue);
            });
            self.timers = timers;
            let queued_objects = self.st.combat.summon.object_operates.len() > before.0;
            let queued_world_skills = !self.st.rules.native_d2r && self.st.combat.world_skill_uses.len() > before.1;
            if queued_objects || queued_world_skills {
                self.flush_player_objects(game, queued_world_skills, player_objects);
                self.import_players(game, false);
            }
        }
        if !self.st.combat.summon.object_operates.is_empty()
            || (!self.st.rules.native_d2r && !self.st.combat.world_skill_uses.is_empty())
        {
            let world_skills = !self.st.rules.native_d2r && !self.st.combat.world_skill_uses.is_empty();
            self.flush_player_objects(game, world_skills, player_objects);
        }
    }

    fn dispatch_timers_with_recovery(
        &mut self,
        frame: i32,
        families: &[TimerFamily],
        mut game: Option<&mut Game>,
        ticks: &PlayerTicks,
        tower_chest: &mut TimerChestHandler<'_>,
        rescue: &mut dyn FnMut(&mut Area, &mut Game),
    ) {
        // Unit timers stay on the dispatcher's queue. The rescue callback only
        // schedules world object events, which use the act's separate queue.
        let mut timers = std::mem::take(&mut self.timers);
        timers
            .dispatch_families(frame, families, |edits, timer| {
                self.run_unit_timer(edits, timer, game.as_deref_mut(), ticks, tower_chest, rescue);
            })
            .expect("timer bucket");
        self.timers = timers;
    }

    /// Resurrect the player on 0x41. Reject an invalid size and sync restored vitals to egress
    /// before the next frame.
    pub(crate) fn resurrect(&mut self, game: &mut Game, client: usize, size: usize) -> bool {
        self.sync_players_in(game);
        let Some(player) = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id) else { return true };
        let handled = self.with_ctx(|ctx| ctx.resurrect(player, size));
        self.sync_players_out(game);
        handled
    }

    /// Set a fixture's hand outside a live command.
    #[cfg(test)]
    pub(crate) fn select_skill(&mut self, client: usize, skill: i32, left: bool) {
        self.select_unchecked(None, client, skill, left);
    }

    fn select_unchecked(&mut self, game: Option<&mut Game>, client: usize, skill: i32, left: bool) {
        let unit = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id);
        let previous = unit.and_then(|u| self.st.combat.right_skill.get(&u).copied());
        combat::select_skill(&mut self.st, client, skill, left);
        if let Some(unit) = unit
            && !left
        {
            self.init_right_aura(game, unit, previous);
        }
    }

    pub(crate) fn sync_players_in(&mut self, game: &Game) {
        self.import_players(game, true);
    }

    fn import_players(&mut self, game: &Game, track_walk: bool) {
        let mut walks = Vec::new();
        for unit in &mut self.st.units {
            let Some(client) = unit.client else { continue };
            if let Some(vitals) = game.clients[client].unit {
                unit.set(stat::HITPOINTS, vitals.hitpoints);
                unit.set(stat::MAXHP, vitals.max_life.wrapping_sub(unit.synced_max_bonus[0]));
                unit.set(stat::EXPERIENCE, vitals.experience as i32);
                let pos = (vitals.position.0 as i32, vitals.position.1 as i32);
                if track_walk {
                    walks.push((unit.id, unit.pos, pos, matches!(vitals.mode, PlayerMode::Walk | PlayerMode::TownWalk)));
                }
                unit.pos = pos;
            }
            unit.sync_player_room(game.clients[client].current_unit_room());
        }
        self.st.occupied_rooms = game.clients.iter().flat_map(|c| c.room.into_iter().chain(c.adjacent_rooms.iter().copied())).collect();
        combat::sync_in(&mut self.st, game);
        crate::item::stats::sync_players(&mut self.st, game);
        // Update the Blaze trail after walking.
        for (unit, before, after, walking) in walks {
            let prev = self.st.map.active_act;
            if !self.st.map.room_acts.is_empty() {
                self.st.map.active_act = self
                    .st
                    .units
                    .get(unit as usize)
                    .and_then(|u| u.room)
                    .map(|r| self.st.map.room_act(r as usize));
            }
            self.with_ctx(|ctx| ctx.walk_callback(unit, before, after, walking));
            self.st.map.active_act = prev;
        }
    }

    pub(crate) fn sync_players_out(&mut self, game: &mut Game) {
        for unit in &mut self.st.units {
            let Some(client) = unit.client else { continue };
            let client = &mut game.clients[client];
            client.level = unit.stat(stat::LEVEL) as u16;
            if let Some(vitals) = client.unit.as_mut() {
                vitals.hitpoints = unit.stat(stat::HITPOINTS);
                // Potions change the client's rate independently. Replace only the area share.
                let mut regen = unit.stat(stat::HPREGEN);
                let mut recovery = unit.stat(combat::cstat::MANARECOVERY);
                if unit.expiry_before_regen == self.st.frame as i32 {
                    // Area callbacks run later, but these lists expire before this tick.
                    for list in &unit.states.lists {
                        if list.flags & 2 != 0 && list.timeout <= unit.expiry_before_regen {
                            regen = regen.wrapping_sub(list.base(stat::HPREGEN));
                            recovery = recovery.wrapping_sub(list.base(combat::cstat::MANARECOVERY));
                        }
                    }
                }
                vitals.hpregen = vitals.hpregen.wrapping_sub(unit.synced_hpregen).wrapping_add(regen);
                unit.synced_hpregen = regen;
                vitals.manarecovery = vitals.manarecovery.wrapping_sub(unit.synced_manarecovery).wrapping_add(recovery);
                unit.synced_manarecovery = recovery;
                vitals.experience = unit.stat(stat::EXPERIENCE) as u32;
                // Stamina recovery follows the active animation, even while stationary.
                vitals.mode = unit.vitals_mode();
                vitals.god_mode = unit.god_mode;
                let states = &self.st.rules.states;
                let life = (0..states.flags.len() as u32).any(|s| unit.states.get(s) && states.flag(s, combat::poison::FLAG_LIFE));
                vitals.suppressed_hpregen = if life { unit.base_stats().get(&stat::HPREGEN).copied().unwrap_or(0) } else { 0 };
                vitals.prevent_heal = unit.states.get(combat::poison::STATE_PREVENTHEAL);
            }
        }
        self.sync_vitals_gold(game);
        combat::sync_out(&mut self.st, game);
    }

    /// The carried gold of the area's inventories into the clients' vitals units, which the
    /// vitals pass reads when the client's packets are flushed.
    pub(crate) fn sync_vitals_gold(&mut self, game: &mut Game) {
        if let Some(loot) = self.st.loot.as_mut() {
            loot.sync_vitals_gold(&mut game.clients);
        }
    }

    /// Keep potion expiry in egress order. Stamina and mana recovery follow any
    /// action, animation completion or right-hand aura queued before this frame's regeneration.
    fn dispatch_player_vitals(&mut self, game: &mut Game, frame: i32) -> PlayerTicks {
        let next = frame.wrapping_add(1);
        let mut due = Vec::new();
        let mut markers = Vec::new();
        let mut party_poll = false;
        for (at, timer) in self.timers.pending_delayed(TimerFamily::Player).take_while(|(at, _)| *at <= next) {
            let player = &mut self.st.units[timer.unit as usize];
            party_poll |= at == frame && timer.kind == combat::summon::EVENT_ALLY_INFO;
            if at == frame && timer.kind == EVENT_STAT_REGEN && let Some(client) = player.client {
                due.push((client, timer.unit));
            }
            if at != next {
                continue;
            }
            // Only expiries already queued precede the next tick. A one-frame effect
            // applied later still gets its tick.
            if timer.kind == EVENT_REMOVE_STATE {
                player.expiry_before_regen = next;
            }
            if (timer.kind == EVENT_END_ANIM
                || timer.kind == EVENT_MODE_CHANGE && matches!(timer.arg1, 1 | 2)
                || timer.kind == combat::aura::EVENT_PERIODIC_SKILLS && timer.arg1 == -1)
                && let Some(client) = player.client
                && !markers.contains(&(client, timer.unit))
            {
                markers.push((client, timer.unit));
            }
        }
        let mut ticks = PlayerTicks::default();
        // The party poll is armed 30 frames ahead (250 on placement), before
        // the one-frame regeneration tick. Keep its sample across egress regen.
        if party_poll {
            self.with_ctx(|ctx| {
                for &id in ctx.st.combat.party_lists.values().flatten() {
                    ticks.party_life.push((id, ctx.life_percentage(id)));
                }
            });
        }
        let before_vitals = crate::egress::frame::link_mark(game);
        crate::egress::frame::dispatch_player_timers_with_recovery(game, |client, unit| {
            if let Some(&(_, id)) = due.iter().find(|&&(owner, _)| owner == client) {
                // Keep the potion rate at its place in the client queue. The deferred
                // tick reads area stats after any earlier action or list expiry.
                ticks.recovery.push((id, unit.manarecovery.wrapping_sub(self.st.units[id as usize].synced_manarecovery)));
            } else {
                vitals::recover_stamina_and_mana(unit);
            }
        });
        // Regeneration can link a player even when a hit suppresses the health
        // packet. Keep earlier missile impacts in their original link interval.
        if crate::egress::frame::link_mark(game) != before_vitals {
            self.mark_linked_monsters(before_vitals);
        }
        // Regeneration just rearmed. Reserve its FIFO position even if the earlier
        // action marker is later cancelled or replaced.
        for (client, id) in markers {
            if game.timers.iter().any(|t| t.client == client && t.frame == next as u32 && t.kind == PlayerTimer::Regen) {
                let tick = timer(TimerFamily::Player, id, EVENT_STAT_REGEN, 0, 0);
                self.timers.schedule(frame, next, tick).expect("player regeneration timer");
            }
        }
        ticks
    }

    /// Advance the frame and dispatch timers in missile, egress player, area player, monster, object
    /// and item order. Send client updates, starting with monsters, then clear update flags.
    pub(crate) fn game_loop(&mut self, game: &mut Game) -> Result<(), crate::egress::Halt> {
        self.game_loop_with(game, &mut |_, _| Ok(()), &mut |_, _, _| Ok(()))
    }

    /// Run `prepare` after advancing the frame and before timers. Run `room_change` after each
    /// client's room ticker.
    pub(crate) fn game_loop_with(
        &mut self,
        game: &mut Game,
        prepare: &mut dyn FnMut(&mut Area, &mut Game) -> Result<(), crate::egress::Halt>,
        room_change: &mut dyn FnMut(&mut Area, &mut Game, usize) -> Result<(), crate::egress::Halt>,
    ) -> Result<(), crate::egress::Halt> {
        self.game_loop_with_updates(game, prepare, &mut |_, _| Ok(()), room_change)
    }

    /// Run `room_updates` before each client's other updates to remove objects from adjacent rooms.
    pub(crate) fn game_loop_with_updates(
        &mut self,
        game: &mut Game,
        prepare: &mut dyn FnMut(&mut Area, &mut Game) -> Result<(), crate::egress::Halt>,
        room_updates: &mut dyn FnMut(&mut Game, usize) -> Result<(), crate::egress::Halt>,
        room_change: &mut dyn FnMut(&mut Area, &mut Game, usize) -> Result<(), crate::egress::Halt>,
    ) -> Result<(), crate::egress::Halt> {
        self.game_loop_with_objects(game, prepare, &mut |_, _, _, _| {}, &mut |_, _| Ok(()), room_updates, room_change)?;
        self.free_unused_items(game.frame);
        Ok(())
    }

    /// Run host object timers after area object timers and before item timers.
    pub(crate) fn game_loop_with_objects(
        &mut self,
        game: &mut Game,
        prepare: &mut dyn FnMut(&mut Area, &mut Game) -> Result<(), crate::egress::Halt>,
        tower_chest: &mut TowerChestHandler<'_>,
        objects: &mut dyn FnMut(&mut Area, &mut Game) -> Result<(), crate::egress::Halt>,
        room_updates: &mut dyn FnMut(&mut Game, usize) -> Result<(), crate::egress::Halt>,
        room_change: &mut dyn FnMut(&mut Area, &mut Game, usize) -> Result<(), crate::egress::Halt>,
    ) -> Result<(), crate::egress::Halt> {
        self.game_loop_with_inits(
            game,
            prepare,
            tower_chest,
            &mut |_, _| Ok(Vec::new()),
            &mut |_, _| {},
            &mut |_, _| {},
            objects,
            &mut |_, game, index| room_updates(game, index),
            room_change,
            &mut |_, _, _, _| Vec::new(),
            &mut Area::retry_interact,
        )
    }

    /// Populate rooms in `prepare` and advance host paths in `walkers` after missile impacts.
    /// Use `player_init` for newly visible players and `arrival` to resolve interactions
    /// that can target world objects as well as units in the area.
    pub(crate) fn game_loop_with_inits(
        &mut self,
        game: &mut Game,
        prepare: &mut dyn FnMut(&mut Area, &mut Game) -> Result<(), crate::egress::Halt>,
        tower_chest: &mut TowerChestHandler<'_>,
        walkers: &mut dyn FnMut(&mut Area, &mut Game) -> Result<Vec<WalkRequest>, crate::egress::Halt>,
        player_objects: &mut dyn FnMut(&mut Area, &mut Game),
        rescue: &mut dyn FnMut(&mut Area, &mut Game),
        objects: &mut dyn FnMut(&mut Area, &mut Game) -> Result<(), crate::egress::Halt>,
        room_updates: &mut dyn FnMut(&mut Area, &mut Game, usize) -> Result<(), crate::egress::Halt>,
        room_change: &mut dyn FnMut(&mut Area, &mut Game, usize) -> Result<(), crate::egress::Halt>,
        player_init: &mut PlayerInit<'_>,
        arrival: &mut dyn FnMut(&mut Area, &mut Game, WalkRequest),
    ) -> Result<(), crate::egress::Halt> {
        game.frame = game.frame.wrapping_add(1);
        self.st.frame = game.frame;
        // A hit can drop gold before the item timer pass.
        if let Some(loot) = self.st.loot.as_mut() {
            loot.current_frame = game.frame;
        }
        // Count units created during room population as new this frame.
        self.st.init_mark = self.st.units.len();
        // Monsters linked between frames precede room population. Keep any earlier
        // position recorded by the command that linked the monster.
        self.mark_linked_monsters(crate::egress::frame::link_mark(game));
        prepare(self, game)?;
        let frame = self.st.frame as i32;
        // Missiles see the starting footprints. Leave the walk and Blaze callbacks for
        // the player phase, including when a missile interrupts the pending step.
        let missiles = crate::stall_profile::span("missile timers");
        let has_flights = !self.st.combat.flights.is_empty();
        if has_flights {
            self.import_players(game, false);
        }
        self.dispatch_timers(frame, &[TimerFamily::Missile], Some(game), &mut |st, game, room, effect| {
            tower_chest(st, game.expect("live missile timer"), room, effect);
        });
        if has_flights {
            // Arrival handlers can import again or send packets during the walk.
            self.sync_players_out(game);
            combat::flush_direct(&mut self.st, game);
        }
        drop(missiles);

        let mut arrivals = walkers(self, game)?;
        self.sync_players_in(game);
        let moves = crate::stall_profile::span("move units");
        self.move_units(game, &mut arrivals);
        drop(moves);
        // A retry can start another path. Advance all current paths first.
        arrivals.extend(crate::item::walk::step(&mut self.st, game));
        for request in arrivals {
            arrival(self, game, request);
        }
        let timers = crate::stall_profile::span("unit timers");
        self.sync_players_out(game);
        let ticks = self.dispatch_player_vitals(game, frame);
        self.sync_players_in(game);
        self.dispatch_player_timers_with_objects(frame, game, &ticks, player_objects, rescue);
        self.dispatch_timers_with_recovery(frame, &[TimerFamily::Monster], Some(game), &PlayerTicks::default(), &mut |_, _, _, _| {}, rescue);
        self.deliver_herald();
        // Flush player relocations and vitals (teleport, knockback, skill movement, damage) to
        // `game.clients` before object timers run: object event handlers (`object_effects.rs`)
        // call `sync_players_in` and would otherwise overwrite `unit.pos` with pre-timer coords.
        self.sync_players_out(game);
        // The area's monsters count as linked here, between the egress player links so far and
        // the object family's links.
        drop(timers);
        let monster_links = crate::egress::frame::link_mark(game);
        self.dispatch_timer_families(frame, &[TimerFamily::Object]);
        objects(self, game)?;
        self.dispatch_timer_families(frame, &[TimerFamily::Item]);
        self.tick_loot_replenish(game);
        self.telekinesis_picks(game);
        quest_hooks::flush_quest_item_events(&mut self.st, game);
        combat::flush_direct(&mut self.st, game);
        crate::item::belt_use::sync_buff_vitals(&mut self.st, game);
        self.sync_players_out(game);
        if self.st.map_rooms && !self.st.relocated.is_empty() {
            self.relocate_monsters(game);
        }
        let reveal = crate::stall_profile::span("reveal rooms");
        self.reveal_rooms(game);
        self.link_dirty_units(game);
        drop(reveal);
        // Every client reads the same dirty scores after its room updates.
        self.st.combat.death.drain_arena_kills(&self.st.units, game);
        // Remove adjacent objects before sending nearby area and egress unit updates.
        let application_room_updates = std::mem::replace(&mut game.application_room_updates, true);
        // Snapshot changed player stats so every recipient sees the same changes.
        self.st.combat.frame_changed = game
            .clients
            .iter()
            .enumerate()
            .filter(|(_, client)| !client.changed_stats.is_empty())
            .map(|(index, client)| (index, client.changed_stats.iter().map(|&(stat, _)| stat).collect()))
            .collect();
        // Include the player's own updates when a warp changes rooms.
        game.own_player_parts = self
            .st
            .units
            .iter()
            .filter(|unit| unit.kind == UNIT_PLAYER)
            .filter_map(|unit| unit.client.map(|client| (client, combat::player_parts(&self.st, game, client, unit))))
            .filter(|(_, parts)| *parts != Default::default())
            .collect();
        let update_clients = crate::stall_profile::span("update clients");
        let result = {
            let area = std::cell::RefCell::new(&mut *self);
            crate::egress::frame::update_clients_with_room_change(
                game,
                &mut |game, index| {
                    let mut area = area.borrow_mut();
                    room_updates(&mut area, game, index)?;
                    area.send_unit_updates(game, index, monster_links, &mut *player_init);
                    Ok(())
                },
                &mut |game, index| {
                    let mut area = area.borrow_mut();
                    let first = area.st.units.len();
                    room_change(&mut **area, game, index)?;
                    area.link_room_change_spawns(game, first);
                    Ok(())
                },
            )
        };
        game.application_room_updates = application_room_updates;
        game.own_player_parts.clear();
        drop(update_clients);
        self.st.combat.frame_changed.clear();
        result?;
        crate::egress::frame::process_unit_update_flags(game);
        self.clear_update_data();
        self.st.link_marks.clear();
        self.st.frame_end_units = self.st.units.len();
        self.st.teleported.clear();
        self.st.ai.sounds.clear();
        combat::end_frame(&mut self.st);
        // Remove collision for gold piles that left the ground.
        self.st.settle_room_gold(game);
        if let Some(loot) = self.st.loot.as_mut() {
            loot.clear_update_data();
            loot.end_frame();
        }
        Ok(())
    }

    /// Monsters and restored items share the same room insertion and update order.
    /// Earlier rooms can already have contributed objects to this population pass.
    pub(crate) fn mark_population_units(
        &mut self,
        monsters: &[(u32, usize, u64)],
        items: &[(u32, usize, u64)],
        players: usize,
        marks: &[usize],
    ) {
        let mark = |before: usize| (players, marks.get(before).or(marks.last()).copied().unwrap_or(0));
        if let Some(loot) = self.st.loot.as_mut() {
            for &(guid, before, stamp) in items {
                loot.mark_restored_item(guid, stamp, mark(before));
            }
        }
        for &(guid, before, stamp) in monsters {
            let Some(id) = (0..self.st.units.len()).rev().find(|&id| {
                let unit = &self.st.units[id];
                unit.kind == UNIT_MONSTER && unit.guid == guid
            }) else {
                continue;
            };
            self.st.units[id].room_link = stamp;
            self.st.units[id].update_link = stamp;
            if id >= self.st.init_mark {
                self.st.link_marks.insert(id, mark(before));
            }
        }
    }

    /// Room callbacks can place monsters after some clients have read the update list.
    /// Later clients can still receive the assignment this frame. For earlier clients
    /// the room holds the monster, but clearing the update list expires the assignment.
    fn link_room_change_spawns(&mut self, game: &mut Game, first: usize) {
        for id in first..self.st.units.len() {
            let Some(room) = self.st.units[id].room else { continue };
            if self.st.units[id].kind != UNIT_MONSTER {
                continue;
            }
            self.mark_monster_act(game, room);
            for (index, client) in game.clients.iter().enumerate() {
                if matches!(client.connection_state, STATE_JOINING | STATE_IN_GAME)
                    && client.unit.is_some()
                    && client.room.is_some_and(|own| own == room || client.adjacent_rooms.contains(&room))
                {
                    self.st.units[id].record_room_viewer(index, true);
                }
            }
        }
    }

    /// The first client in a room restarts monster AI. Send each newly visible monster's
    /// initialization packet (0xAC).
    ///
    /// A monster the frame's population created in a room the client holds reaches the client
    /// through the dirty pass (its 0xAC in link order); its placement woke it
    /// ([`Area::add_spawns`]).
    fn reveal_rooms(&mut self, game: &mut Game) {
        for index in 0..game.clients.len() {
            let client = &game.clients[index];
            if !(client.connection_state == STATE_JOINING || client.connection_state == STATE_IN_GAME) {
                continue;
            }
            let Some(room) = client.room else { continue };
            let mut rooms = client.adjacent_rooms.clone();
            if !rooms.contains(&room) {
                rooms.push(room);
            }
            // The dirty pass also handles occupied-room placements from quest timers
            // after the last update. A room reveal here would restart their AI.
            for id in 0..self.st.units.len().min(self.st.init_mark) {
                let unit = &mut self.st.units[id];
                if unit.pending_spawn {
                    continue;
                }
                if unit.followed_across_rooms {
                    let returning = self.st.rules.native_d2r && unit.silent_membership.contains(&index);
                    unit.record_room_viewer(index, unit.room.is_some_and(|r| rooms.contains(&r)));
                    if returning && unit.known_in_room(index) {
                        // A rider can return to an earlier viewer without another assignment.
                        self.st.monster_views.entry(index).or_default().assign(id, unit.guid);
                    }
                    continue;
                }
                if unit.kind != UNIT_MONSTER || unit.revealed.contains(&index) || unit.silent_membership.contains(&index) {
                    continue;
                }
                if !unit.room.is_some_and(|r| rooms.contains(&r)) {
                    continue;
                }
                self.reveal_unit(game, index, id);
            }
            self.reveal_corpses_in_rooms(game, index, &rooms, true);
            if let Some(loot) = self.st.loot.as_mut() {
                for packet in loot.init_packets_with(index, &rooms, |_, _, _| true) {
                    game.clients[index].queue_packet(&packet);
                }
            }
        }
    }

    /// Reveal unknown monsters in room order, then corpses and ground items.
    pub(crate) fn reveal_room(&mut self, game: &mut Game, index: usize, room: u32) {
        for (_, id) in self.st.room_monster_order(room, |unit| !unit.known_in_room(index)) {
            self.reveal_unit(game, index, id);
        }
        self.reveal_corpses(game, index, &[room]);
        self.reveal_room_items(game, index, room);
    }

    /// The count includes the arriving client. On first entry, wake even known monsters in
    /// room-list order before filtering packets. Equal deadlines dispatch in insertion order.
    pub(crate) fn prepare_room_reveal(&mut self, index: usize, room: u32, clients: u32) -> Vec<(u64, usize)> {
        if clients > 1 {
            return self.st.room_monster_order(room, |unit| !unit.known_in_room(index));
        }
        let mut monsters = self.st.room_monster_order(room, |_| true);
        self.with_ctx(|ctx| {
            for &(_, id) in &monsters {
                ctx.reschedule_think(id as UnitId);
            }
        });
        monsters.retain(|&(_, id)| !self.st.units[id].known_in_room(index));
        monsters
    }
}

impl State {
    /// Matching monsters and their room-link stamps, most recently placed first.
    fn room_monster_order(&self, room: u32, include: impl Fn(&Unit) -> bool) -> Vec<(u64, usize)> {
        let mut units: Vec<(u64, usize)> = (0..self.units.len())
            .filter(|&id| {
                let unit = &self.units[id];
                unit.kind == UNIT_MONSTER && unit.room == Some(room) && include(unit)
            })
            .map(|id| (self.units[id].room_link, id))
            .collect();
        units.sort_by(|a, b| b.cmp(a));
        units
    }
}

impl Area {
    /// Room entry already handled AI. Sending an assignment must preserve the timer's FIFO slot.
    pub(crate) fn reveal_monster(&mut self, game: &mut Game, index: usize, id: usize) {
        MonsterOutput { st: &mut self.st }.send_init_unit(game, index, id);
    }

    /// Reveal ground items after the room's units.
    pub(crate) fn reveal_room_items(&mut self, game: &mut Game, index: usize, room: u32) {
        if let Some(loot) = self.st.loot.as_mut() {
            for packet in loot.init_packets(index, &[room]) {
                game.clients[index].queue_packet(&packet);
            }
        }
    }

    /// A room hide walks the live list, including monsters placed since the last update.
    pub(crate) fn clear_order(&self, room: u32) -> Vec<(u64, usize)> {
        self.st.room_monster_order(room, |_| true)
    }

    /// Send a removal (0x0A) for one monster in [`Area::clear_order`].
    pub(crate) fn remove_monster_for(&mut self, game: &mut Game, index: usize, id: usize) {
        let unit = &mut self.st.units[id];
        unit.forget_viewer(index);
        let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_MONSTER as u8, unit_id: unit.guid });
        game.clients[index].queue_packet(&remove.encode());
    }

    /// Remove known units from the client's view. Only a map hide by the last viewer
    /// cancels AI and regeneration timers for the entire room.
    pub(crate) fn clear_room(&mut self, game: &mut Game, index: usize, room: u32, suspend_monsters: bool) {
        self.clear_corpses(game, index, room);
        if let Some(loot) = self.st.loot.as_mut() {
            for packet in loot.clear_room_items(index, room) {
                game.clients[index].queue_packet(&packet);
            }
        }
        for id in 0..self.st.units.len() {
            let unit = &mut self.st.units[id];
            if unit.kind != UNIT_MONSTER || unit.room != Some(room) {
                continue;
            }
            // A full room hide already sent removals in room-link order.
            if unit.room_viewer(index) {
                self.remove_monster_for(game, index, id);
            }
            if suspend_monsters {
                self.with_ctx(|ctx| {
                    ctx.remove_kind(id as UnitId, EVENT_AI_THINK);
                    ctx.remove_kind(id as UnitId, EVENT_STAT_REGEN);
                });
            }
        }
    }

    /// A room change initializes the monster for new viewers without restarting its AI.
    pub(crate) fn update_monster_visibility(&mut self, game: &mut Game, unit: UnitId, old: Option<u32>) {
        let id = unit as usize;
        if let Some(room) = self.st.units[id].room
            && old != Some(room)
        {
            MonsterOutput { st: &mut self.st }.room_client_visibility(game, id, old, room);
        }
    }

    /// Follow each monster's path into its new room. Initialize it for clients gaining visibility
    /// and send 0x0A to clients losing visibility. Room membership includes adjacent clients.
    ///
    /// Flush any room changes still pending after the timers.
    pub(crate) fn relocate_monsters(&mut self, game: &mut Game) {
        self.st.map_rooms = true;
        for (id, old) in std::mem::take(&mut self.st.relocated) {
            self.update_monster_visibility(game, id, old);
        }
        let mut output = MonsterOutput { st: &mut self.st };
        for id in 0..output.st.units.len() {
            output.relocate_path(game, id);
        }
    }
}

impl Ctx<'_> {
    /// A step can change the audience before the next timer or the walk's completion AI.
    fn reveal_movement(&mut self, unit: UnitId) {
        if self.st.map_rooms && let Some(game) = self.game.as_deref_mut() {
            MonsterOutput { st: self.st }.relocate_path(game, unit as usize);
        }
    }

    /// Reveal the caster before the skill can change its states, ownership or life.
    fn reveal_skill_relocation(&mut self, unit: UnitId) {
        let Some(game) = self.game.as_deref_mut() else { return };
        let Some(at) = self.st.relocated.iter().position(|&(id, _)| id == unit) else { return };
        let (_, old) = self.st.relocated.remove(at);
        if let Some(room) = self.st.units[unit as usize].room
            && old != Some(room)
        {
            MonsterOutput { st: self.st }.room_client_visibility(game, unit as usize, old, room);
        }
    }
}

impl MonsterOutput<'_> {
    fn relocate_path(&mut self, game: &mut Game, id: usize) {
        let unit = &mut self.st.units[id];
        let Some(room) = unit.path.dynamic.as_ref().and_then(|path| path.room) else { return };
        if unit.kind != UNIT_MONSTER || unit.room == Some(room as u32) {
            return;
        }
        let old = unit.room.replace(room as u32);
        unit.room_link = crate::unit_guids::next_room_link();
        // Direct messages from earlier callbacks precede the new room's assignment.
        combat::flush_direct(self.st, game);
        self.room_client_visibility(game, id, old, room as u32);
    }

    /// Update visibility for clients gaining or losing sight of the moving monster.
    fn room_client_visibility(&mut self, game: &mut Game, id: usize, old: Option<u32>, room: u32) {
        // Leaving the spawn room severs this monster's link permanently. Its pack keeps
        // the shared sight entry, even when both rooms have the same viewers.
        if let Some(ai) = &mut self.st.units[id].ai {
            ai.vision = None;
        }
        for index in 0..game.clients.len() {
            let client = &game.clients[index];
            let holds = |room: Option<u32>| room.is_some_and(|room| client.room == Some(room) || client.adjacent_rooms.contains(&room));
            let (in_new, in_old) = (holds(Some(room)), holds(old));
            let unit = &mut self.st.units[id];
            if unit.followed_across_rooms {
                // A jump can precede this frame's room sweep.
                unit.record_room_viewer(index, in_old);
            }
            if in_new && !in_old && !unit.room_viewer(index) {
                self.send_init_unit(game, index, id);
            } else if in_old && !in_new && unit.room_viewer(index) {
                unit.forget_viewer(index);
                let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_MONSTER as u8, unit_id: unit.guid });
                game.clients[index].queue_packet(&remove.encode());
            }
        }
        self.st.units[id].followed_across_rooms = false;
        if let Some(path) = self.st.units[id].path.dynamic.as_mut() {
            path.flags &= !crate::path::FLAG_ROOM_CHANGED;
        }
    }
}

impl Area {
    /// Run after idle rooms unload and the previous room deletions have cleared.
    /// The next client update will send removals from this sweep.
    pub(crate) fn free_unused_items(&mut self, frame: u32) {
        if frame as i32 % 1500 == 0 && let Some(loot) = self.st.loot.as_mut() {
            loot.free_unused_items(&mut self.st.map, frame);
        }
    }

    /// Unlink player bodies and save or free ground items in an idle room.
    pub(crate) fn save_inactive_items(&mut self, room: u32, frame: u32) -> usize {
        self.deactivate_corpses(room);
        self.st.loot.as_mut().map_or(0, |loot| loot.save_inactive_items(room, frame))
    }

    /// Restore ground items and relink retained bodies when the room becomes active.
    pub(crate) fn restore_inactive_items(&mut self, room: u32, frame: u32) -> Vec<u32> {
        self.restore_corpses(room);
        let st = &mut self.st;
        st.loot.as_mut().map_or_else(Vec::new, |loot| loot.restore_inactive_items(&mut st.map, room, frame))
    }

    /// Restored items join the room update list before its objects. Existing viewers
    /// receive them in that pass, while a new viewer can still see them on entry.
    pub(crate) fn restore_room_items(&mut self, room: u32, game: &Game) {
        let restored = self.restore_inactive_items(room, game.frame);
        if let Some(loot) = self.st.loot.as_mut() {
            let mark = crate::egress::frame::link_mark(game);
            for guid in restored {
                loot.link_treasure(guid, Some(mark));
            }
        }
    }

    /// Further monster classes (a preset monster of a newly populated room outside the roster).
    pub(crate) fn add_class(&mut self, rules: Rules) {
        self.st.classes.push(rules);
    }

    /// Add `rules` only when neither `st.rules` nor `st.classes` already holds its `class.id`.
    pub(crate) fn add_class_if_missing(&mut self, rules: Rules) {
        if self.st.rules.class.id == rules.class.id || self.st.classes.iter().any(|r| r.class.id == rules.class.id) {
            return;
        }
        self.st.classes.push(rules);
    }

    /// Monster `(guid, room, position)` in unit order.
    pub(crate) fn monster_rooms(&self) -> Vec<(u32, Option<u32>, (i32, i32))> {
        self.st.units.iter().filter(|u| u.kind == UNIT_MONSTER).map(|u| (u.guid, u.room, u.pos)).collect()
    }

    /// First visibility supplies the wake for reveals without a room-entry pass.
    fn reveal_unit(&mut self, game: &mut Game, index: usize, id: usize) {
        let first = self.st.units[id].revealed.is_empty();
        MonsterOutput { st: &mut self.st }.send_init_unit(game, index, id);
        if first {
            self.with_ctx(|ctx| ctx.reschedule_think(id as UnitId));
        }
    }

    fn init_unit_packets(&mut self, game: &Game, index: usize, id: usize) -> Vec<Vec<u8>> {
        MonsterOutput { st: &mut self.st }.init_unit_packets(game, index, id)
    }
}

impl MonsterOutput<'_> {
    /// Send the monster's initialization packets to the client.
    fn send_init_unit(&mut self, game: &mut Game, index: usize, id: usize) {
        for packet in self.init_unit_packets(game, index, id) {
            game.clients[index].queue_packet(&packet);
        }
    }

    /// Build initialization packets and mark the monster as known to the client.
    fn init_unit_packets(&mut self, game: &Game, index: usize, id: usize) -> Vec<Vec<u8>> {
        // A hidden corpse still participates in room membership and sends its
        // mode, but skips the assignment, initial states and queued messages.
        let hidden = combat::summon::check_for_mode_zero_death(self.st, id as UnitId)
            && (0..self.st.rules.states.flags.len() as u32).any(|s| {
                self.st.units[id].state(s) && self.st.rules.states.flag(s, states::flag::HIDE)
            });
        let mut packets = if hidden { Vec::new() } else { self.assignment_packets(game, index, id) };
        packets.extend(self.update_packet(game, index, id));
        let valkyrie = self.st.has_valkyrie_state(id as UnitId);
        let unit = &mut self.st.units[id];
        // These summons show their equipment to every viewer after the initial mode.
        const IRON_GOLEM: i32 = 291;
        const SHADOW_WARRIOR: i32 = 417;
        const SHADOW_MASTER: i32 = 418;
        if (valkyrie || matches!(unit.class_id, IRON_GOLEM | SHADOW_WARRIOR | SHADOW_MASTER))
            && let Some(items) = self.st.combat.summon.equipment.get(&unit.id)
            && let Some(loot) = self.st.loot.as_ref()
        {
            packets.extend(crate::item::body::monster_body_packets(&loot.data.tables, items, unit.class_id, unit.guid));
        }
        unit.silent_membership.retain(|&c| c != index);
        if !unit.revealed.contains(&index) {
            unit.revealed.push(index);
        }
        if !hidden && self.st.rules.native_d2r {
            self.st.monster_views.entry(index).or_default().assign(id, unit.guid);
        }
        packets
    }

    fn assignment_packets(&mut self, game: &Game, index: usize, id: usize) -> Vec<Vec<u8>> {
        const EVIL_HUT: i32 = 528;
        let umods = self.umod_block(id as UnitId);
        let stored_owner = self
            .st
            .combat
            .summon
            .stored_owner
            .get(&(id as UnitId))
            .and_then(|&owner| self.st.units.get(owner as usize))
            .filter(|owner| owner.kind == UNIT_PLAYER)
            .map(|owner| owner.guid);
        let unit = &mut self.st.units[id];
        let class = &pick_rules(&self.st.rules, &self.st.classes, unit.class_id).class;
        let mut packets = vec![msg::add_monster_full(
            unit.guid,
            unit.class_id as u16,
            unit.pos.0 as u16,
            unit.pos.1 as u16,
            unit.hp128(),
            unit.mode,
            &unit.components,
            &class.components.counts,
            umods.as_ref(),
            stored_owner,
            unit.states.monster_properties().map(|list| (list, self.st.rules.states.stats.as_slice())),
        )];
        // Each reveal reseeds the monster before its initial mode update.
        let seed = (unit.pos.0 as u16).wrapping_add(unit.pos.1 as u16);
        unit.set(combat::cstat::PIERCE_IDX, i32::from(seed));
        let unit = &self.st.units[id];
        // The hut's AI can still have -1 here, before choosing a class on its first target.
        if unit.class_id == EVIL_HUT && let Some(ai) = &unit.ai {
            packets.push(ServerMessage::MinionSpawn(s2c::MinionSpawn {
                unit_id: unit.guid,
                monstats: ai.ai.generic_spawner as u16,
            }).encode());
        }
        if class.id == unit.class_id && class.send_skills != 0 {
            for (slot, &skill) in class.skills.iter().enumerate() {
                if class.send_skills & (1 << slot) == 0 {
                    continue;
                }
                let Some((level, bonus_level)) = combat::monster_skill_levels(self.st, unit, skill) else { continue };
                packets.push(ServerMessage::ItemOskill(s2c::ItemOskill {
                    unit_type: UNIT_MONSTER as u8,
                    remove: 0,
                    unit_id: unit.guid,
                    skill: skill as u16,
                    level,
                    bonus_level,
                    pad_0b: 0,
                }).encode());
            }
        }
        self.sync_alignment_state(id);
        let unit = &self.st.units[id];
        packets.push(states::list_packet(UNIT_MONSTER as u8, unit.guid, &unit.states, &self.st.rules.states));
        packets.extend(self.st.drain_queue(game, index, unit));
        packets
    }

    /// Attach alignment state 105 on first send. Stat 172 encodes hostile as 0, neutral as 1 and
    /// friendly as 2, reversing the two nonzero runtime values. For zero, send the state without a
    /// stat.
    fn sync_alignment_state(&mut self, id: usize) {
        const STATE_ALIGNMENT: u32 = 105;
        const STAT_ALIGNMENT: u32 = 172;
        let value = match quest_hooks::alignment(self.st, id as UnitId) {
            1 => 2,
            2 => 1,
            _ => 0,
        };
        let st = &mut *self.st;
        let unit = &mut st.units[id];
        if !unit.spawn_alignment
            && !unit.states.get(STATE_ALIGNMENT)
            && !st.combat.summon.alignment.contains_key(&unit.id)
            && !st.combat.pal.alignment.contains_key(&unit.id)
        {
            return;
        }
        match unit.states.by_state(STATE_ALIGNMENT) {
            Some(at) => unit.states.lists[at].set_stat(STAT_ALIGNMENT, value, 0),
            None => {
                let mut list = states::StatList::new(0, 0, unit.kind, unit.guid);
                list.state = STATE_ALIGNMENT;
                list.set_stat(STAT_ALIGNMENT, value, 0);
                unit.states.attach(list);
            }
        }
        // Alignment stays dirty until the creation update clears. A new monster's full
        // state list already covers the change when the room dispatches its assignment.
        if id >= st.frame_end_units {
            unit.states.set(&st.rules.states, STATE_ALIGNMENT, true);
        } else {
            unit.states.set_from_creation(&st.rules.states, STATE_ALIGNMENT);
        }
    }

    /// Build the monster's 0xAC modifier block with type, boss index and name seed.
    fn umod_block(&self, id: UnitId) -> Option<msg::UmodBlock> {
        let umods = self.st.combat.summon.umods.get(&id).filter(|l| l.first().is_some_and(|&u| u != 0));
        // A non-hireling with no modifiers writes only the zero bit.
        let merc = self.st.combat.merc.mercs.contains(&id);
        if umods.is_none() && !merc {
            return None;
        }
        let guid = self.st.units[id as usize].guid;
        // Check whether the player recorded as AI owner holds this GUID as a hireling.
        let hireling_owner = self.st.units[id as usize]
            .ai
            .as_ref()
            .filter(|ai| ai.ai.owner_ex_guid != super::ai::NO_OWNER && ai.ai.owner_ex_type == UNIT_PLAYER)
            .and_then(|ai| {
                let owner_guid = ai.ai.owner_ex_guid;
                self.st
                    .units
                    .iter()
                    .find(|u| u.kind == UNIT_PLAYER && u.guid == owner_guid && !self.st.combat.summon.freed.contains(&u.id))
            })
            .filter(|owner| self.st.combat.summon.owners_pet_type(owner.id, guid) == 7)
            .map(|owner| owner.guid);
        Some(msg::UmodBlock {
            monster_type: self.st.combat.summon.mon_type.get(&id).copied().unwrap_or(0),
            boss_no: self.st.combat.monskill.boss_no.get(&id).copied().unwrap_or(-1),
            umods: umods.cloned().unwrap_or_default(),
            name_seed: self.st.combat.monskill.name_seed.get(&id).copied().unwrap_or(0),
            merc,
            hireling_owner,
        })
    }
}

impl Area {
    /// Reserve the vendor's first room link during the command. The final stock and
    /// trading partners are only known after all commands for this frame.
    pub(crate) fn link_shop_inventory(&mut self, game: &Game, guid: u32) {
        let Some(id) = self.with_ctx(|ctx| ctx.find_monster(guid)) else { return };
        if self.st.link_monster_for_update(game, id) {
            self.st.shop_updates.entry(guid).or_default();
        }
    }

    pub(crate) fn stage_shop_inventory(&mut self, guid: u32, client: usize, packets: Vec<Vec<u8>>) {
        if let Some(traders) = self.st.shop_updates.get_mut(&guid) {
            traders.insert(client, packets);
        }
    }

    /// Creation, flags, queued messages and state or overlay changes can link the monster for
    /// updates.
    fn monster_linked(&self, id: usize) -> bool {
        let unit = &self.st.units[id];
        id >= self.st.init_mark
            || unit.pending_spawn
            || unit.followed_across_rooms
            || unit.do_update
            // A skill can relocate on a later animation frame, after its cast update cleared.
            || self.st.teleported.contains(&unit.id)
            || unit.upgrade_life
            || unit.hover_changed
            || self.st.shop_updates.contains_key(&unit.guid)
            || !unit.queue.is_empty()
            || unit.states.has_changes()
            || self.st.ai.sounds.contains_key(&unit.id)
            // Taking equipment off a hireling can leave only an inventory update.
            || (super::monstats::merc_type(unit.class_id) != 0
                && self.st.loot.as_ref().is_some_and(|loot| loot.pending_hireling_inventory(unit.guid).is_some()))
            || self.st.combat.overlays.contains_key(&unit.id)
    }

    fn mark_linked_monsters(&mut self, mark: (usize, usize)) {
        for id in 0..self.st.units.len() {
            if self.st.units[id].kind == UNIT_MONSTER && self.monster_linked(id) {
                self.st.link_marks.entry(id).or_insert(mark);
            }
        }
    }

    fn mark_monster_act(&self, game: &mut Game, room: u32) {
        let act = self.st.ai.rooms.get(&room)
            .map(|r| combat::death_tail::act_of_level(r.level) as u8)
            .or_else(|| crate::egress::frame::room_act(game, room));
        crate::egress::frame::mark_act(game, act);
    }

    /// Mark acts with pending monster updates and link changed players to the egress update list.
    fn link_dirty_units(&mut self, game: &mut Game) {
        for id in 0..self.st.units.len() {
            let unit = &self.st.units[id];
            let Some(room) = unit.room else { continue };
            if unit.kind == UNIT_MONSTER && self.monster_linked(id) {
                self.mark_monster_act(game, room);
            } else if unit.kind == UNIT_PLAYER && let Some(client) = unit.client {
                if combat::player_linked(&self.st, unit) {
                    crate::egress::frame::link_unit(game, client);
                }
                let player = unit.id;
                combat::resolve_player_sound(&mut self.st, game, player, client);
            }
        }
        // A body can remain in another act after its owner returns to town.
        let placed = self.st.combat.corpses.iter().filter(|c| c.update_link != 0).filter_map(|c| c.room);
        let items = self.st.loot.iter().flat_map(|loot| {
            let ground = loot.items.iter()
                .filter(|g| g.item.mode == crate::item::generate::mode::GROUND)
                .filter_map(|g| g.room);
            let bodies = loot.corpses.iter().filter(|b| b.inventory.refresh).filter_map(|b| b.room);
            ground.chain(bodies)
        });
        for room in placed.chain(items) {
            let act = self
                .st
                .ai
                .rooms
                .get(&room)
                .map(|r| combat::death_tail::act_of_level(r.level) as u8)
                .or_else(|| (!self.st.map.room_acts.is_empty()).then(|| self.st.map.room_act(room as usize)))
                .or_else(|| crate::egress::frame::room_act(game, room));
            crate::egress::frame::mark_act(game, act);
        }
        if let Some(loot) = self.st.loot.as_ref() {
            for inv in &loot.inventories {
                if !inv.updates.is_empty()
                    || !inv.direct.is_empty()
                    || inv.refresh
                    || inv.sound.is_some()
                {
                    if let Some(client) = game.clients.get(inv.client) {
                        let act = client.act.or(client.level_act);
                        crate::egress::frame::mark_act(game, act);
                    }
                }
            }
            for h in &loot.hirelings {
                if !h.inventory.updates.is_empty()
                    && let Some(client) = game.clients.get(h.owner_client)
                {
                    let act = client.act.or(client.level_act);
                    crate::egress::frame::mark_act(game, act);
                }
            }
        }
    }

    /// Visit marked acts in nearby room order and process each room's newest links first. Insert
    /// monsters at their egress link marks and fresh treasure in the room where it landed.
    fn send_unit_updates(&mut self, game: &mut Game, index: usize, monster_links: (usize, usize), player_init: &mut PlayerInit<'_>) {
        use crate::egress::frame;
        #[derive(Clone, Copy)]
        enum Update {
            Player(frame::RoomLink),
            Monster(usize),
            Corpse(usize),
            Treasure(usize),
        }
        let client: &Client = &game.clients[index];
        if client.unit.is_none() {
            return;
        }
        let Some(own_room) = client.room else { return };
        let player_guid = client.guid;
        let rooms = if client.adjacent_rooms.is_empty() { vec![own_room] } else { client.adjacent_rooms.clone() };
        let mut held = rooms.clone();
        if !held.contains(&own_room) {
            held.push(own_room);
        }
        // Send queued room deletions as 0x0A.
        if let Some(loot) = self.st.loot.as_mut() {
            for packet in loot.remove_packets(&held) {
                game.clients[index].queue_packet(&packet);
            }
        }
        if !frame::act_send_marker(game, index) {
            return;
        }
        let mut treasure = Vec::new();
        if let Some(loot) = self.st.loot.as_mut() {
            let packets = loot.init_packets_with(index, &held, |room, at, link| {
                if !rooms.contains(&room) {
                    return false;
                }
                treasure.push((room, at, link));
                true
            });
            for packet in packets {
                game.clients[index].queue_packet(&packet);
            }
        }
        // A pickup can change a ground item's position. Build the owner's packets
        // at the player link so earlier room updates still see the drop position.
        let mut inventory_owner = Some(player_guid);
        let control = self.st.units.iter().find(|u| u.client == Some(index)).map(|u| u.id);
        for room in rooms {
            if let Some(loot) = self.st.loot.as_ref() {
                for body in loot.corpses.iter().filter(|b| b.inventory.refresh && b.room == Some(room)) {
                    if self.st.combat.corpses.iter().any(|c| c.guid == body.guid && c.was_visible_to(index)) {
                        for packet in body.update_packets(&loot.data.tables) {
                            game.clients[index].queue_packet(&packet);
                        }
                    }
                }
            }
            let mut links = frame::room_links(game, room);
            // A player first linked during combat joins the monsters in that link interval.
            // Take the whole egress link so its recipient checks and packet order stay intact.
            let mut updates = Vec::new();
            for (id, unit) in self.st.units.iter().enumerate() {
                if unit.room != Some(room) {
                    continue;
                }
                let update = match unit.kind {
                    UNIT_MONSTER if self.monster_linked(id) => Update::Monster(id),
                    UNIT_PLAYER if unit.update_link != 0 => {
                        let Some(at) = links.iter().position(|&link| {
                            matches!(link, frame::RoomLink::Player { client, .. } if unit.client == Some(client))
                        }) else { continue };
                        Update::Player(links.remove(at))
                    }
                    _ => continue,
                };
                let mark = self.st.link_marks.get(&id).copied().unwrap_or(monster_links);
                updates.push(((mark, unit.update_link, id), update));
            }
            for (at, corpse) in self.st.combat.corpses.iter().enumerate() {
                if corpse.room == Some(room) && corpse.update_link != 0 {
                    // A join can place a body before the next frame populates the room.
                    let mark = corpse.placement_mark.unwrap_or(monster_links);
                    updates.push(((mark, corpse.update_link, at), Update::Corpse(at)));
                }
            }
            for &(drop_room, at, link) in &treasure {
                if drop_room == room {
                    updates.push(((link.mark.unwrap_or(monster_links), link.stamp, at), Update::Treasure(at)));
                }
            }
            // Unstamped monsters keep their reverse slot order after the stamped units.
            updates.sort_by_key(|&(key, _)| std::cmp::Reverse(key));
            let mut pending = updates.into_iter().peekable();
            // The final interval holds updates older than every remaining egress link.
            for link in links.into_iter().map(Some).chain([None]) {
                while let Some(&((mark, _, _), update)) = pending.peek() {
                    if link.is_some_and(|link| !link.before(mark)) {
                        break;
                    }
                    pending.next();
                    match update {
                        Update::Player(player) => self.dispatch_egress_link(game, index, player, player_init, &mut inventory_owner),
                        Update::Corpse(at) => self.send_corpse_update(game, index, at),
                        Update::Treasure(at) => {
                            let loot = self.st.loot.as_mut().expect("linked treasure");
                            for packet in loot.item_init_packets(at, index) {
                                game.clients[index].queue_packet(&packet);
                            }
                        }
                        Update::Monster(id) => {
                            for packet in self.monster_update(game, index, id, control) {
                                game.clients[index].queue_packet(&packet);
                            }
                        }
                    }
                }
                if let Some(link) = link {
                    self.dispatch_egress_link(game, index, link, player_init, &mut inventory_owner);
                }
            }
        }
        // The controlled unit can be outside the rooms the client still holds.
        if let (Some(guid), Some(loot)) = (inventory_owner, self.st.loot.as_mut()) {
            let inventory = loot.player_update(index, guid);
            for packet in inventory.items.into_iter().chain(inventory.sound) {
                game.clients[index].queue_packet(&packet);
            }
        }
        if let Some(loot) = self.st.loot.as_mut() {
            // Items this client was due but the serializer cannot write yet.
            if let Some(unit) = control {
                let frame = game.frame;
                for (_, what) in loot.unported.drain(..) {
                    self.st.events.push(Event::Unported { frame, unit, what });
                }
            }
        }
    }

    /// Combine player mode changes with egress updates. Initialize another client's new player first
    /// and skip the duplicate inventory update.
    fn dispatch_egress_link(
        &mut self, game: &mut Game, recipient: usize, link: crate::egress::frame::RoomLink,
        player_init: &mut PlayerInit<'_>, inventory_owner: &mut Option<u32>,
    ) {
        let mut parts = match link {
            crate::egress::frame::RoomLink::Player { client, .. } => self
                .st
                .units
                .iter()
                .find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))
                .map(|unit| combat::player_parts(&self.st, game, recipient, unit))
                .unwrap_or_default(),
            _ => Default::default(),
        };
        if let crate::egress::frame::RoomLink::Player { client, .. } = link {
            if client == recipient {
                if let (Some(guid), Some(loot)) = (inventory_owner.take(), self.st.loot.as_mut()) {
                    let inventory = loot.player_update(recipient, guid);
                    // Combat and inventory can request the same pair of refresh packets.
                    if !inventory.items.is_empty() {
                        parts.items = inventory.items;
                    }
                    parts.sound.extend(inventory.sound);
                }
            } else if game.clients[client].new_unit {
                for packet in player_init(self, game, client, recipient) {
                    game.clients[recipient].queue_packet(&packet);
                }
                parts.items.clear();
            }
        }
        crate::egress::frame::dispatch_room_link(game, recipient, link, &parts);
    }

    /// Initialize new monsters first. Send mode, queued messages, hover text, inventory, sound and health
    /// before state changes and overlays. Skip duplicate states for new units and suppress staged
    /// 0xAB on a life update.
    fn monster_update(&mut self, game: &Game, index: usize, id: usize, control: Option<UnitId>) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        let is_new = (id >= self.st.init_mark || self.st.units[id].pending_spawn) && control != Some(id as UnitId);
        if is_new && !self.st.units[id].revealed.contains(&index) {
            packets.extend(self.init_unit_packets(game, index, id));
        }
        let unit = &self.st.units[id];
        // Send the warp packet before other monster updates.
        if self.st.teleported.contains(&(id as UnitId)) {
            let mut packet = vec![0x15, UNIT_MONSTER as u8];
            packet.extend_from_slice(&unit.guid.to_le_bytes());
            packet.extend_from_slice(&(unit.pos.0 as u16).to_le_bytes());
            packet.extend_from_slice(&(unit.pos.1 as u16).to_le_bytes());
            packet.push(1);
            packets.push(packet);
        }
        if unit.do_update {
            packets.extend(MonsterOutput { st: &mut self.st }.update_packet(game, index, id));
        }
        let unit = &self.st.units[id];
        packets.extend(self.st.drain_queue(game, index, unit));
        if unit.hover_changed {
            // Clear expired overhead text with 0x76.
            let mut packet = vec![0x76, UNIT_MONSTER as u8];
            packet.extend_from_slice(&unit.guid.to_le_bytes());
            packets.push(packet);
        }
        if let Some(traders) = self.st.shop_updates.get_mut(&unit.guid)
            && let Some(stock) = traders.remove(&index)
        {
            packets.extend(stock);
        }
        // Only the controlling player receives hireling inventory updates.
        if let Some(loot) = self.st.loot.as_ref() {
            packets.extend(loot.hireling_packets(unit.guid, index));
        }
        // Send sound before life changes.
        packets.extend(ai_view::sound_packet(&self.st, unit, control));
        let mut sent_hp = None;
        if unit.upgrade_life {
            let hp128 = unit.hp128();
            packets.push(msg::npc_health_update(unit.guid, unit.last_hit_class, hp128, self.st.has_lightning_burst(unit.id)));
            sent_hp = Some(hp128);
        }
        // Skip states already sent during initialization.
        if !is_new && unit.states.has_changes() {
            packets.extend(states::delta_packets(UNIT_MONSTER as u8, unit.guid, &unit.states, &self.st.rules.states));
        }
        // Send the pending overlay.
        if let Some(&overlay) = self.st.combat.overlays.get(&unit.id) {
            packets.push(combat::overlay_packet(UNIT_MONSTER as u8, unit.guid, overlay));
        }
        // Send pending enchantments after the overlay.
        if unit.send_enchants {
            packets.push(self.npc_enchants_packet(id));
        }
        if let Some(hp128) = sent_hp {
            self.st.units[id].set(stat::LAST_SENT_HP_PCT, i32::from(hp128));
        }
        packets
    }

    /// Clear per-frame unit updates.
    pub(crate) fn clear_update_data(&mut self) {
        for corpse in &mut self.st.combat.corpses {
            corpse.finish_updates();
        }
        // Only linked units clear their update flags. A promoted monster retains its summoner flag
        // until the next link sends 0x57.
        let linked: Vec<bool> = (0..self.st.units.len()).map(|id| self.monster_linked(id)).collect();
        self.st.shop_updates.clear();
        for (unit, linked) in self.st.units.iter_mut().zip(linked) {
            // A hireling loaded dead has no room update to consume its initial
            // experience message or alignment change until it is placed.
            if unit.room.is_none() && unit.path.dynamic.is_none() && self.st.combat.summon.merc_dying.contains(&unit.id) {
                continue;
            }
            // RELOAD marks newly equipped monster items. All viewers in the equip
            // frame see the same flags before the inventory update is cleared.
            if linked && unit.kind == UNIT_MONSTER && unit.room.is_some()
                && let Some(items) = self.st.combat.summon.equipment.get_mut(&unit.id)
            {
                for item in items {
                    if item.flags & crate::item::generate::flag::RELOAD != 0 {
                        item.flags &= !crate::item::pickup::END_OF_UPDATE_CLEARED_FLAGS;
                    }
                }
            }
            // Clear transient update data.
            unit.update_link = 0;
            unit.pending_spawn = false;
            if unit.followed_across_rooms {
                unit.followed_across_rooms = false;
                if let Some(path) = unit.path.dynamic.as_mut() {
                    path.flags &= !crate::path::FLAG_ROOM_CHANGED;
                }
            }
            unit.do_update = false;
            unit.upgrade_life = false;
            unit.queue.clear();
            unit.states.clear_changes();
            unit.hover_changed = false;
            if linked || unit.kind != UNIT_MONSTER {
                unit.send_enchants = false;
            }
        }
    }

    /// Pack the name seed, first three modifiers and champion flag into the 14-byte enchantment
    /// update.
    fn npc_enchants_packet(&self, id: usize) -> Vec<u8> {
        let unit = &self.st.units[id];
        let umods = self.st.combat.summon.umods.get(&unit.id);
        let m = |k: usize| u16::from(umods.and_then(|l| l.get(k).copied()).unwrap_or(0));
        let name_seed = self.st.combat.monskill.name_seed.get(&unit.id).copied().unwrap_or(0);
        let champion = self.st.combat.summon.mon_type.get(&unit.id).is_some_and(|t| t & combat::summon::montype::CHAMPION != 0);
        let mut packet = vec![0x57];
        packet.extend_from_slice(&unit.guid.to_le_bytes());
        packet.push(1);
        packet.extend_from_slice(&name_seed.to_le_bytes());
        packet.extend_from_slice(&((m(1) << 8) | m(0)).to_le_bytes());
        packet.extend_from_slice(&m(2).to_le_bytes());
        packet.extend_from_slice(&u16::from(champion).to_le_bytes());
        packet
    }
}

impl State {
    /// Cast delivery uses the control unit's neighborhood, which can move before
    /// the client finishes revealing new rooms and hiding the old ones.
    fn cast_rooms<'a>(&'a self, control: &Unit, client: &'a Client) -> Option<std::borrow::Cow<'a, [u32]>> {
        use std::borrow::Cow;

        let room = control.room?;
        if let Some(live) = self.ai.rooms.get(&room) {
            return Some(Cow::Borrowed(&live.near));
        }
        // Areas without live room metadata supply adjacency on the client.
        let mut rooms = Cow::Borrowed(client.adjacent_rooms.as_slice());
        if !rooms.contains(&room) {
            rooms.to_mut().push(room);
        }
        Some(rooms)
    }

    /// Resolve 0x99 targets in the controlling unit's room and adjacent rooms. Require attack
    /// permission for 0xAB.
    fn drain_queue(&self, game: &Game, client: usize, unit: &Unit) -> Vec<Vec<u8>> {
        self.drain_unit_queue(game, client, Some(unit), unit.guid, &unit.queue)
    }

    fn drain_unit_queue(&self, game: &Game, client: usize, unit: Option<&Unit>, guid: u32, queue: &[QueuedMsg]) -> Vec<Vec<u8>> {
        if queue.is_empty() {
            return Vec::new();
        }
        let control = self.units.iter().find(|u| u.client == Some(client));
        let rooms = control.and_then(|c| self.cast_rooms(c, &game.clients[client]));
        let caster_room = unit
            .and_then(|u| u.room)
            .or_else(|| self.combat.corpses.iter().find(|c| c.guid == guid).and_then(|c| c.room));
        let find = |kind, guid| self.queued_cast_target(game, caster_room, kind, guid);
        // Player bodies have no live target. Pets use the same owner and hostility checks as combat.
        let attackable = unit.zip(control).is_some_and(|(target, viewer)| {
            queue.iter().any(|msg| matches!(msg, QueuedMsg::Health { .. })) && self.check_if_can_attack(viewer.id, target.id)
        });
        let view = DrainView {
            unit_type: unit.map_or(UNIT_PLAYER, |u| u.kind) as u8,
            guid,
            upgrade_life: unit.is_some_and(|u| u.upgrade_life),
            attackable,
            find: &find,
            rooms: rooms.as_deref(),
        };
        unit_queue::drain(queue, &view)
    }
}

impl MonsterOutput<'_> {
    fn sees_room(client: &Client, unit: &Unit, room: u32) -> bool {
        unit.room == Some(room) || client.room == Some(room) || client.adjacent_rooms.contains(&room)
    }

    /// Send a cast for a sequence or active skill. Otherwise use the current mode's message.
    fn update_packet(&mut self, game: &Game, client: usize, id: usize) -> Option<Vec<u8>> {
        let unit = &self.st.units[id];
        // A self-target steers the animation but is never a unit target in its update.
        let target = unit.target.filter(|&t| t != unit.id).and_then(|t| self.st.units.get(t as usize));
        let skill = self.st.combat.current_skill.get(&unit.id).copied();
        if unit.mode != combat::mon_skill::MODE_SEQUENCE && skill.is_none() {
            let update = msg::send_update_to_client(&self.view(unit, target, &game.clients[client]))?;
            if update.neutral {
                let next = unit.stat(combat::cstat::PIERCE_IDX).wrapping_add(1);
                self.st.units[id].set(combat::cstat::PIERCE_IDX, next);
            }
            return Some(update.packet);
        }
        let skill = skill?;
        // A mode without a visible target uses the caster's point. If the client still
        // sees the target but its control unit has moved away, use the target's point.
        let recipient = &game.clients[client];
        let takes_target = msg::MODE_UPDATE_FIELDS.get(unit.mode as usize).is_some_and(|f| f[0] != 0);
        let target = target.filter(|t| takes_target && t.room.is_some_and(|r| Self::sees_room(recipient, unit, r)));
        let adjacent = target.and_then(|t| t.room).is_some_and(|room| {
            self.st.units.iter().find(|u| u.client == Some(client))
                .and_then(|control| self.st.cast_rooms(control, recipient))
                .is_some_and(|rooms| rooms.contains(&room))
        });
        // Include skill level bonuses.
        let level = if combat::mon_skill::has_skill(self.st, unit.id, skill) { combat::skill_level(self.st, unit, skill) } else { 0 };
        let packet = match target {
            Some(t) if adjacent => CastPacket::OnUnit {
                queued: false,
                unit_type: UNIT_MONSTER as u8,
                unit_id: unit.guid,
                skill: skill as u16,
                level: level as u8,
                target_type: t.kind as u8,
                target_id: t.guid,
                item_effect: 0,
            },
            other => {
                let (x, y) = other.unwrap_or(unit).cast_sp1(game);
                CastPacket::AtPoint {
                    queued: false,
                    unit_type: UNIT_MONSTER as u8,
                    unit_id: unit.guid,
                    skill: u32::from(skill as u16),
                    level: level as u8,
                    x,
                    y,
                    item_effect: 0,
                }
            }
        };
        Some(packet.encode())
    }

    fn view(&self, unit: &Unit, target: Option<&Unit>, client: &Client) -> MonsterView {
        let target = target
            .map(|t| (t.kind as u8, t.guid, t.room))
            .or_else(|| {
                let t = unit.path.dynamic.as_ref()?.target_unit.filter(|t| t.kind == UnitKind::Object)?;
                let object = self.st.path_object(t.id)?;
                Some((crate::world::portal::UNIT_OBJECT, object.guid, object.room))
            })
            // During reveal the recipient already holds this monster's room, even before
            // the room transition publishes the new adjacency list.
            .filter(|(_, _, room)| room.is_some_and(|r| Self::sees_room(client, unit, r)))
            .map(|(kind, guid, _)| (kind, guid));
        let (last_point, path_type, distance, max_distance, step) = match &unit.path.dynamic {
            Some(path) => {
                let last = if path.points > 0 { path.path_points[path.points as usize - 1] } else { [0, 0] };
                ((last[0], last[1]), path.path_type as u8, path.dist, path.dist_max, path.step_num.wrapping_add(1))
            }
            None => ((0, 0), 0, 0, 0, 0),
        };
        MonsterView {
            guid: unit.guid,
            mode: unit.mode,
            x: unit.pos.0 as u16,
            y: unit.pos.1 as u16,
            target,
            last_point,
            path_type,
            velocity_percent: unit.stat(stat::VELOCITYPERCENT),
            distance,
            max_distance,
            step,
            direction: unit.direction,
            hp128: unit.hp128(),
            last_hit_class: unit.last_hit_class,
            mon_type_0x100: self.st.has_lightning_burst(unit.id),
        }
    }
}

impl Area {
    /// Advance paths that are not driven by recurring timers.
    fn move_units(&mut self, game: &mut Game, arrivals: &mut Vec<WalkRequest>) {
        for id in 0..self.st.units.len() {
            let unit = &self.st.units[id];
            let prev_act = self.st.map.active_act;
            let unit_act = if !self.st.map.room_acts.is_empty() {
                unit.room.map(|r| self.st.map.room_act(r as usize))
            } else {
                prev_act
            };
            if unit.kind == UNIT_PLAYER && unit.mode == combat::pmode::KNOCKBACK {
                self.st.map.active_act = unit_act;
                // Landing links the idle update before later state changes in this frame.
                if let Some(request) = self.with_game_ctx(Some(game), |ctx| ctx.player_knockback_step(id as UnitId)) {
                    arrivals.push(request);
                }
                // A retry reads positions from the clients before the usual vitals
                // update. Publish the displacement now, including its last step.
                let player = &self.st.units[id];
                if let Some(client) = player.client
                    && let Some(vitals) = game.clients[client].unit.as_mut()
                {
                    vitals.position = (player.pos.0 as u32, player.pos.1 as u32);
                }
                self.st.map.active_act = prev_act;
                continue;
            }
            if unit.kind == UNIT_PLAYER && self.st.combat.barb.moving.contains(&(id as UnitId)) {
                // Leap paths advance only on sequence events.
                if unit.path.dynamic.as_deref().is_some_and(|path| path.path_type == 9) {
                    continue;
                }
                self.st.map.active_act = unit_act;
                self.with_ctx(|ctx| ctx.whirlwind_move_step(id as UnitId));
                self.st.map.active_act = prev_act;
                continue;
            }
            if unit.kind != UNIT_MONSTER || !matches!(unit.mode, mode::WALK | mode::RUN) || unit.path.walk_timer {
                continue;
            }
            self.st.map.active_act = unit_act;
            self.with_ctx(|ctx| ctx.walk_step(id as UnitId));
            self.st.map.active_act = prev_act;
        }
    }
}

/// A room stays occupied while a client sees it directly or through adjacency.
fn room_has_clients(game: &Game, room: u32) -> bool {
    game.clients.iter().any(|client| client.room == Some(room) || client.adjacent_rooms.contains(&room))
}

/// Finish equipment and AI with timer access. Classic difficulty scaling
/// can already have replaced the unit's level by this point.
pub(crate) struct NewMonster {
    id: UnitId,
    level: i32,
    origin: Option<CreationLevel>,
    colossal_restore: bool,
}

/// Initialize the spawn count, appearance and stats before attaching the monster path.
fn push_monster(st: &mut State, spawn: &SpawnSpec, player_count: usize) -> NewMonster {
    push_monster_with_region(st, spawn, player_count, true, None)
}

/// Population handoffs have already counted their monsters. Only a fresh live spawn
/// contributes a new entry to the creation level, including on quest levels.
fn push_live_monster(st: &mut State, spawn: &SpawnSpec, flags: u16) -> NewMonster {
    let player_count = st.monster_player_count();
    let monster = push_monster(st, spawn, player_count);
    let level = room_level(st, spawn.room).or_else(|| st.quests.as_ref()?.room_levels.get(&spawn.room).copied());
    let unit = &mut st.units[monster.id as usize];
    unit.level = level;
    unit.summoner |= flags & 8 != 0;
    if !unit.summoner
        && let (Some(level), Some(quests)) = (level, st.quests.as_mut())
    {
        quests.shift_spawn(level, 1);
    }
    monster
}

/// Hirelings load without a room. Level zero has no monster region, so every appearance slot draws
/// from the unit seed.
pub(crate) fn push_monster_without_room(st: &mut State, spawn: &SpawnSpec) -> NewMonster {
    let player_count = st.monster_player_count();
    push_monster_with_region(st, spawn, player_count, false, None)
}

/// The level of a live room, when the area knows it.
fn room_level(st: &State, room: u32) -> Option<i32> {
    st.ai.rooms.get(&room).map(|live| live.level)
}

/// Select the monster region for the level or use the supplied fallback.
fn level_region<'a>(
    regions: &'a mut std::collections::BTreeMap<i32, MonsterRegion>,
    fallback: &'a mut MonsterRegion,
    level: Option<i32>,
) -> &'a mut MonsterRegion {
    match level.and_then(|level| regions.get_mut(&level)) {
        Some(region) => region,
        None => fallback,
    }
}

/// The classes of `level`'s monster region (the area's region when it holds none for it).
pub(crate) fn region_classes(st: &State, level: i32) -> Vec<i32> {
    st.level_regions.get(&level).unwrap_or(&st.region).fields.iter().map(|f| i32::from(f.class_id)).collect()
}

/// A new monster class rolls its appearance before life, including on an existing unit.
fn init_monster_appearance(unit: &mut Unit, rules: &Rules, region: Option<&mut MonsterRegion>) {
    let row = &rules.class.components;
    let class = rules.class.id;
    let field = region.and_then(|r| r.initialize_spawn_count(class, row, &mut unit.seed));
    unit.components = components::roll_component_appearance(field.as_ref(), row, class, &mut unit.seed);
}

fn push_monster_with_region(
    st: &mut State,
    spawn: &SpawnSpec,
    player_count: usize,
    in_room: bool,
    restored: Option<&inactive::InactiveMonster>,
) -> NewMonster {
    let id = st.units.len() as UnitId;
    let rules = pick_rules(&st.rules, &st.classes, spawn.class.unwrap_or(st.rules.class.id));
    let mut unit = blank_unit(id, UNIT_MONSTER, spawn.guid, rules.class.id, Seed::from_words(spawn.seed.0, spawn.seed.1));
    unit.states.bind(&rules.states);
    unit.pos = (spawn.x, spawn.y);
    unit.room = Some(spawn.room);
    unit.summoner = in_room && rules.class.flag(flag::NEVER_COUNT);
    unit.room_link = crate::unit_guids::next_room_link();
    unit.update_link = unit.room_link;
    // Initialize the spawn count and roll appearance before life. Both use the spawn room's level.
    let act = st.map.room_act(spawn.room as usize);
    let level = spawn.creation_level.map(|origin| origin.id).or_else(|| room_level(st, spawn.room));
    let region = level_region(&mut st.level_regions, &mut st.region, level);
    init_monster_appearance(&mut unit, rules, in_room.then_some(region));
    let area_level = expansion_area_level(st, rules, level);
    unit.terror = match restored {
        Some(record) => record.terror,
        None if in_room => {
            let origin = level.or_else(|| st.quests.as_ref()?.room_levels.get(&spawn.room).copied());
            terror_stats(st, rules, origin, player_count)
        }
        None => None,
    };
    let level = init_stats(rules, &mut unit, player_count, area_level);
    unit.mode = mode::NEUTRAL;
    unit.anim = init_monster_anim(rules, &unit, mode::NEUTRAL);
    unit.ai = Some(AiMonster {
        id,
        class_id: rules.class.id,
        mode: mode::NEUTRAL,
        act,
        seed: unit.seed.clone(),
        ai: AiGeneral::default(),
        stats: rules.ai.clone(),
        vision: if in_room { st.ai.vision_at(spawn.room, spawn.x, spawn.y) } else { None },
        flags: 0,
    });
    st.units.push(unit);
    combat::mon_skill::init_skills(st, id);
    let colossal_restore = restored.is_some_and(inactive::InactiveMonster::is_colossal_participant);
    NewMonster { id, level, origin: spawn.creation_level, colossal_restore }
}

/// Allocate the monster path and mark its collision.
fn attach_monster_path(st: &mut State, i: usize) {
    let (x, y) = st.units[i].pos;
    let hint = st.units[i].room.map(|r| r as usize);
    let room = st.map.room_at_near(hint, x, y);
    let class = &pick_rules(&st.rules, &st.classes, st.units[i].class_id).class;
    let mut path = monster_path(class, x, y, room);
    // Convert spawn velocity to fixed point.
    path.set_velocities(i32::from(class.velocity) << 8);
    path.add_unit_collision(&mut st.map);
    st.units[i].path.dynamic = Some(Box::new(path));
}

/// One player unit of client `spec.client` from its egress client (`build` and
/// [`Area::add_player`]).
fn push_player(st: &mut State, game: &Game, spec: &PlayerSpec) -> UnitId {
    let client = &game.clients[spec.client];
    let vitals = client.unit.expect("player unit");
    let id = st.units.len() as UnitId;
    let mut unit = blank_unit(id, UNIT_PLAYER, client.guid, i32::from(client.class), Seed::from_words(spec.seed.0, spec.seed.1));
    // A saved body can be placed before the first frame sync copies client names.
    st.combat.names.insert(id, client.char_name.clone());
    unit.client = Some(spec.client);
    unit.states.bind(&st.rules.states);
    if st.rules.native_d2r {
        // The spawn room's assignments can precede the player and its equipment.
        st.monster_views.entry(spec.client).or_default().player = Some(id);
    }
    unit.class = i32::from(client.class);
    unit.mode = PLAYER_NEUTRAL;
    unit.pos = (vitals.position.0 as i32, vitals.position.1 as i32);
    if let Some((x, y)) = vitals.path_sp1 {
        unit.path.walk_target = [x as u16, y as u16];
    }
    unit.room = client.room;
    if unit.room.is_some() {
        unit.room_link = crate::unit_guids::next_room_link();
    }
    for (id, value) in [
        (stat::STRENGTH, spec.strength),
        (stat::DEXTERITY, spec.dexterity),
        (stat::VITALITY, spec.vitality),
        (stat::ENERGY, spec.energy),
        (stat::ARMORCLASS, spec.armor_class),
        (stat::TOHIT, spec.tohit),
        (stat::LEVEL, i32::from(client.level)),
        (stat::ATTACKRATE, 100),
        // Load movement and animation rates at 100 alongside attack rate.
        (stat::VELOCITYPERCENT, 100),
        (stat::OTHER_ANIMRATE, 100),
        (stat::HITPOINTS, vitals.hitpoints),
        (stat::MAXHP, vitals.max_life),
        (combat::cstat::MANA, vitals.mana),
        (combat::cstat::MAXMANA, vitals.max_mana),
        (combat::cstat::STAMINA, vitals.stamina),
        (combat::cstat::MAXSTAMINA, vitals.max_stamina),
        (stat::EXPERIENCE, vitals.experience as i32),
        // The saved level selects the class threshold until an award reconciles it with experience.
        (combat::cstat::NEXTEXP, st.rules.experience.line_level(unit.class, i32::from(client.level)) as i32),
    ] {
        unit.set(id, value);
    }
    unit.set(1000, spec.tohit_factor);
    for &(id, value) in spec.stats {
        unit.set(id, value);
    }
    // Initialize alignment for all players, including those present at area creation.
    set_player_alignment(&mut unit.states, &st.rules.states, unit.guid);
    st.combat.summon.track_player(id);
    st.units.push(unit);
    id
}

/// Alignment state ID.
const STATE_ALIGNMENT: u32 = 105;
/// Alignment stat ID.
const STAT_ALIGNMENT: u32 = 172;
/// Initial friendly alignment.
const PLAYER_ALIGNMENT: i32 = 2;

/// Attach the player's alignment state and stat. Mark it dirty so the first update sends 0xA8 to the
/// player.
fn set_player_alignment(states: &mut UnitStates, rules: &StateRules, guid: u32) {
    let mut list = StatList::new(0, 0, UNIT_PLAYER, guid);
    list.state = STATE_ALIGNMENT;
    list.set_stat(STAT_ALIGNMENT, PLAYER_ALIGNMENT, 0);
    states.attach(list);
    states.set(rules, STATE_ALIGNMENT, true);
    states.toggle_gfx(rules, STATE_ALIGNMENT);
}

fn blank_unit(id: UnitId, kind: u32, guid: u32, class_id: i32, seed: Seed) -> Unit {
    Unit {
        id,
        kind,
        guid,
        class_id,
        mode: 0,
        pos: (0, 0),
        stats: BTreeMap::new(),
        combat: BTreeMap::new(),
        states: UnitStates::default(),
        seed,
        anim: AnimState::default(),
        direction: 0,
        target: None,
        path: Path::default(),
        last_hit_class: 0,
        ai_state: 0,
        do_update: false,
        upgrade_life: false,
        queue: Vec::new(),
        hover_expire: None,
        hover_changed: false,
        combat_queue: Vec::new(),
        last_attacker: None,
        ai: None,
        room: None,
        revealed: Vec::new(),
        silent_membership: Vec::new(),
        followed_across_rooms: false,
        client: None,
        class: 0,
        velocity_list: 0,
        form_run_bonus: 0,
        components: [0; 16],
        item_stats: BTreeMap::new(),
        flat_item_life: 0,
        flat_item_mana: 0,
        flat_item_stamina: 0,
        applied_state_vitals: [0; 10],
        vital_rates: (0, 0, 0),
        flat_item_ops: BTreeMap::new(),
        weapon_graph: None,
        synced_max_bonus: [0; 3],
        synced_hpregen: 0,
        synced_manarecovery: 0,
        expiry_before_regen: -1,
        room_link: 0,
        update_link: 0,
        pending_spawn: false,
        spawn_alignment: kind == UNIT_MONSTER,
        resurrect: false,
        summoner: false,
        level: None,
        terror: None,
        send_enchants: false,
        airborne: false,
        god_mode: false,
    }
}

fn zero_player_damage(damage: &mut Damage) {
    damage.phys = 0;
    damage.fire = 0;
    damage.burn = 0;
    damage.burn_len = 0;
    damage.ltng = 0;
    damage.mag = 0;
    damage.cold = 0;
    damage.pois = 0;
    damage.pois_len = 0;
    damage.cold_len = 0;
    damage.frz_len = 0;
    damage.life_leech = 0;
    damage.mana_leech = 0;
    damage.stam_leech = 0;
    damage.stun_len = 0;
    damage.abs_life = 0;
    damage.dmg_total = 0;
    damage.result_flags &= !0x0F;
}

/// Walkability mask rejecting solid walk blocks (`0x0001`) and walls (`0x0004`).
const CORPSE_LAND_BLOCK_MASK: u16 = 0x0005;
const CORPSE_LAND_SEARCH_RADIUS: i32 = 16;

/// Snap `(target_x, target_y)` to the nearest valid walkable tile in the collision map within
/// [`CORPSE_LAND_SEARCH_RADIUS`], staying in the room's act. Falls back to `(fallback, room_hint)`.
pub(crate) fn snap_walkable_tile(
    map: &CollisionMap,
    room_hint: Option<usize>,
    fallback: (i32, i32),
    target_x: i32,
    target_y: i32,
) -> (i32, i32, Option<usize>) {
    let check = |x: i32, y: i32| -> Option<usize> {
        let room = map.room_at_near(room_hint, x, y)?;
        let cell = map.cell(Some(room), x, y)?;
        ((cell & CORPSE_LAND_BLOCK_MASK) == 0).then_some(room)
    };
    if let Some(room) = check(target_x, target_y) {
        return (target_x, target_y, Some(room));
    }
    let mut best: Option<(i32, i32, i32, usize)> = None;
    for radius in 1..=CORPSE_LAND_SEARCH_RADIUS {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx.abs().max(dy.abs()) != radius {
                    continue;
                }
                let x = target_x + dx;
                let y = target_y + dy;
                if let Some(room) = check(x, y) {
                    let d2 = dx * dx + dy * dy;
                    if best.is_none_or(|(bd2, _, _, _)| d2 < bd2) {
                        best = Some((d2, x, y, room));
                    }
                }
            }
        }
        if let Some((_, x, y, room)) = best {
            return (x, y, Some(room));
        }
    }
    (fallback.0, fallback.1, room_hint)
}

enum CorpseBridgeOp {
    SetAirborne { unit_id: u32, airborne: bool },
    Land { unit_id: u32, x: i32, y: i32, room: Option<usize> },
}

struct LiveAreaBridgeState {
    units: Vec<d2_mod::WorldUnitSnapshot>,
    rooms: BTreeMap<u32, Option<usize>>,
    map: CollisionMap,
    ops: Vec<CorpseBridgeOp>,
}

struct LiveAreaWorldBridge {
    inner: std::sync::Mutex<LiveAreaBridgeState>,
}

impl d2_mod::ModWorldBridge for LiveAreaWorldBridge {
    fn query_monsters_and_corpses(&self) -> Result<Vec<d2_mod::WorldUnitSnapshot>, String> {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.units.clone())
    }

    fn set_corpse_airborne(&self, unit_id: u32, airborne: bool) -> Result<bool, String> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(unit) = st
            .units
            .iter_mut()
            .find(|u| u.unit_id == unit_id && u.is_corpse)
        else {
            return Ok(false);
        };
        unit.airborne = airborne;
        st.ops.push(CorpseBridgeOp::SetAirborne { unit_id, airborne });
        Ok(true)
    }

    fn land_corpse(
        &self,
        unit_id: u32,
        target_x: i32,
        target_y: i32,
    ) -> Result<Option<(i32, i32)>, String> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(idx) = st
            .units
            .iter()
            .position(|u| u.unit_id == unit_id && u.is_corpse)
        else {
            return Ok(None);
        };
        let fallback = (st.units[idx].x, st.units[idx].y);
        let room_hint = st.rooms.get(&unit_id).copied().flatten();
        let (lx, ly, lroom) =
            snap_walkable_tile(&st.map, room_hint, fallback, target_x, target_y);
        st.units[idx].x = lx;
        st.units[idx].y = ly;
        st.units[idx].airborne = false;
        st.rooms.insert(unit_id, lroom);
        st.ops.push(CorpseBridgeOp::Land {
            unit_id,
            x: lx,
            y: ly,
            room: lroom,
        });
        Ok(Some((lx, ly)))
    }
}

impl Area {
    fn monster_rarity(&self, id: UnitId) -> u8 {
        let mt = self.st.combat.summon.mon_type.get(&id).copied().unwrap_or(0);
        if mt & combat::summon::montype::SUPERUNIQUE != 0 {
            3
        } else if mt & combat::summon::montype::UNIQUE != 0 {
            2
        } else if mt & combat::summon::montype::CHAMPION != 0 {
            1
        } else if mt & combat::summon::montype::MINION != 0 {
            4
        } else {
            0
        }
    }

    /// Snapshot all live monsters and corpses in this area for on-demand mod queries.
    pub(crate) fn query_monsters_and_corpses(&self) -> Vec<d2_mod::WorldUnitSnapshot> {
        const M2_CORPSE_SEL: u32 = 7;
        const STATES_FLAG_UDEAD: u32 = 0x21;
        let state_rules = &self.st.rules.states;
        self.st
            .units
            .iter()
            .filter(|u| u.kind == UNIT_MONSTER)
            .map(|u| {
                let alive = !matches!(u.mode, mode::DEATH | mode::DEAD);
                let has_udead = u.state(combat::skill_bar::STATE_CORPSE_NODRAW)
                    || (0..state_rules.flags.len() as u32)
                        .any(|s| u.state(s) && state_rules.flag(s, STATES_FLAG_UDEAD));
                let is_corpse = u.mode == mode::DEAD
                    && !has_udead
                    && self.st.class_rules(u.id).class.flag2(M2_CORPSE_SEL);
                d2_mod::WorldUnitSnapshot {
                    unit_id: u.guid,
                    class_id: u.class_id as u16,
                    x: u.pos.0,
                    y: u.pos.1,
                    hp: if alive { (u.stat(stat::HITPOINTS) >> 8).max(0) } else { 0 },
                    alive,
                    is_corpse,
                    airborne: u.airborne,
                    rarity: self.monster_rarity(u.id),
                }
            })
            .collect()
    }

    /// Snapshot all active vortex effects (Whirlwind `151`, Hurricane `250`, Tornado `245`,
    /// Twister `240`) for the opt-in `ragdoll-physics` companion plugin.
    pub(crate) fn active_ragdoll_vortexes(&self) -> Vec<d2_server_drlg::ragdoll_mod::ActiveVortex> {
        let mut out = self.st.combat.active_vortex_missiles(&self.st.units);
        // 1. Whirlwind (151): active while unit is in `combat.barb.moving` with MOVE flag.
        for &uid in &self.st.combat.barb.moving {
            if self
                .st
                .combat
                .barb
                .skills
                .get(&(uid, 151))
                .is_some_and(|s| s.flags & combat::skill_bar::sflag::MOVE != 0)
                && let Some(u) = self.st.units.get(uid as usize)
                && !u.dead()
            {
                out.push(d2_server_drlg::ragdoll_mod::ActiveVortex {
                    caster_id: u.guid,
                    skill_id: d2_server_drlg::ragdoll_mod::SKILL_WHIRLWIND,
                    missile_id: 0,
                    x: u.pos.0,
                    y: u.pos.1,
                    radius: 5,
                });
            }
        }
        // 2. Hurricane (250): active on living units outside town with Hurricane's `aurastate`.
        let hurricane_state = self
            .st
            .combat
            .rules
            .as_ref()
            .and_then(|r| r.skills.get(250))
            .map(|s| s.aurastate)
            .filter(|&s| s >= 0)
            .unwrap_or(144) as u32;
        for u in &self.st.units {
            if !u.dead()
                && u.state(hurricane_state)
                && !self.st.map.room_in_town(u.room.map(|r| r as usize))
            {
                out.push(d2_server_drlg::ragdoll_mod::ActiveVortex {
                    caster_id: u.guid,
                    skill_id: d2_server_drlg::ragdoll_mod::SKILL_HURRICANE,
                    missile_id: 0,
                    x: u.pos.0,
                    y: u.pos.1,
                    radius: 6,
                });
            }
        }
        out
    }

    fn apply_landed_corpse(&mut self, guid: u32, x: i32, y: i32, room: Option<usize>) {
        let Some(idx) = self
            .st
            .units
            .iter()
            .position(|u| u.kind == UNIT_MONSTER && u.guid == guid && u.mode == mode::DEAD)
        else {
            return;
        };
        self.st.units[idx].pos = (x, y);
        if let Some(r) = room {
            self.st.units[idx].room = Some(r as u32);
        }
        if let Some(path) = self.st.units[idx].path.dynamic.as_mut() {
            let fixed = [((x as u32) << 16) | 0x8000, ((y as u32) << 16) | 0x8000];
            path.set_path_position(&self.st.map, fixed);
        }
        self.st.units[idx].airborne = false;
        // Mark `do_update` so the server emits standard 1.14d S2C 0x69 NpcState (Dead) at (x, y).
        self.st.units[idx].do_update = true;
    }

    /// Mark or clear the authoritative `airborne` state on dead monster corpse `guid`.
    pub(crate) fn set_corpse_airborne(&mut self, guid: u32, airborne: bool) -> bool {
        if let Some(u) = self
            .st
            .units
            .iter_mut()
            .find(|u| u.kind == UNIT_MONSTER && u.guid == guid && u.mode == mode::DEAD)
        {
            u.airborne = airborne;
            true
        } else {
            false
        }
    }

    /// Snap `(target_x, target_y)` to the nearest walkable tile, update corpse `guid`'s
    /// authoritative position and room, queue normal `0x69` position sync, and clear `airborne`.
    pub(crate) fn land_corpse(&mut self, guid: u32, target_x: i32, target_y: i32) -> Option<(i32, i32)> {
        let idx = self
            .st
            .units
            .iter()
            .position(|u| u.kind == UNIT_MONSTER && u.guid == guid && u.mode == mode::DEAD)?;
        let fallback = self.st.units[idx].pos;
        let room_hint = self.st.units[idx].room.map(|r| r as usize);
        let (lx, ly, lroom) =
            snap_walkable_tile(&self.st.map, room_hint, fallback, target_x, target_y);
        self.apply_landed_corpse(guid, lx, ly, lroom);
        Some((lx, ly))
    }

    /// Place a freshly spawned monster `guid` directly into `mode::DEAD` (12) as a grounded,
    /// non-blocking corpse with `HITPOINTS = 0` (preserving `MAXHP` for Corpse Explosion) and no
    /// active AI/regen timers. Returns `Some(is_selectable_corpse)` when the monster exists.
    pub(crate) fn make_dead_corpse(&mut self, guid: u32) -> Option<bool> {
        let uid = self
            .st
            .units
            .iter()
            .position(|u| u.kind == UNIT_MONSTER && u.guid == guid)? as UnitId;
        let selectable = self.with_ctx(|ctx| {
            ctx.place_dead_monster(uid);
            ctx.um(uid).set(stat::HITPOINTS, 0);
            ctx.um(uid).airborne = false;
            ctx.um(uid).do_update = false;
            ctx.um(uid).upgrade_life = false;
            ctx.remove_kind(uid, EVENT_AI_THINK);
            ctx.remove_kind(uid, EVENT_STAT_REGEN);
            ctx.remove_kind(uid, combat::aura::EVENT_PERIODIC_STATS);
            ctx.remove_kind(uid, EVENT_END_ANIM);
            ctx.remove_kind(uid, EVENT_MODE_CHANGE);
            ctx.is_selectable_corpse(uid)
        });
        Some(selectable)
    }

    /// Run `f` with a live, safe [`d2_mod::ModWorldBridge`] backed by this area's real collision
    /// map (moved via `std::mem::take` and restored immediately), applying any corpse state or
    /// landing mutations back onto `self.st.units`.
    pub(crate) fn with_live_world_bridge<R>(
        &mut self,
        f: impl FnOnce(std::sync::Arc<dyn d2_mod::ModWorldBridge>) -> R,
    ) -> R {
        let units = self.query_monsters_and_corpses();
        let mut rooms = BTreeMap::new();
        for u in &self.st.units {
            if u.kind == UNIT_MONSTER {
                rooms.insert(u.guid, u.room.map(|r| r as usize));
            }
        }
        let map = std::mem::take(&mut self.st.map);
        let bridge = std::sync::Arc::new(LiveAreaWorldBridge {
            inner: std::sync::Mutex::new(LiveAreaBridgeState {
                units,
                rooms,
                map,
                ops: Vec::new(),
            }),
        });
        let bridge_dyn: std::sync::Arc<dyn d2_mod::ModWorldBridge> = bridge.clone();
        let res = f(bridge_dyn);
        let mut st = bridge.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.st.map = std::mem::take(&mut st.map);
        let ops = std::mem::take(&mut st.ops);
        drop(st);
        for op in ops {
            match op {
                CorpseBridgeOp::SetAirborne { unit_id, airborne } => {
                    let _ = self.set_corpse_airborne(unit_id, airborne);
                }
                CorpseBridgeOp::Land { unit_id, x, y, room } => {
                    self.apply_landed_corpse(unit_id, x, y, room);
                }
            }
        }
        res
    }
}

/// Level-scaled monster stats.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct LevelScaled {
    pub(crate) min_hp: i32,
    pub(crate) max_hp: i32,
    pub(crate) ac: i32,
    pub(crate) exp: i32,
    pub(crate) th: i32,
    pub(crate) a1: (i32, i32),
    pub(crate) a2: (i32, i32),
    pub(crate) s1: (i32, i32),
    pub(crate) el: (i32, i32),
    pub(crate) el_dur: i32,
}

/// Scale life, defense, experience and attack damage. Later damage flags overwrite the hit rating.
pub(crate) fn level_scaled(rules: &Rules, champion: bool, level: i32, flags: u32) -> LevelScaled {
    let d = usize::from(rules.difficulty.min(2));
    level_scaled_at(rules, champion, level, flags, d, i32::from(rules.class.exp[d]))
}

/// [`level_scaled`] for difficulty column `d`.
fn level_scaled_at(rules: &Rules, champion: bool, level: i32, flags: u32, d: usize, experience: i32) -> LevelScaled {
    let class = &rules.class;
    let clamped = level.min(rules.monlvl.len() as i32 - 1).max(0) as usize;
    let row = rules.monlvl[clamped];
    let column = usize::from(champion) * 3 + d;
    let raw = class.flag(flag::NO_RATIO);
    let scale = |table: &[i32; 6], value: i16| {
        if raw { i32::from(value) } else { apply_percent(table[column], i32::from(value), 100) }
    };
    let mut out = LevelScaled::default();
    if flags & 1 != 0 {
        out.min_hp = scale(&row.hp, class.min_hp[d]);
        out.max_hp = scale(&row.hp, class.max_hp[d]);
    }
    if flags & 2 != 0 {
        out.ac = scale(&row.ac, class.ac[d]);
    }
    if flags & 4 != 0 {
        out.exp = if raw { experience } else { apply_percent(row.xp[column], experience, 100) };
    }
    if flags & 8 != 0 {
        out.th = scale(&row.th, class.a1_th[d]);
        out.a1 = (scale(&row.dm, class.a1_min[d]), scale(&row.dm, class.a1_max[d]));
    }
    if flags & 0x10 != 0 {
        out.th = scale(&row.th, class.a2_th[d]);
        out.a2 = (scale(&row.dm, class.a2_min[d]), scale(&row.dm, class.a2_max[d]));
    }
    if flags & 0x20 != 0 {
        out.th = scale(&row.th, class.s1_th[d]);
        out.s1 = (scale(&row.dm, class.s1_min[d]), scale(&row.dm, class.s1_max[d]));
    }
    if flags & 0x40 != 0 {
        let bounds = (scale(&row.dm, class.el1_min[d]), scale(&row.dm, class.el1_max[d]));
        // The unscaled path writes the skill fields, leaving elemental damage at zero.
        if raw {
            out.s1 = bounds;
        } else {
            out.el = bounds;
        }
        out.el_dur = i32::from(class.el1_dur[d]);
    }
    out
}

/// In expansion Nightmare and Hell, use the room level for non-boss monsters that allow ratio
/// scaling when the level is known.
fn expansion_area_level(st: &State, rules: &Rules, level: Option<i32>) -> Option<i32> {
    let d = init_difficulty(rules);
    if !(rules.expansion && d > 0 && !rules.class.flag(flag::NO_RATIO) && !rules.class.flag(flag::BOSS)) {
        return None;
    }
    let room_level = level.unwrap_or(st.combat.level_id);
    st.combat.rules.as_ref().and_then(|cr| {
        let table = &cr.sorc.level_mon_lvl;
        if room_level > 0 && (room_level as usize) < table.len() {
            Some(i32::from(table[room_level as usize][1][d]))
        } else {
            None
        }
    })
}

/// The difficulty column of a new monster's stats: a hireling class always reads the first.
fn init_difficulty(rules: &Rules) -> usize {
    crate::preset_resources::monstats::init_difficulty(rules.class.id, rules.difficulty)
}

const DESECRATED: u32 = 189;
const HERALD: u32 = 228;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Herald {
    tier: i32,
    damage_percent: i32,
    treasure_level: i32,
    /// Only live encounters lack a population entry that owns their name seed.
    live_name: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TerrorStats {
    level: i32,
    experience: u16,
    players: i32,
    herald: Option<Herald>,
}

impl Ctx<'_> {
    /// Apply the tier after the unique initializers. A populated treasure
    /// column alone does not make the class eligible for a Herald spawn.
    fn apply_herald_tier(&mut self, unit: UnitId, tier: u32) {
        use combat::{cstat, summon::montype};
        let Some(mut terror) = self.u(unit).terror else { return };
        let rules = self.st.class_rules(unit);
        if terror.herald.is_some() || !rules.native_d2r || !rules.expansion || rules.difficulty != 2
            || rules.class.cannot_herald || !self.check_monster_type(unit, montype::UNIQUE)
            || self.check_monster_type(unit, montype::CHAMPION | montype::SUPERUNIQUE | montype::MINION)
        {
            return;
        }
        let Some((zone, _)) = &self.st.terror_zone else { return };
        let Some(index) = tier.checked_sub(1) else { return };
        let Some(&bonus) = zone.herald_tiers.get(index as usize) else { return };
        let u = &mut self.st.units[unit as usize];
        let hp = i64::from(u.stat(stat::MAXHP));
        let extra = (hp * i64::from(bonus.health_percent) / 100).min(i64::from(i32::MAX) - hp) as i32;
        for id in [stat::MAXHP, stat::HITPOINTS] {
            let base = u.stats.entry(id).or_default();
            *base = base.saturating_add(extra);
        }
        let damage = u.stats.entry(cstat::DAMAGEPERCENT).or_default();
        *damage = damage.saturating_add(bonus.damage_percent);
        terror.herald = Some(Herald {
            tier: tier as i32,
            damage_percent: *damage,
            treasure_level: bonus.treasure_level,
            live_name: None,
        });
        u.terror = Some(terror);
        u.set(crate::item::tc::native::HERALD_TIER, tier as i32);
        u.states.set_from_creation(&self.st.rules.states, HERALD);
    }
}

/// Match the creation level, never the global room number or a fallback combat level.
/// Pack modifiers still run after the base stats have been initialized.
fn terror_stats(st: &State, rules: &Rules, level: Option<i32>, players: usize) -> Option<TerrorStats> {
    let (zone, reference) = st.terror_zone.as_ref()?;
    let class = &rules.class;
    let id = u32::try_from(level?).ok()?;
    if id == 0 || !zone.levels.contains(&id) || class.align != 0 || class.cannot_desecrate {
        return None;
    }
    let d = init_difficulty(rules);
    let base = if rules.expansion {
        expansion_area_level(st, rules, level).unwrap_or_else(|| i32::from(class.level[d]))
    } else {
        i32::from(class.level[0]) + (d as i32) * 25
    };
    Some(TerrorStats {
        level: zone.rules.monster_level(base, *reference),
        experience: zone.rules.boosted_experience(class.exp[d] as u16),
        players: zone.rules.difficulty_scale.max(players as i32).max(1),
        herald: None,
    })
}

/// Scale base regeneration in fixed point, shifting first if the product would overflow.
fn monster_regen(max: i32, regen: i32) -> i32 {
    if regen == 0 {
        0
    } else if max > 0x7FFF_FFFF / regen {
        (max >> 12).wrapping_mul(regen)
    } else {
        max.wrapping_mul(regen) >> 12
    }
}

/// Initialize stats with expansion area levels or classic difficulty scaling.
fn init_stats(rules: &Rules, unit: &mut Unit, players: usize, area_level: Option<i32>) -> i32 {
    let d = init_difficulty(rules);
    let class = &rules.class;
    // Keep the spawn-time count for later hits and drops, even if the roster changes.
    let (level, experience, players) = if let Some(terror) = unit.terror {
        unit.states.set_from_creation(&rules.states, DESECRATED);
        (terror.level, i32::from(terror.experience), terror.players as usize)
    } else {
        let players = if class.align == 0 { players.max(1) } else { 1 };
        (area_level.unwrap_or_else(|| i32::from(class.level[d])), i32::from(class.exp[d]), players)
    };
    unit.set(stat::LEVEL, level);
    unit.set(stat::MONSTER_PLAYERCOUNT, players as i32);
    for (k, id) in [36, 37, 39, 41, 43, 45].into_iter().enumerate() {
        unit.set(id, i32::from(class.resists[k][d]));
    }
    unit.set(stat::TOBLOCK, i32::from(class.to_block[d]));
    unit.set(stat::ATTACKRATE, 100);
    unit.set(stat::VELOCITYPERCENT, 75);
    unit.set(stat::OTHER_ANIMRATE, 100);
    unit.set(stat::LAST_SENT_HP_PCT, 0x80);
    let scaled = level_scaled_at(rules, rules.multiplayer, level, 7, d, experience);
    let multiplier = PLAYER_MULTIPLIER[players.min(8)];
    let mut hp = (unit.seed.draw_below(scaled.max_hp - scaled.min_hp + 1) as i32).wrapping_add(scaled.min_hp);
    hp = hp.wrapping_add(apply_percent(hp, multiplier, 100));
    if hp >= 0x80_0000 {
        hp = 0x7F_FFFF;
    }
    let max = hp << 8;
    unit.set(stat::MAXHP, max);
    unit.set(stat::HITPOINTS, max);
    unit.set(stat::ARMORCLASS, scaled.ac);
    unit.set(stat::EXPERIENCE, scaled.exp.wrapping_add(apply_percent(scaled.exp, multiplier, 100)));
    unit.set(stat::HPREGEN, monster_regen(max, class.damage_regen));
    // Classic difficulty scaling also applies to hirelings.
    let d = usize::from(rules.difficulty.min(2));
    if !rules.expansion && d > 0 && class.align != 1 {
        let scaled_max = apply_percent(unit.stat(stat::MAXHP), 1, 2);
        unit.set(stat::MAXHP, scaled_max);
        if unit.stat(stat::HITPOINTS) > scaled_max {
            unit.set(stat::HITPOINTS, scaled_max);
        }
        let scaled_ac = apply_percent(unit.stat(stat::ARMORCLASS), 10, 12);
        unit.set(stat::ARMORCLASS, scaled_ac);
        let exp_div = if d == 1 { 17 } else { 26 };
        let scaled_exp = apply_percent(unit.stat(stat::EXPERIENCE), 10, exp_div);
        unit.set(stat::EXPERIENCE, scaled_exp);
        if !unit.desecrated() {
            unit.set(stat::LEVEL, i32::from(class.level[0]).wrapping_add((d as i32) * 25));
        }
    }
    if let Some(props) = &class.mon_props {
        super::monprop::apply(props, d, unit.guid, &mut unit.seed, &mut unit.states, &rules.states);
    }
    level
}

/// Current and diminished stats used for animation speed.
fn speed_stats(unit: &Unit) -> SpeedStats {
    SpeedStats {
        attack_rate: unit.stat(stat::ATTACKRATE),
        velocity_percent: unit.stat(stat::VELOCITYPERCENT),
        other_animrate: unit.stat(stat::OTHER_ANIMRATE),
        faster: anim::DIMINISHED_STATS.map(|(id, _)| unit.stat(id)),
        ..SpeedStats::default()
    }
}

fn monster_anim_record(rules: &Rules, anim_mode: u32) -> AnimRecord {
    rules.monster_anims.get(anim_mode as usize).cloned().unwrap_or_else(AnimRecord::default_record)
}

/// Initialize a monster without a current skill on spawn or restoration.
fn init_monster_anim(rules: &Rules, unit: &Unit, anim_mode: u32) -> AnimState {
    let record = monster_anim_record(rules, anim_mode);
    let (speed, _) = anim::monster_anim_speed(&rules.class, anim_mode, &record, speed_stats(unit));
    AnimState::init(record, speed)
}

/// Whether this mode row schedules animation events.
fn schedules_events(row: u32) -> bool {
    matches!(row, 0 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 13 | 14 | 15 | 16..=20)
}

/// These endings let AI decide when to leave the current mode. A submerged Frog Demon,
/// for example, keeps receiving sequence updates until it can emerge.
fn thinks_in_current_mode(class: &MonClass, anim_mode: u32) -> bool {
    const CARRION_BIRD: i32 = 110;
    const GLOAM: i32 = 118;
    const DESERT_WING: i32 = 136;
    const FIRE_BEAST: i32 = 230;
    const ICE_GLOBE: i32 = 231;
    const DWELLER: i32 = 247;
    const TRAPPED_SOUL: i32 = 403;
    if !class.base_spl_end_generic {
        return false;
    }
    matches!(
        (class.base_id, anim_mode),
        (CARRION_BIRD, mode::SKILL1)
            | (GLOAM, mode::WALK)
            | (DESERT_WING, mode::SKILL3 | mode::SKILL4)
            | (DWELLER, mode::SEQUENCE)
            | (FIRE_BEAST | ICE_GLOBE | TRAPPED_SOUL, _)
    )
}

/// Select the class-specific mode row when enabled. Diablo, Baal and shadow summons override
/// particular skill rows. Trapped Souls use special attack and skill end callbacks.
fn mode_table_row(class_id: i32, spl_get_mode_chart: i8, anim_mode: u32) -> u32 {
    const DIABLO: i32 = 243;
    const DIABLO_CLONE: i32 = 333;
    const TRAPPED_SOUL1: i32 = 403;
    const WARRIOR: i32 = 417;
    const MASTER: i32 = 418;
    const THRONE_BAAL: i32 = 543;
    const CRAB: i32 = 544;
    const CLONE: i32 = 570;
    const UBER_DIABLO: i32 = 705;
    const UBER_BAAL: i32 = 709;
    if spl_get_mode_chart == 0 {
        return anim_mode;
    }
    match (class_id, anim_mode) {
        (TRAPPED_SOUL1, 4 | 5) => 18,
        (TRAPPED_SOUL1, 8 | 9) => 19,
        (WARRIOR | MASTER, 11) => 20,
        (DIABLO | DIABLO_CLONE | UBER_DIABLO, 11) => 16,
        (DIABLO | DIABLO_CLONE | UBER_DIABLO, 10) => 17,
        (THRONE_BAAL | CRAB | CLONE | UBER_BAAL, 10) => 7,
        _ => anim_mode,
    }
}

impl Ctx<'_> {
    pub(crate) fn u(&self, id: UnitId) -> &Unit {
        &self.st.units[id as usize]
    }

    pub(crate) fn um(&mut self, id: UnitId) -> &mut Unit {
        &mut self.st.units[id as usize]
    }

    /// Validate the tracked unit against the live table. Area slots retain their GUID even
    /// after removal. A valid self target stays cached but is hidden from the caller.
    fn get_target_ex(&mut self, unit: UnitId) -> Option<UnitId> {
        use crate::item::generate::mode as item;

        let source = self.u(unit);
        let (id, cached) = match &source.path.dynamic {
            Some(path) => {
                let target = path.target_unit?;
                // Objects remain valid movement targets but have no combat unit slot.
                if target.kind == UnitKind::Object {
                    if self.st.path_object(target.id).is_none() {
                        self.um(unit).path.dynamic.as_mut()?.set_target(None);
                    }
                    return None;
                }
                (target.id, Some(target))
            }
            // Ordinary player attacks keep the target on the unit without a movement path.
            None if source.kind == UNIT_PLAYER => (source.target?, None),
            None => return None,
        };
        let valid = self.st.units.get(id as usize).is_some_and(|target| {
            let Some(current) = target.path_target_ref() else { return false };
            // Departing players retain a slot but no longer belong to the live unit table.
            if current.kind == UnitKind::Player && target.client.is_none() && target.room.is_none() {
                return false;
            }
            if current.kind == UnitKind::Item && (target.mode == u32::from(item::EQUIPMENT) || target.mode == u32::from(item::BELT)) {
                return false;
            }
            cached.is_none_or(|t| t == current) && AiHost::find_unit(self, target.kind, target.guid) == Some(id)
        });
        if !valid {
            let source = self.um(unit);
            if source.target == Some(id) {
                source.target = None;
            }
            if let Some(path) = source.path.dynamic.as_mut() {
                path.set_target(None);
            }
            return None;
        }
        (id != unit).then_some(id)
    }

    fn now(&self) -> u32 {
        self.st.frame
    }

    fn log(&mut self, event: Event) {
        self.st.events.push(event);
    }

    /// Remember the landing point for pet movement independently of the player's next steps.
    fn record_relocation(&mut self, unit: UnitId, at: (i32, i32)) {
        if self.u(unit).kind != UNIT_PLAYER {
            return;
        }
        self.st.ai.player_reveals.insert(unit, at);
        self.st.ai.append_player_position(unit, at);
        let expiry = self.now().wrapping_add(REVEAL_FRAMES);
        self.timers.schedule_timer(expiry as i32, UnitTimer {
            callback: Some(TimerCallback::CancelMapReveal),
            ..timer(TimerFamily::Player, unit, EVENT_REMOVE_SKILL_COOLDOWN, 0, 0)
        });
    }

    /// Schedule a player or monster timer.
    fn set_event_kind(&mut self, unit: UnitId, kind: u8, frame: u32, arg1: i32, arg2: i32) {
        let family = family(self.u(unit).kind);
        self.timers.schedule(family, unit, kind, frame as i32, arg1, arg2);
    }

    /// Remove unit timers by kind.
    fn remove_kind(&mut self, unit: UnitId, kind: u8) {
        let family = family(self.u(unit).kind);
        if kind == EVENT_MODE_CHANGE {
            self.um(unit).path.walk_timer = false;
        }
        self.timers.cancel(family, unit, kind);
    }

    /// Remove timers matching a nonzero first argument.
    pub(super) fn remove_kind_arg(&mut self, unit: UnitId, kind: u8, arg1: i32) {
        let family = family(self.u(unit).kind);
        self.timers.cancel_arg(family, unit, kind, arg1);
    }

    fn link_player_for_update(&mut self, unit: UnitId) {
        if let Some(game) = self.game.as_deref() {
            self.st.link_player_for_update(game, unit);
        }
    }

    // ---- states ----

    /// A valid write takes the unit's place in the room update list even when the
    /// bit already matches. Only a changed bit produces a delta.
    fn set_state(&mut self, unit: UnitId, state: u32, on: bool) {
        if self.st.rules.states.valid(state) {
            self.link_player_for_update(unit);
            let st = &mut *self.st;
            let u = &mut st.units[unit as usize];
            u.states.set(&st.rules.states, state, on);
            u.link_for_update();
        }
    }

    /// Changed stats can request a fresh delta without toggling the active bit.
    fn toggle_gfx(&mut self, unit: UnitId, state: u32) {
        if self.st.rules.states.valid(state) {
            self.link_player_for_update(unit);
            let st = &mut *self.st;
            let u = &mut st.units[unit as usize];
            u.states.toggle_gfx(&st.rules.states, state);
            u.link_for_update();
        }
    }

    /// Update monster animation speed and path velocity for the current mode.
    fn update_anim_speed(&mut self, unit: UnitId) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        if let Some(form) = self.mon_player_form_anim(unit, self.u(unit).mode) {
            self.um(unit).anim.speed = form.speed;
        } else {
            self.update_monster_playback(unit);
        }
        self.update_path_velocity(unit);
    }

    /// Path speed and animation speed use the same movement flags on the active skill.
    fn monster_speed_stats(&self, unit: UnitId) -> SpeedStats {
        let mut stats = speed_stats(self.u(unit));
        if let Some(&skill) = self.st.combat.current_skill.get(&unit) {
            stats.skill_flags = self.mon_skill_flags(unit, skill);
            let row = self.st.combat.rules.as_ref().and_then(|r| r.skills.get(skill as usize));
            stats.skill_attack_rate = row.is_some_and(combat::SkillRow::use_attack_rate);
        }
        stats
    }

    /// Only attack and cast rates replace the sequence clock. Other rates affect the displayed
    /// animation while the sequence continues at its previous speed.
    fn update_monster_playback(&mut self, unit: UnitId) {
        let u = self.u(unit);
        let stats = self.monster_speed_stats(unit);
        let (speed, update) = anim::monster_anim_speed(&self.st.class_rules(unit).class, u.mode, &u.anim.record, stats);
        let anim = &mut self.um(unit).anim;
        anim.speed = speed;
        if let anim::RateUpdate::Sequence = update
            && let Some(seq) = anim.seq.as_mut()
        {
            seq.speed = speed;
        }
    }

    /// Keep states on death according to the monster or player persistence flag.
    fn stays_on_death(&self, unit: UnitId, state: u32) -> bool {
        let u = self.u(unit);
        let bit = if u.kind == UNIT_PLAYER { states::flag::PLR_STAY_DEATH } else { states::flag::MON_STAY_DEATH };
        combat::summon::check_for_mode_zero_death(&*self.st, unit) && self.st.rules.states.flag(state, bit)
    }

    /// Run the attached list's expiry callback.
    ///
    /// Default expiry checks death persistence after clearing queue 1. Cold, freeze and AI
    /// resumption check first. Aura, conversion, shapeshift, alignment and unconditional state
    /// removal always run.
    fn run_expire(&mut self, unit: UnitId, list: &StatList) {
        match list.expire {
            Expire::NoCallback => return,
            // Clear queue 1 before checking persistence. On removal refresh passive skills and
            // player pet limits.
            Expire::Default => {
                if !self.default_expire(unit, list.state) {
                    return;
                }
                if self.st.rules.native_d2r && list.skill == combat::skill_demons::CONSUME as u32 {
                    self.consume_expired(unit);
                }
                if self.st.rules.native_d2r && list.skill == combat::skill_pet::HEALTH_LINK as u32 {
                    self.expire_health_link(unit, list.state);
                }
            }
            // Resume AI after expiry.
            Expire::ResumeAi => {
                if self.stays_on_death(unit, list.state) {
                    return;
                }
                self.resume_ai_expire(unit, list.state);
            }
            // End the shapeshift.
            Expire::Shapeshift => self.shapeshift_expire(unit, list),
            // Remove curse events and restore monster AI before default expiry.
            Expire::NecCurse => {
                if !self.nec_curse_expire(unit, list.state) {
                    return;
                }
            }
            Expire::NecConvert | Expire::NecShred => self.nec_alignment_expire(unit, list.state),
            // Honor persistence and clear shatter only on a living unit.
            Expire::Cold => {
                if self.stays_on_death(unit, list.state) {
                    return;
                }
                self.set_state(unit, list.state, false);
                if !combat::summon::check_for_mode_zero_death(&*self.st, unit) {
                    self.set_state(unit, STATE_SHATTER, false);
                }
            }
            Expire::Aura => self.on_aura_expire(unit, list.state),
            // Check death persistence before thawing.
            Expire::Freeze => {
                if self.stays_on_death(unit, list.state) {
                    return;
                }
                self.on_freeze_expire(unit, list.state);
            }
            Expire::Conversion => self.on_conversion_expire(unit, list),
            // Concurrent skill cooldowns share a state bit, but expire independently.
            Expire::ClearState if list.state == combat::STATE_COOLDOWN && self.u(unit).states.by_state(list.state).is_some() => return,
            Expire::ClearState => self.set_state(unit, list.state, false),
            Expire::DeathSpawn => return self.on_death_spawn_expire(unit, list),
            Expire::ClearStateSetFlag => self.ass_clear_state_set_flag(unit, list.state),
            Expire::BindChannel => self.bind_expired(unit, list.state),
            Expire::AssConversion => self.on_ass_conversion_expire(unit, list.state),
            // Restore full stamina even if the state persists.
            Expire::ShrineStamina => {
                let ran = self.default_expire(unit, list.state);
                let max = self.u(unit).stat(combat::cstat::MAXSTAMINA);
                self.um(unit).set(combat::cstat::STAMINA, max);
                if !ran {
                    return;
                }
            }
        }
        self.update_anim_speed(unit);
    }

    /// Run default expiry without changing animation speed. Return false when the state persists
    /// after queue 1 is cleared.
    pub(super) fn default_expire(&mut self, unit: UnitId, state: u32) -> bool {
        self.st.combat.sorc.remove_events(unit, 1, state as i32);
        if self.stays_on_death(unit, state) {
            return false;
        }
        self.set_state(unit, state, false);
        self.update_passives_and_pets(unit);
        true
    }

    /// The installed skill rows, empty without a table.
    pub(crate) fn skill_rows(&self) -> &[combat::SkillRow] {
        self.st.combat.rules.as_ref().map_or(&[], |rules| &rules.skills)
    }

    /// Whether `target` holds the Attract state named by the skill table.
    fn attracted(&self, target: UnitId) -> bool {
        const SRV_DO_ATTRACT: i32 = 59;
        let unit = self.u(target);
        match self.st.combat.rules.as_ref().filter(|r| !r.skills.is_empty()) {
            Some(rules) => rules.skills.iter().any(|s| {
                s.srvdofunc == SRV_DO_ATTRACT && u32::try_from(s.auratargetstate).is_ok_and(|state| state > 0 && unit.state(state))
            }),
            None => unit.state(STATE_ATTRACT),
        }
    }

    /// Detach the list, recalculate stats and free it.
    fn remove_stat_list(&mut self, unit: UnitId, index: usize) {
        let list = self.um(unit).states.lists.remove(index);
        self.finish_detach(unit, &list);
    }

    /// Settle vitals and item events for a detached list before its expiry callback.
    fn finish_detach(&mut self, unit: UnitId, list: &StatList) {
        self.reconcile_state_vitals(unit);
        combat::item_events::sync_state_item_events(self.st, unit, list.stat_ids());
        self.run_expire(unit, list);
    }

    /// Rescale current vitals (and monster life regeneration) when attached state lists
    /// change a unit's effective maximum life, mana or stamina.
    pub(crate) fn reconcile_state_vitals(&mut self, unit: UnitId) {
        self.st.reconcile_state_vitals(unit);
    }

    /// Remove active effects before filtering the state bits. A removal callback
    /// can attach a passive list, so restart at the newest list after each one.
    fn remove_death_stat_lists(&mut self, unit: UnitId) {
        use crate::item::statlist::{lflag, unit_type};

        let keep = if self.u(unit).kind == UNIT_MONSTER { states::flag::MON_STAY_DEATH } else { states::flag::PLR_STAY_DEATH };
        while let Some(index) = self.u(unit).states.lists.iter().rposition(|list| {
            list.owner_type != u32::from(unit_type::ITEM)
                && list.flags & (lflag::INACTIVE | lflag::EX | 0x181) == 0
                && !self.st.rules.states.flag(list.state, keep)
        }) {
            self.remove_stat_list(unit, index);
        }
    }

    /// Event 12 removes lists whose expiry frame has arrived.
    fn remove_stat_lists_after_timeout(&mut self, unit: UnitId) {
        let frame = self.now() as i32;
        while let Some(list) = self.um(unit).states.take_expired(frame) {
            self.finish_detach(unit, &list);
        }
    }

    /// The first queued message reserves the unit's place in the room update list.
    fn queue_message(&mut self, unit: UnitId, message: QueuedMsg) {
        self.link_player_for_update(unit);
        let u = self.um(unit);
        u.link_for_update();
        u.queue.push(message);
    }

    /// Broadcast a queued 0xA3 with unit and target IDs for Volcano, Armageddon and finishing moves.
    /// Use type 0 and GUID -1 without a target.
    pub(crate) fn send_unit_message(&mut self, unit: UnitId, target: Option<UnitId>, skill: u16, level: u16, value1: u32, value2: u32, param: u8) {
        let (target_type, target_guid) = target.map_or((UNIT_PLAYER as u8, u32::MAX), |t| (self.u(t).kind as u8, self.u(t).guid));
        let (unit_type, guid) = (self.u(unit).kind as u8, self.u(unit).guid);
        self.queue_message(unit, QueuedMsg::Progressive { param, skill, level, unit_type, guid, target_type, target_guid, value1, value2 });
    }

    /// Expire hover text on event 6.
    fn update_hover_text_expiry(&mut self, unit: UnitId) {
        let Some(expire) = self.u(unit).hover_expire else { return };
        if expire <= self.now() {
            let u = self.um(unit);
            u.hover_expire = None;
            u.link_for_update();
            u.hover_changed = true;
            return;
        }
        self.set_event_kind(unit, EVENT_FREE_HOVER, expire, 0, 0);
    }

    /// Stun the victim for the given duration.
    fn apply_stun(&mut self, attacker: UnitId, frames: i32, victim: UnitId) {
        if frames <= 0 {
            return;
        }
        let mut frames = frames;
        if self.u(victim).kind == UNIT_MONSTER {
            // Roll unique monsters' 90% resistance with the attacker's seed.
            if self.check_monster_type(victim, 8) && (self.um(attacker).seed.draw() % 100) < 0x5a {
                return;
            }
            if self.st.class_rules(victim).class.flag(flag::BOSS) || self.st.class_rules(victim).class.velocity == 0 {
                return;
            }
            // A hireling's stun lasts at most 13 frames.
            frames = if self.merc_type_of(victim) != 0 && frames >= 0xd { 0xd } else { frames.min(0xfa) };
        } else {
            frames = frames.min(0xfa);
        }
        let timeout = (self.now() as i32).wrapping_add(frames);
        match self.u(victim).states.by_state(ai::STATE_STUNNED) {
            None => {
                let (owner_type, owner_guid) = (self.u(attacker).kind, self.u(attacker).guid);
                let mut list = StatList::new(2, timeout, owner_type, owner_guid);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, timeout as u32, 0, 0);
                list.state = ai::STATE_STUNNED;
                list.expire = Expire::Default;
                self.um(victim).states.attach(list);
                self.set_state(victim, ai::STATE_STUNNED, true);
            }
            Some(index) => {
                self.um(victim).states.lists[index].set_timeout(timeout);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, timeout as u32, 0, 0);
            }
        }
    }

    /// Apply cold to the victim.
    pub(crate) fn apply_cold(&mut self, attacker: UnitId, length: i32, victim: UnitId) {
        if length <= 0 {
            return;
        }
        let monster = self.u(victim).kind == UNIT_MONSTER;
        let difficulty = usize::from(self.st.rules.difficulty.min(2));
        let pct = if monster { i32::from(self.st.class_rules(victim).class.cold_effect[difficulty]) } else { -0x32 };
        if pct == 0 {
            return;
        }
        let mut length = length;
        if monster && pct < 0 && self.st.rules.cold_divisor != 0 {
            length /= self.st.rules.cold_divisor;
        }
        let length = length.max(1);
        let expire = (self.now() as i32).wrapping_add(length);
        match self.u(victim).states.by_state(STATE_COLD) {
            None => {
                self.set_state(victim, STATE_COLD, true);
                let (owner_type, owner_guid) = (self.u(attacker).kind, self.u(attacker).guid);
                let mut list = StatList::new(2, expire, owner_type, owner_guid);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, expire as u32, 0, 0);
                list.state = STATE_COLD;
                list.expire = Expire::Cold;
                for id in [stat::VELOCITYPERCENT, stat::ATTACKRATE, stat::OTHER_ANIMRATE] {
                    list.set_stat(id, pct, 0);
                }
                self.um(victim).states.attach(list);
                self.update_anim_speed(victim);
            }
            Some(index) if self.u(victim).states.lists[index].timeout < expire => {
                self.um(victim).states.lists[index].set_timeout(expire);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, expire as u32, 0, 0);
            }
            Some(_) => {}
        }
        let roll = self.um(victim).seed.draw() % 100;
        let shatter = (roll as i32) < 0x14 && monster && !self.st.class_rules(victim).class.flag2(flag::DEAD_COL);
        self.set_state(victim, STATE_SHATTER, shatter);
    }

    /// Dispatch area timers for monsters and players.
    fn on_timer(&mut self, unit: UnitId, kind: u8, arg1: i32, arg2: i32) {
        if self.u(unit).kind == UNIT_PLAYER {
            match kind {
                EVENT_MODE_CHANGE => self.player_mode_event(unit, arg1, arg2),
                EVENT_END_ANIM => self.player_end_anim(unit),
                // Remove expired player stat lists.
                EVENT_REMOVE_STATE => self.remove_stat_lists_after_timeout(unit),
                combat::aura::EVENT_PERIODIC_SKILLS => self.periodic_skills_callback(unit, arg1, arg2),
                combat::aura::EVENT_PERIODIC_STATS => self.periodic_stats_callback(unit, arg1, arg2),
                // Tick Hurricane and Armageddon.
                combat::skill_druid::EVENT_ACTIVE_STATE => self.state_active_callback(unit, arg1, arg2),
                _ => {}
            }
            return;
        }
        // Non-forced kinds are skipped while frozen outside mode-zero death.
        let always = matches!(kind, 3 | 4 | 5 | 8 | 12);
        if !always && self.u(unit).state(STATE_FREEZE) && !self.u(unit).dead() {
            return;
        }
        match kind {
            EVENT_MODE_CHANGE => self.mode_update(unit),
            EVENT_END_ANIM => self.end_animation(unit),
            EVENT_AI_THINK => self.execute_ai(unit),
            EVENT_STAT_REGEN => self.regen_and_poison_decreaser(unit),
            EVENT_FREE_HOVER => self.update_hover_text_expiry(unit),
            EVENT_REMOVE_STATE => self.remove_stat_lists_after_timeout(unit),
            // Tick Uber Diablo's Armageddon.
            combat::skill_druid::EVENT_ACTIVE_STATE => self.state_active_callback(unit, arg1, arg2),
            combat::aura::EVENT_PERIODIC_SKILLS => self.periodic_skills_callback(unit, arg1, arg2),
            combat::aura::EVENT_PERIODIC_STATS => self.periodic_stats_callback(unit, arg1, arg2),
            combat::summon::EVENT_UMOD => self.umod_event(unit),
            // Clear target overrides from Attract or Confuse.
            combat::skill_nec::EVENT_AI_RESET => self.clear_switch_ai(unit),
            _ => {}
        }
    }

    // ---- AI ----

    /// Run the monster's AI decision.
    fn execute_ai(&mut self, unit: UnitId) {
        let Some(mut monster) = self.u(unit).ai.clone() else { return };
        monster.mode = self.u(unit).mode;
        monster.seed = self.u(unit).seed.clone();
        monster.flags = self.mon_sync_flag_out(unit, monster.flags);
        let outcome = ai_view::execute(self, unit, &mut monster);
        // A departure can release the unit during its own think. Do not restore its AI copy.
        if self.u(unit).kind == inactive::UNIT_FREED {
            return;
        }
        self.mon_sync_flag_in(unit, monster.flags);
        let frame = self.now();
        let u = self.um(unit);
        // A relocation during the decision can have detached the live unit.
        monster.vision = u.ai.as_mut().and_then(|ai| ai.vision.take());
        u.seed = monster.seed.clone();
        u.ai = Some(monster);
        if let ai::AiOutcome::Unported(what) = outcome {
            self.log(Event::Unported { frame, unit, what });
        }
    }

    /// Special endings dispatch AI in place. Ordinary movement enters Neutral before thinking,
    /// and other endings schedule AI through the Neutral transition.
    pub(crate) fn end_of_frame_ai_dispatch(&mut self, unit: UnitId) {
        if self.u(unit).dead() {
            return;
        }
        if thinks_in_current_mode(&self.st.class_rules(unit).class, self.u(unit).mode) {
            self.on_timer(unit, EVENT_AI_THINK, 0, 0);
            return;
        }
        if matches!(self.u(unit).mode, mode::WALK | mode::RUN) {
            if self.u(unit).path.walk_timer {
                self.remove_kind(unit, EVENT_MODE_CHANGE);
            }
            self.set_anim_mode(unit, mode::NEUTRAL);
            self.on_timer(unit, EVENT_AI_THINK, 0, 0);
            return;
        }
        // Clear uninterruptible status and stop if that kills the unit. Otherwise clear the skill
        // and enter Neutral with a valid external target. Self-targeted animations reset SP1.
        if self.u(unit).state(STATE_UNINTERRUPTABLE) {
            self.set_uninterruptable_state(unit, false);
            if self.u(unit).dead() {
                return;
            }
        }
        self.mon_clear_current_skill(unit);
        let target = self.get_target_ex(unit);
        let change = ModeChange { mode: mode::NEUTRAL, target, x: 0, y: 0, path_type: Some(PATH_TYPE_NONE) };
        self.lifecycle_transition(unit, change, true);
    }

    /// Carrion Birds, Gloams, Desert Wings and Dwellers can also wake in other living modes.
    fn can_wake_in_room(&self, unit: UnitId) -> bool {
        match self.u(unit).mode {
            mode::NEUTRAL => true,
            mode::DEAD | mode::DEATH => false,
            _ => matches!(self.st.class_rules(unit).class.base_id, 110 | 118 | 136 | 247),
        }
    }

    /// Schedule the room's first AI decision two frames ahead.
    pub(crate) fn reschedule_think(&mut self, unit: UnitId) {
        self.remove_kind(unit, EVENT_AI_THINK);
        if self.can_wake_in_room(unit) {
            let frame = self.now() + 2;
            self.set_event_kind(unit, EVENT_AI_THINK, frame, 0, 0);
        }
    }

    /// A monster placed dead starts its lifecycle before any spawn modifiers are installed.
    /// The Dead transition cancels the room wake and stamps the corpse. Placement also
    /// changes the path itself so later collision updates use the corpse footprint.
    fn place_dead_monster(&mut self, unit: UnitId) {
        let (x, y) = self.u(unit).pos;
        self.um(unit).mode = mode::DEAD;
        self.set_velocity_and_transition(unit, x, y);
        if !self.st.class_rules(unit).class.flag2(flag::DEAD_COL) {
            let st = &mut *self.st;
            if let Some(path) = st.units[unit as usize].path.dynamic.as_mut() {
                path.remove_unit_collision(&mut st.map);
                path.collision_pattern = PATTERN_SMALL_NO_PRESENCE;
                path.change_collision_type(&mut st.map, 0x8000);
            }
        }
    }

    /// Neutral spawns that skip the initial mode transition still target their placement
    /// cell. Leave the saved destination and path points empty until movement starts.
    fn set_neutral_spawn_target(&mut self, unit: UnitId) {
        let u = self.um(unit);
        if let Some(path) = u.path.dynamic.as_mut() {
            path.set_sp1(u.pos.0 as u16, u.pos.1 as u16);
        }
    }

    /// Restore base velocity, update animation speed and restart the current mode toward the target
    /// point.
    pub(crate) fn set_velocity_and_transition(&mut self, unit: UnitId, x: i32, y: i32) {
        let velocity = i32::from(self.st.class_rules(unit).class.velocity) << 8;
        if let Some(path) = self.um(unit).path.dynamic.as_mut() {
            path.set_velocities(velocity);
        }
        self.update_anim_speed(unit);
        let mode = self.u(unit).mode;
        self.lifecycle_transition(unit, ModeChange { x, y, ..ai::init_mode_change(mode) }, true);
    }

    // ---- modes ----

    /// Drop pending attacks and restart animation in the new mode.
    fn change_anim_mode(&mut self, unit: UnitId, anim_mode: u32) {
        self.um(unit).combat_queue.clear();
        self.set_anim_mode(unit, anim_mode);
    }

    /// Restarting Neutral on a monster leaves any pending room update untouched.
    fn set_anim_mode(&mut self, unit: UnitId, anim_mode: u32) {
        let frame = self.now();
        let changed = self.u(unit).mode != anim_mode;
        if changed {
            self.um(unit).mode = anim_mode;
            // A restart keeps temporary skill modifiers. A new mode must resolve its
            // transform and animation speed without the previous mode's lists.
            self.free_temp_lists(unit);
            // Mode changes discard both velocity lists. The player form adds its class bonus
            // before animation setup, and the path can supply a further modifier afterward.
            let bonus = if matches!(anim_mode, mode::RUN | mode::KNOCKBACK) {
                self.mon_player_form(unit)
                    .and_then(|class| self.st.combat.rules.as_ref()?.classes.get(class as usize))
                    .and_then(|row| combat::shapeshift::run_velocity_bonus(row.walk_velocity, row.run_velocity))
            } else {
                None
            };
            let u = self.um(unit);
            u.velocity_list = 0;
            u.form_run_bonus = bonus.unwrap_or(0);
        }
        let u = self.um(unit);
        if changed || u.kind != UNIT_MONSTER || anim_mode != mode::NEUTRAL {
            u.request_mode_update();
        }
        if let Some(ai) = u.ai.as_mut() {
            ai.mode = anim_mode;
        }
        self.init_anim_frame(unit);
        self.log(Event::Mode { frame, unit, mode: anim_mode });
    }

    /// Resolve playback from the current mode and active transform without announcing another mode change.
    fn init_anim_frame(&mut self, unit: UnitId) {
        let anim_mode = self.u(unit).mode;
        let form = self.mon_player_form_anim(unit, anim_mode);
        let player_form = form.is_some();
        let initial = match form {
            Some(form) => AnimState::init(form.record, form.speed),
            // A monster sequence starts at one row per tick before the skill selects its rate.
            None => AnimState::init(monster_anim_record(self.st.class_rules(unit), anim_mode), 0x100),
        };
        self.um(unit).anim = initial;
        if anim_mode == combat::mon_skill::MODE_SEQUENCE {
            self.mon_init_sequence(unit);
        }
        if !player_form {
            self.update_monster_playback(unit);
        }
        self.update_path_velocity(unit);
    }

    /// Enter Neutral mode.
    fn start_neutral(&mut self, unit: UnitId) -> i32 {
        self.change_anim_mode(unit, mode::NEUTRAL);
        self.schedule_neutral_think(unit);
        1
    }

    fn schedule_neutral_think(&mut self, unit: UnitId) {
        let frame = self.now();
        if self.timers.pending(TimerFamily::Monster, unit, EVENT_AI_THINK) > frame as i32 {
            return;
        }
        if self.u(unit).state(ai::STATE_STUNNED) {
            self.set_event_kind(unit, EVENT_AI_THINK, frame + 0x2D, 0, 0);
            return;
        }
        let d = usize::from(self.st.rules.difficulty.min(2));
        let delay = i32::from(self.st.class_rules(unit).class.aidel[if self.st.rules.multiplayer { d } else { 0 }]);
        let delay = if delay <= 0 { 0xF } else { delay };
        self.set_event_kind(unit, EVENT_AI_THINK, frame + delay as u32, 0, 0);
    }

    /// Equip once after skills and properties, before class AI can draw or read stats.
    pub(crate) fn finish_monster_init(&mut self, monster: NewMonster) -> UnitId {
        let NewMonster { id: unit, level, origin, colossal_restore } = monster;
        if let Some(origin) = origin {
            self.equip_population_items(unit, origin.equipment);
        } else {
            self.equip_summon_items(None, unit, level, level, true);
            if self.st.class_rules(unit).class.base_id == combat::summon::CLASS_FIRE_GOLEM {
                self.init_umods(unit, combat::summon::UMOD_CORPSE_EXPLODE_FIXED, false);
            }
        }
        // A returning participant takes over its previous slot in restore_monster.
        if !colossal_restore {
            self.register_colossal_ancient(unit);
        }
        ai_view::attach_ai(self, unit, 0);
        unit
    }

    /// Clear the current skill before requesting Neutral. Leave a unit flagged dead outside its
    /// death modes in place.
    fn request_neutral(&mut self, unit: UnitId, anim_mode: u32) {
        self.mon_clear_current_skill(unit);
        if anim_mode != mode::DEATH && anim_mode != mode::DEAD && combat::summon::check_for_mode_zero_death(&*self.st, unit) {
            return;
        }
        self.start_neutral(unit);
    }

    /// Rebuild the flag-1 list for the requested mode before mode-start modifiers run.
    pub(crate) fn recalculate_combat_stats(&mut self, unit: UnitId, anim_mode: u32) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        let rules = self.st.class_rules(unit).clone();
        let (pet_min, pet_max, pet_th) = self.pet_skill_damage(unit, &rules.class);
        self.um(unit).combat.clear();
        let level = self.u(unit).stat(stat::LEVEL);
        let bonus = if rules.expansion && rules.difficulty > 0 && AiHost::alignment(self, unit) == 0 {
            // Alignment can change after spawn. The stored count stays fixed, and the
            // bonus in 128ths is the same at eight and nine players.
            match self.u(unit).stat(stat::MONSTER_PLAYERCOUNT) {
                ..=1 => 0,
                n @ 2..=8 => (n - 1) * 8,
                n => n.wrapping_mul(8).wrapping_sub(16),
            }
        } else {
            0
        };
        let scale = |value: i32| value.wrapping_add(value.wrapping_mul(bonus) / 128);

        let (flags, pick): (u32, fn(&LevelScaled) -> (i32, i32)) = match anim_mode {
            5 => (0x10, |s| s.a2),
            7 | 8 => (0x20, |s| s.s1),
            _ => (8, |s| s.a1),
        };
        let scaled = level_scaled(&rules, rules.multiplayer, level, flags);
        let (base_min, base_max) = pick(&scaled);
        let mut min = base_min.wrapping_add(pet_min);
        let mut max = base_max.wrapping_add(pet_max);
        let mut tohit = scaled.th.wrapping_add(pet_th);
        if !rules.expansion && rules.difficulty > 0 && rules.class.align != 1 {
            min = min * 10 / 12;
            max = max * 10 / 12;
            tohit = tohit * 10 / 15;
        }
        let u = self.um(unit);
        u.set_combat(stat::MINDAMAGE, scale(min));
        u.set_combat(stat::MAXDAMAGE, scale(max));
        u.set_combat(stat::TOHIT, scale(tohit));

        let d = usize::from(rules.difficulty.min(2));
        for (i, &mode) in rules.class.el_mode.iter().enumerate() {
            if mode == 0 || u32::from(mode) != anim_mode {
                continue;
            }
            let chance = u32::from(rules.class.el_pct[i][d]);
            if chance == 0 || (chance < 100 && u.seed.draw_below(100) >= chance) {
                continue;
            }
            // These are masks 0x40, 0x41 and 0x42. Only the trigger varies by slot.
            let elem = level_scaled(&rules, rules.multiplayer, level, 0x40 + i as u32);
            u.set_combat_element(rules.class.el_type[i], scale(elem.el.0), scale(elem.el.1), scale(elem.el_dur));
        }
    }

    /// Run a monster mode transition.
    fn lifecycle_transition(&mut self, unit: UnitId, change: ModeChange, reset: bool) -> i32 {
        if self.u(unit).kind != UNIT_MONSTER {
            return 0;
        }
        // Clear the current skill while preserving the AI's selection.
        self.mon_init_mode_change(unit);
        if !combat::summon::check_for_mode_zero_death(&*self.st, unit) {
            // Restore unit collision.
            let st = &mut self.st;
            if let Some(path) = st.units[unit as usize].path.dynamic.as_ref() {
                path.add_unit_collision(&mut st.map);
            }
        }
        let current = self.u(unit).mode;
        if current != mode::NEUTRAL {
            set_ai_state_wrapped(self.um(unit), current as i32);
        }
        if change.mode != GET_HIT {
            let target = change.target.and_then(|id| {
                if let Some(slot) = id.checked_sub(ai_view::OBJECT_BASE) {
                    let object = self.st.ai.objects.get(slot as usize)?;
                    return Some(TargetRef { kind: UnitKind::Object, id: object.guid });
                }
                self.st.units.get(id as usize)?.path_target_ref()
            });
            let u = self.um(unit);
            u.target = target.filter(|t| t.kind != UnitKind::Object).map(|t| t.id);
            if let Some(path) = u.path.dynamic.as_mut() {
                match target {
                    Some(target) => path.set_target(Some(target)),
                    None => path.set_sp1(change.x as u16, change.y as u16),
                }
                path.set_distance(0x14);
            }
            // Select the animation variant with both type fields left at zero.
            let class = &self.st.class_rules(unit).class;
            let initial = if has_anim_mode_sequence(class, change.mode) { PATH_TYPE_BEST } else { PATH_TYPE_NONE };
            let path_type = change.path_type.unwrap_or(initial);
            self.add_game_path_count(unit, path_type, 0, 0);
            self.recalculate_combat_stats(unit, change.mode);
            self.umod_dispatch(unit, combat::umod::UmodPhase::ModeStart);
        }
        let mut result = self.mode_start(unit, change.mode);
        let has_start = result >= 0;
        if result == 0 {
            self.mon_clear_current_skill(unit);
            if change.mode != mode::DEATH && change.mode != mode::DEAD && combat::summon::check_for_mode_zero_death(&*self.st, unit) {
                return 1;
            }
            self.start_neutral(unit);
        } else if result < 0 {
            // Without a start handler, request Neutral and report failure.
            self.request_neutral(unit, change.mode);
            result = 0;
        }
        // Death can strip a player-form transform after the mode change. Use the surviving
        // form's animation and frame count when arming the end event.
        if has_start && self.u(unit).mode == mode::DEATH {
            self.init_anim_frame(unit);
        }
        if result >= 0 {
            // Apply the path velocity percentage.
            self.set_velocity_percent(unit);
        }
        if has_start {
            self.umod_dispatch(unit, combat::umod::UmodPhase::ModeChange);
        }
        let actual = self.u(unit).mode;
        if reset && change.mode == actual {
            self.mon_clear_current_skill(unit);
        }
        // Cancel animation timers.
        self.remove_kind(unit, EVENT_MODE_CHANGE);
        self.remove_kind(unit, EVENT_END_ANIM);
        let row = self.mode_row(unit, actual);
        if matches!(row, mode::WALK | mode::RUN) {
            // Register once at movement start so the newest path steps first,
            // including relative to a rider's follow callback.
            self.um(unit).path.walk_timer = true;
            self.set_event_kind(unit, EVENT_MODE_CHANGE, u32::MAX, 0, 0);
        } else if schedules_events(row) && has_anim_mode_sequence(&self.st.class_rules(unit).class, actual) {
            // Schedule per-frame mode updates.
            self.set_event_kind(unit, EVENT_MODE_CHANGE, u32::MAX, 0, 0);
        } else if schedules_events(row) {
            let bonus = self.mon_player_form_anim(unit, actual).map_or(0, |form| form.frame_bonus);
            self.setup_anim_events(unit, bonus);
        }
        if actual == GET_HIT
            && let Some(path) = self.um(unit).path.dynamic.as_mut()
        {
            path.set_path_type(0);
            path.overwrite_dist_and_max(0);
        }
        result
    }

    /// [`mode_table_row`] of the unit's class.
    fn mode_row(&self, unit: UnitId, anim_mode: u32) -> u32 {
        let class = &self.st.class_rules(unit).class;
        mode_table_row(self.u(unit).class_id, class.spl_get_mode_chart, anim_mode)
    }

    fn setup_anim_events(&mut self, unit: UnitId, frame_bonus: u32) {
        let now = self.now();
        let mut anim = self.u(unit).anim.clone();
        let mut armed = Vec::new();
        anim::setup_anim_timer_events(&mut anim, now, frame_bonus, |kind, frame, a1, a2| armed.push((kind, frame, a1, a2)));
        self.um(unit).anim = anim;
        for (kind, frame, a1, a2) in armed {
            self.set_event_kind(unit, kind, frame, a1, a2);
        }
    }

    /// Start the current mode. Return -1 if it has no start handler.
    fn mode_start(&mut self, unit: UnitId, anim_mode: u32) -> i32 {
        match self.mode_row(unit, anim_mode) {
            mode::DEATH => self.on_death_dispatch(unit),
            mode::NEUTRAL => self.start_neutral(unit),
            mode::WALK | mode::RUN => self.start_moving(unit, anim_mode),
            GET_HIT => {
                // Start hit recovery.
                let u = self.u(unit);
                if u.mode == mode::DEATH || u.mode == 12 {
                    return 1;
                }
                if self.st.class_rules(unit).class.mdt[0] & (1 << 3) == 0 {
                    return 0;
                }
                self.change_anim_mode(unit, GET_HIT);
                1
            }
            BLOCK => {
                self.change_anim_mode(unit, anim_mode);
                1
            }
            mode::ATTACK1 | mode::ATTACK2 | 7 | 8 | 9 | 16..=20 => self.mon_start_attack_or_skill(unit, anim_mode),
            10 => self.mon_start_skill3(unit),
            11 => self.mon_start_skill4(unit),
            combat::mon_skill::MODE_SEQUENCE => self.mon_start_sequence(unit),
            KNOCKBACK => self.start_knockback(unit),
            mode::DEAD => {
                // Enter the final dead mode.
                if self.u(unit).mode != mode::DEATH {
                    self.on_death(unit);
                }
                self.change_anim_mode(unit, mode::DEAD);
                1
            }
            _ => -1,
        }
    }

    /// Walking and running require a nonempty path. Clear pending combat before changing mode.
    fn start_moving(&mut self, unit: UnitId, anim_mode: u32) -> i32 {
        let points = self.u(unit).path.dynamic.as_ref().map_or(0, |p| p.points);
        if points == 0 {
            return 0;
        }
        self.change_anim_mode(unit, anim_mode);
        1
    }

    /// Require hit recovery and knockback support. Outside Death, calculate a type-8 path with
    /// distance parameter 5, or 10 for sand leapers; a monster without a dynamic path cannot be
    /// knocked back.
    fn start_knockback(&mut self, unit: UnitId) -> i32 {
        let class = &self.st.class_rules(unit).class;
        if !class.mdt_flag(3) || !class.mdt_flag(0xd) {
            return 0;
        }
        if self.u(unit).mode != mode::DEATH {
            let distance = if class.base_id == SAND_LEAPER { 10 } else { 5 };
            let calculated = try_with_dynamic_path(self.st, unit, |path, env| {
                path.set_path_type(8);
                path.set_dist(distance);
                path.calculate_path(env, false);
            });
            if calculated.is_none() {
                return 0;
            }
            self.change_anim_mode(unit, KNOCKBACK);
        }
        1
    }

    /// Finish knockback.
    fn end_knockback(&mut self, unit: UnitId) {
        if let Some(path) = self.um(unit).path.dynamic.as_mut() {
            path.restore_velocity_and_path_type();
        }
        let now = self.now();
        let class = &self.st.class_rules(unit).class;
        if !class.mdt_flag(3) {
            self.set_event_kind(unit, EVENT_AI_THINK, now + 1, 0, 0);
            return;
        }
        if class.base_id == SAND_LEAPER {
            let delay = if self.u(unit).state(ai::STATE_STUNNED) { 0x2d } else { 0xf };
            self.set_event_kind(unit, EVENT_AI_THINK, now + delay, 0, 0);
            return;
        }
        // Clear the current skill for the transition.
        self.um(unit).last_hit_class = 0xa0;
        let change = ModeChange { mode: GET_HIT, target: None, x: 0, y: 0, path_type: None };
        self.lifecycle_transition(unit, change, true);
    }

    /// Configure movement and count the resulting path points.
    fn add_game_path_count(&mut self, unit: UnitId, mut path_type: i32, mut steps: u8, mut velocity: i32) {
        let params = &mut self.um(unit).path;
        if params.override_type != 0 {
            path_type = params.override_type;
        }
        if params.override_velocity != 0 {
            velocity = params.override_velocity;
        }
        if params.override_steps != 0 {
            steps = params.override_steps;
        }
        params.override_type = 0;
        params.override_velocity = 0;
        params.override_steps = 0;
        if path_type == PATH_TYPE_NONE {
            velocity = 0;
        } else {
            if steps == 0 {
                steps = 5;
            }
            if path_type == PATH_TYPE_BEST {
                path_type = 13;
            }
            self.get_path_count(unit, path_type, steps);
        }
        self.um(unit).path.velocity = velocity;
    }

    /// Apply the step limit and target cache before pathfinding. Retry direct approaches with wall
    /// following.
    fn get_path_count(&mut self, unit: UnitId, path_type: i32, steps: u8) {
        let u = self.um(unit);
        let Some(path) = u.path.dynamic.as_mut() else { return };
        path.overwrite_dist_and_max(steps);
        let current = (path.target_unit, path.target[0], path.target[1]);
        if current != u.path.last_target {
            u.path.last_target = current;
        }
        let points = with_dynamic_path(&mut self.st, unit, |path, env| {
            path.set_path_type(path_type);
            path.calculate_path(env, false);
            if path.points == 0 && matches!(path_type, 2 | 7 | 9 | 13) {
                path.set_path_type(0xf);
                path.calculate_path(env, false);
                return -1;
            }
            path.points
        });
        if points != 0 {
            // Queue a room update.
            self.um(unit).request_mode_update();
        }
    }

    /// Copy path velocity to the percentage modifier on list 0x4000 and refresh animation speed.
    fn set_velocity_percent(&mut self, unit: UnitId) {
        let velocity = self.u(unit).path.velocity;
        if velocity == 0 {
            return;
        }
        self.um(unit).velocity_list = velocity;
        self.update_path_velocity(unit);
    }

    /// Knockback uses 0x1000. Other moving modes scale base walk speed by the adjusted velocity
    /// percentage with a minimum of 25%.
    fn update_path_velocity(&mut self, unit: UnitId) {
        if let Some(form) = self.mon_player_form_anim(unit, self.u(unit).mode) {
            let u = self.um(unit);
            if let (Some(velocity), Some(path)) = (form.velocity, u.path.dynamic.as_mut()) {
                path.set_velocities(velocity);
                u.anim.speed = form.speed;
            }
            return;
        }
        let u = self.u(unit);
        let (_, update) = anim::monster_anim_speed(&self.st.class_rules(unit).class, u.mode, &u.anim.record, self.monster_speed_stats(unit));
        if let (anim::RateUpdate::Velocity(velocity), Some(path)) = (update, self.um(unit).path.dynamic.as_mut()) {
            path.set_velocities(velocity);
        }
    }

    /// Walk and Run dispatch AI immediately when the path ends.
    fn walk_step(&mut self, unit: UnitId) {
        if self.u(unit).mode == mode::WALK {
            self.mon_walk_trails(unit);
        }
        if self.mon_process_unit_movement(unit) == 2 {
            self.end_of_frame_ai_dispatch(unit);
        }
    }

    /// Dispatch the current mode's update handler.
    fn mode_update(&mut self, unit: UnitId) {
        match self.mode_row(unit, self.u(unit).mode) {
            mode::ATTACK1 | mode::ATTACK2 | 7 | 8 | 9 | 16..=20 => self.mon_process_skill_cast(unit),
            10 => self.mon_update_skill3(unit),
            // Cancel the mode change timer.
            11 => self.remove_kind(unit, EVENT_MODE_CHANGE),
            combat::mon_skill::MODE_SEQUENCE => self.mon_update_skill_cast_animation(unit),
            // A dying Sand Leaper keeps moving and turns Dead at the end of its frame cycle.
            mode::DEATH if self.st.class_rules(unit).class.base_id == SAND_LEAPER => {
                self.mon_process_unit_movement(unit);
                self.mon_advance(unit);
                if anim::is_at_end_of_frame_cycle(&self.u(unit).anim) {
                    self.change_anim_mode(unit, mode::DEAD);
                }
            }
            // Any other dying monster turns Dead at its first death update; the unit event 0xD
            // belongs to the end of the death animation (`handle_special_end_death`).
            mode::DEATH => self.change_anim_mode(unit, mode::DEAD),
            mode::WALK | mode::RUN if self.u(unit).path.walk_timer => self.walk_step(unit),
            KNOCKBACK => {
                // The path can stop before the knockback animation finishes.
                self.mon_process_unit_movement(unit);
                self.mon_advance(unit);
                if anim::is_at_end_of_frame_cycle(&self.u(unit).anim) {
                    self.end_knockback(unit);
                }
            }
            mode::NEUTRAL | GET_HIT | BLOCK | mode::DEAD | mode::WALK | mode::RUN => {}
            other => self.request_neutral(unit, other),
        }
    }

    /// Run the current mode's end handler.
    fn end_animation(&mut self, unit: UnitId) {
        if self.trapped_soul_row(unit, self.u(unit).mode) {
            self.end_trapped_soul(unit);
            return;
        }
        match self.mode_row(unit, self.u(unit).mode) {
            GET_HIT | mode::ATTACK1 | mode::ATTACK2 | BLOCK | 7 | 8 | 9 | 16..=20 | combat::mon_skill::MODE_SEQUENCE => {
                self.end_of_frame_ai_dispatch(unit)
            }
            // No end action.
            10 => {}
            KNOCKBACK => self.end_knockback(unit),
            mode::DEATH => self.handle_special_end_death(unit),
            other => self.request_neutral(unit, other),
        }
    }

    /// Enter Dead and fire event 0xD before special death handling. Case 1 transforms into the first
    /// minion class, such as a Fetish Shaman becoming a Fetish. Case 2 kills the stored owner.
    pub(crate) fn handle_special_end_death(&mut self, unit: UnitId) {
        self.change_anim_mode(unit, mode::DEAD);
        self.dispatch_sorc_events(0xD, unit, combat::skill_sor::Other::None, None);
        match self.st.class_rules(unit).class.spl_end_death {
            1 => {
                self.end_death_into_minion(unit);
            }
            2 => {
                if let Some(owner) = AiHost::unit_owner(self, unit).filter(|&o| self.u(o).kind == UNIT_MONSTER) {
                    self.kill_monster_by(owner, None, true);
                }
            }
            _ => {}
        }
    }

    /// A hostile dying Siege Beast lets its rider cast its first skill at the nearest free cell in
    /// the same room (mask 0x3C01). If no cell is free or the cast fails, the rider dies.
    fn owner_cast_or_die(&mut self, unit: UnitId) {
        let Some(owner) = AiHost::unit_owner(self, unit).filter(|&o| self.u(o).kind == UNIT_MONSTER) else { return };
        let (pos, room) = (self.u(owner).pos, self.u(owner).room.map(|r| r as usize));
        let mut at = [pos.0, pos.1];
        let size = size_x(self.st, self.u(owner));
        let free = crate::world::free_coords::with_neighbour_rooms(&self.st.map, room, &mut at, size, 0x3C01, false).is_some();
        let ai = &self.st.class_rules(owner).ai;
        let (skill, skill_mode) = (i32::from(ai.skills[0]), u32::from(ai.sk_mode[0]));
        if AiHost::alignment(self, unit) == 0 && free && self.server_unit_cast_skill(owner, skill_mode, skill, (at[0], at[1])) {
            self.remove_kind(owner, EVENT_AI_THINK);
            return;
        }
        self.kill_monster_by(owner, None, true);
    }

    /// Trapped Souls use special end callbacks for attacks (row 0x12) and skills (row 0x13). Other
    /// class overrides return to normal AI dispatch.
    fn trapped_soul_row(&self, unit: UnitId, anim_mode: u32) -> bool {
        const TRAPPED_SOUL1: i32 = 403;
        let u = self.u(unit);
        u.kind == UNIT_MONSTER
            && u.class_id == TRAPPED_SOUL1
            && self.st.class_rules(unit).class.spl_get_mode_chart != 0
            && matches!(anim_mode, mode::ATTACK1 | mode::ATTACK2 | 8 | 9)
    }

    /// Both Trapped Soul endings clear the skill, restart Skill1 on the current target using its
    /// movement flag and think immediately unless frozen and alive.
    fn end_trapped_soul(&mut self, unit: UnitId) {
        self.mon_clear_current_skill(unit);
        let target = self.get_target_ex(unit);
        let change = ModeChange { mode: 8, target, x: 0, y: 0, path_type: None };
        self.lifecycle_transition(unit, change, true);
        if self.u(unit).state(STATE_FREEZE) && !combat::summon::check_for_mode_zero_death(&*self.st, unit) {
            return;
        }
        self.execute_ai(unit);
    }

    /// Without a skill or sequence, attack and resolve the queued hit.
    fn process_skill_cast(&mut self, unit: UnitId) {
        // A player can leave between attack start and the hit roll.
        let Some(target) = self.get_target_ex(unit) else { return };
        let mut damage = Damage::default();
        let expansion = i32::from(self.st.rules.expansion);
        damage.result_flags = hit::calculate_hit_check(self, unit, target, 0, 0, expansion);
        self.calculate_and_apply_damage(unit, target, &mut damage, 0x80);
        self.process_combat_queue_entry(unit, target);
    }

    // ---- combat ----

    /// Calculate and apply attack damage.
    fn calculate_and_apply_damage(&mut self, attacker: UnitId, target: UnitId, damage: &mut Damage, scale: u8) {
        if self.u(target).kind == UNIT_PLAYER && self.u(target).god_mode {
            zero_player_damage(damage);
        } else if damage.result_flags & 0x8380 == 0 && damage.result_flags & 1 != 0 {
            if damage.hit_flags & 2 == 0 {
                damage::calculate_offensive_damage(self, attacker, target, damage, 0, scale);
            }
            defense::apply_defensive_reduction(self, attacker, target, damage);
            let mut total = damage
                .pois
                .wrapping_add(damage.cold)
                .wrapping_add(damage.mag)
                .wrapping_add(damage.ltng)
                .wrapping_add(damage.fire)
                .wrapping_add(damage.phys);
            if self.u(attacker).kind == UNIT_MONSTER {
                total = total.wrapping_add(damage.life_leech);
            }
            if (total & !0xFF) > (self.u(target).stat(stat::HITPOINTS) & !0xFF) {
                damage.result_flags |= 2;
            }
        }
        let kind = self.u(target).kind;
        if kind == UNIT_MONSTER || kind == UNIT_PLAYER {
            // Lookups take the first match. An action-frame roll precedes any startup
            // entry for the same victim, including accumulated form damage.
            self.um(attacker).combat_queue.insert(0, CombatEntry { target, damage: damage.clone() });
        }
    }

    /// Resolve the queued hit for this attacker and victim.
    ///
    /// A landed hit applies its damage, then wears the attacker's weapon and one armour piece
    /// of the victim ([`Self::reduce_equipment_durability`]).
    fn process_combat_queue_entry(&mut self, attacker: UnitId, victim: UnitId) {
        self.resolve_combat_queue_entry(attacker, victim);
    }

    /// Report whether damage landed before any on-hit events mutate the result.
    fn resolve_combat_queue_entry(&mut self, attacker: UnitId, victim: UnitId) -> bool {
        let mut landed = false;
        let Some(index) = self.u(attacker).combat_queue.iter().position(|e| e.target == victim) else { return false };
        let mut damage = self.u(attacker).combat_queue[index].damage.clone();
        let range = if self.u(attacker).kind == UNIT_MONSTER { 3 } else { 1 };
        if HitHost::in_melee_range(self, attacker, victim, range) {
            // Swing events require the melee flag on misses too.
            damage.hit_flags |= 0x20;
            if damage.result_flags & 1 != 0 {
                let kind = self.u(attacker).kind;
                if (kind == UNIT_MONSTER && self.u(attacker).mode == mode::DEATH)
                    || (kind == UNIT_PLAYER && self.u(attacker).mode == combat::pmode::DEATH)
                {
                    return landed;
                }
                self.apply_damage_to_unit(attacker, victim, &mut damage, false);
                if !self.u(victim).god_mode {
                    if damage.overlay > 0 {
                        self.set_unit_overlay(victim, damage.overlay);
                    }
                    if damage.hit_class & 0xF == 0 {
                        damage.hit_class |= self.hit_class_of(attacker);
                    }
                    self.reduce_equipment_durability(victim, attacker);
                    landed = true;
                }
            }
            {
                use combat::skill_sor::Other;
                self.dispatch_sorc_events(7, attacker, Other::Unit(victim), Some(&mut damage));
                self.dispatch_sorc_events(3, victim, Other::Unit(attacker), Some(&mut damage));
            }
            if damage.result_flags & 1 != 0 {
                // An attacker that died in the events leaves the entry queued.
                let kind = self.u(attacker).kind;
                if (kind == UNIT_MONSTER && self.u(attacker).mode == mode::DEATH)
                    || (kind == UNIT_PLAYER && self.u(attacker).mode == combat::pmode::DEATH)
                {
                    return landed;
                }
                self.apply_reflected_damage(attacker, victim, &damage);
            }
            self.get_hit_calculation(attacker, victim, &mut damage);
            let frame = self.now();
            self.log(Event::Hit {
                frame,
                attacker,
                victim,
                result: damage.result_flags,
                damage: damage.dmg_total,
                hit_class: damage.hit_class,
            });
        }
        self.um(attacker).combat_queue.retain(|entry| entry.target != victim);
        landed
    }

    /// The thorns of the victim of a landed melee hit: the victim's thorns percent, an eighth of
    /// it (rounded) against a player or mercenary attacker, of the hit's physical damage goes
    /// back to the attacker (hit class 0x8D, result flags 0x4021) with the defensive reduction,
    /// followed by the attacker's hit reaction.
    pub(crate) fn apply_reflected_damage(&mut self, attacker: UnitId, victim: UnitId, hit: &Damage) {
        let thorns = self.u(victim).stat(stat::THORNS_PERCENT);
        if thorns <= 0 {
            return;
        }
        let against_player = self.u(attacker).kind == UNIT_PLAYER || HitHost::merc_type(self, attacker) != 0;
        let percent = if against_player { (thorns + 4) / 8 } else { thorns };
        if percent <= 0 {
            return;
        }
        let mut damage =
            Damage { phys: apply_percent(hit.phys, percent, 100), hit_class: 0x8D, result_flags: 0x4021, ..Damage::default() };
        self.apply_damage_to_unit(victim, attacker, &mut damage, true);
        self.get_hit_calculation(victim, attacker, &mut damage);
    }

    /// A player without a selected weapon uses the unarmed class. Monsters use their class record.
    fn hit_class_of(&self, unit: UnitId) -> i32 {
        match self.u(unit).kind {
            UNIT_PLAYER => i32::from(self.weapon_hit_class(unit).unwrap_or(1)),
            UNIT_MONSTER => i32::from(self.st.class_rules(unit).class.hit_class),
            _ => 1,
        }
    }

    /// Apply leech and healing before life loss, then drain resources and apply status effects.
    fn apply_damage_to_unit(&mut self, attacker: UnitId, victim: UnitId, damage: &mut Damage, apply: bool) {
        if (!HitHost::can_attack(self, attacker, victim) && damage.hit_flags & 0x1000 == 0) || self.u(victim).room.is_none() {
            damage.result_flags &= !3;
            return;
        }
        // Only monsters allowed in town can deal damage there.
        if self.unit_in_town(victim) && (self.u(attacker).kind != UNIT_MONSTER || !self.st.class_rules(attacker).class.flag(flag::IN_TOWN)) {
            damage.result_flags &= !2;
            return;
        }
        if self.u(victim).kind == UNIT_MONSTER && !self.st.class_rules(victim).class.flag(flag::KILLABLE) {
            return;
        }
        // Skip dead victims, including players.
        if combat::summon::check_for_mode_zero_death(&*self.st, victim) {
            return;
        }
        if self.u(victim).kind == UNIT_PLAYER && self.u(victim).god_mode {
            zero_player_damage(damage);
            return;
        }
        self.um(victim).last_attacker = Some(attacker);
        if apply {
            defense::apply_defensive_reduction(self, attacker, victim, damage);
        }
        if d2_mod::has_global_hooks() {
            let (attacker_guid, attacker_kind) = {
                let u = self.u(attacker);
                (u.guid, u.kind as u8)
            };
            let (victim_guid, victim_kind, victim_class) = {
                let u = self.u(victim);
                (u.guid, u.kind as u8, u.class_id)
            };
            let mut payload = crate::mod_hooks::ServerCombatHitPayload {
                attacker_guid,
                attacker_kind,
                victim_guid,
                victim_kind,
                victim_class,
                phys: damage.phys,
                fire: damage.fire,
                light: damage.ltng,
                cold: damage.cold,
                mag: damage.mag,
                pois: damage.pois,
                dmg_total: damage.dmg_total,
                hit_flags: damage.hit_flags as u32,
            };
            if let Some(report) = crate::mod_hooks::dispatch_combat_hit(&mut payload) {
                if report.cancelled {
                    damage.result_flags &= !3;
                    return;
                }
                damage.phys = payload.phys;
                damage.fire = payload.fire;
                damage.ltng = payload.light;
                damage.cold = payload.cold;
                damage.mag = payload.mag;
                damage.pois = payload.pois;
                damage.dmg_total = payload.dmg_total;
            }
        }
        // Use events 6 and 2 for melee defense and 5 and 1 otherwise. Event 6 requires flag 0x20
        // without 0x80.
        if damage.result_flags & 0x20 == 0 && damage.result_flags & 1 != 0 {
            use combat::skill_sor::Other;
            if apply {
                if damage.hit_flags & 0x20 != 0 {
                    if damage.hit_flags & 0x80 == 0 {
                        self.dispatch_sorc_events(6, attacker, Other::Unit(victim), Some(damage));
                    }
                    self.dispatch_sorc_events(2, victim, Other::Unit(attacker), Some(damage));
                }
            } else {
                self.dispatch_sorc_events(5, attacker, Other::Unit(victim), Some(damage));
                self.dispatch_sorc_events(1, victim, Other::Unit(attacker), Some(damage));
            }
        }
        let hp = self.u(victim).stat(stat::HITPOINTS);
        damage.phys = damage.phys.min(hp);
        self.apply_life_and_mana_leech(victim, attacker, damage);
        if self.u(attacker).kind == UNIT_MONSTER && damage.result_flags & 1 != 0 {
            self.umod_dispatch(attacker, combat::umod::UmodPhase::AttackHit);
        }
        self.apply_healing(victim, damage.abs_life);
        let hp = self.u(victim).stat(stat::HITPOINTS);
        let mut new_hp = hp;
        if damage.dmg_total > 0 {
            new_hp = hp.wrapping_sub(damage.dmg_total);
            if new_hp < 0x100 {
                new_hp = 0;
            }
            self.um(victim).set(stat::HITPOINTS, new_hp);
        }
        self.drain(victim, combat::cstat::MANA, damage.mana_leech);
        self.drain(victim, combat::cstat::STAMINA, damage.stam_leech);
        self.apply_stun(attacker, damage.stun_len, victim);
        self.apply_cold(attacker, damage.cold_len, victim);
        self.apply_freeze(attacker, damage.frz_len, victim);
        self.apply_poison(Some(attacker), damage.pois, damage.pois_len, victim);
        self.apply_burning(attacker, damage.burn, damage.burn_len, victim);
        if new_hp > 0 {
            damage.result_flags &= !2;
            let victim_unit = self.u(victim);
            if damage.dmg_total != 0 && victim_unit.kind == UNIT_MONSTER && victim_unit.stat(stat::HPREGEN) != 0 {
                self.remove_kind(victim, EVENT_STAT_REGEN);
                let frame = self.now() + 1;
                self.set_event_kind(victim, EVENT_STAT_REGEN, frame, 0, 0);
            }
            // Remove states marked for removal on hit.
            if damage.dmg_total != 0 && self.u(victim).kind == UNIT_MONSTER {
                self.clear_rem_hit_states(victim);
            }
        } else {
            damage.result_flags |= 2;
        }
        if damage.result_flags & 0x20 == 0 && damage.result_flags & 2 != 0 {
            use combat::skill_sor::Other;
            self.dispatch_sorc_events(10, victim, Other::Unit(attacker), Some(damage));
            self.dispatch_sorc_events(9, attacker, Other::Unit(victim), Some(damage));
        }
    }

    fn elemental_hit_class(&mut self, hit_class: i32, damage: &Damage) -> i32 {
        elemental_damage_type_flags(&mut self.st.hit_class_counter, hit_class, damage)
    }

    fn should_skip_hit_recovery(&mut self, unit: UnitId, damage: &Damage) -> bool {
        let frozen = self.u(unit).state(STATE_FREEZE);
        let max = self.u(unit).stat(stat::MAXHP);
        let gethit_flag = self.u(unit).kind != UNIT_MONSTER || self.st.class_rules(unit).class.mdt[0] & (1 << 3) != 0;
        should_skip_hit_recovery(frozen, max, gethit_flag, damage, &mut self.um(unit).seed)
    }

    /// Resolve monster hit reactions and dispatch damage modifiers after hit recovery or a linked
    /// hit update.
    fn get_hit_calculation(&mut self, attacker: UnitId, victim: UnitId, damage: &mut Damage) {
        if let Some(room) = self.u(victim).room {
            // Only monsters allowed in town can hit there.
            if self.room_in_town(room)
                && (self.u(attacker).kind != UNIT_MONSTER || !self.st.class_rules(attacker).class.flag(flag::IN_TOWN))
            {
                return;
            }
        }
        if damage.result_flags & 1 != 0 {
            if damage.hit_class & 0xF0 == 0 {
                damage.hit_class = self.elemental_hit_class(damage.hit_class, damage);
            }
            self.um(victim).last_hit_class = damage.hit_class as u8;
        }
        if self.u(victim).state(STATE_UNINTERRUPTABLE) {
            if damage.result_flags & 2 != 0 {
                self.set_state(victim, STATE_DEATH_DELAY, true);
            }
            return;
        }
        if self.u(victim).kind == UNIT_MONSTER {
            let m = self.u(victim).mode;
            if m == mode::DEATH || m == mode::DEAD {
                return;
            }
            if damage.result_flags & 8 != 0 && !self.st.class_rules(victim).class.mdt_flag(0xd) {
                damage.result_flags = (damage.result_flags & !8) | 4;
            }
            // Apply the sand leaper hit flag.
            if damage.result_flags & 4 != 0 && self.st.class_rules(victim).class.base_id == SAND_LEAPER && !self.u(victim).state(STATE_FREEZE) {
                damage.result_flags |= 8;
            }
            if damage.result_flags & 2 != 0 {
                self.kill_monster(victim, attacker);
                return;
            }
            if damage.result_flags & 8 != 0 {
                let change = ModeChange { mode: KNOCKBACK, target: Some(attacker), x: 0, y: 0, path_type: None };
                self.lifecycle_transition(victim, change, true);
                return;
            }
            if damage.result_flags & 0x10 != 0 {
                let class_id = self.u(victim).class_id;
                if damage.result_flags & 0x4000 == 0
                    && !matches!(class_id, 0xf3 | 0x14d | 0x2c1)
                    && self.st.class_rules(victim).class.mdt_flag(6)
                {
                    let change = ModeChange { mode: BLOCK, target: None, x: 0, y: 0, path_type: None };
                    self.lifecycle_transition(victim, change, true);
                    return;
                }
                set_plain_ai_state(self.um(victim), 0x13);
                return;
            }
            if damage.result_flags & 4 != 0 {
                let stunned = self.u(victim).state(ai::STATE_STUNNED);
                if stunned || !self.should_skip_hit_recovery(victim, damage) {
                    let change = ModeChange { mode: GET_HIT, target: None, x: 0, y: 0, path_type: None };
                    self.lifecycle_transition(victim, change, true);
                    self.umod_dispatch(victim, combat::umod::UmodPhase::Damaged);
                    return;
                }
            } else if damage.result_flags & 0x4000 == 0 {
                let u = self.u(victim);
                let delta = (u.stat(stat::LAST_SENT_HP_PCT) - i32::from(u.hp128())).abs();
                if damage.result_flags & 1 != 0 && damage.dmg_total > 0 && delta > 4 {
                    let u = self.um(victim);
                    u.link_for_update();
                    u.upgrade_life = true;
                }
                return;
            }
            let u = self.um(victim);
            u.link_for_update();
            u.upgrade_life = true;
            set_plain_ai_state(u, 0x13);
            self.umod_dispatch(victim, combat::umod::UmodPhase::Damaged);
            return;
        }
        self.player_get_hit(attacker, victim, damage);
    }

    /// Award kill experience before entering Death facing the attacker.
    fn kill_monster(&mut self, victim: UnitId, attacker: UnitId) {
        self.kill_monster_by(victim, Some(attacker), true);
    }

    /// Finish monster death after removing the pet from its owner.
    fn kill_monster_core(&mut self, victim: UnitId, attacker: Option<UnitId>) {
        use combat::summon::uflag;

        if let Some(attacker) = attacker {
            let frame = self.now();
            self.log(Event::Kill { frame, victim, killer: attacker });
            if !self.st.combat.summon.has_flag(victim, uflag::NOXP) {
                self.kill_experience(attacker, victim);
            }
            // Queue the arena kill after experience. The host processes it with other deaths this frame.
            self.st.combat.death.arena_kills.push((attacker, victim));
            let direction = direction_to(self.u(victim).pos, self.u(attacker).pos);
            // Set both current and next directions for death.
            let u = self.um(victim);
            u.direction = direction;
            if let Some(path) = u.path.dynamic.as_mut() {
                path.set_direction_and_new(direction);
            }
        }
        let change = ModeChange { mode: mode::DEATH, target: attacker, x: 0, y: 0, path_type: None };
        self.lifecycle_transition(victim, change, true);
        // Quests can credit nearby players even when the poison owner is gone.
        if !self.st.combat.summon.has_flag(victim, uflag::ISREVIVE) {
            if let Some(attacker) = attacker && self.st.terror_zone.is_some() {
                self.herald_kill(victim, attacker);
            }
            quest_hooks::on_monster_killed(self, victim, attacker);
        }
        // Later moves in this frame must already be able to cross the opening.
        let door = &self.st.units[victim as usize];
        if self.st.rules_for(door).class.flag2(flag::OBJ_COL)
            && let Some(obj) = self.st.barricades.iter().rev().find(|obj| {
                obj.door_class == door.class_id && Some(obj.room) == door.room && obj.pos == door.pos
            })
        {
            let [sx, sy] = obj.size;
            self.st.map.remove_vector(Some(obj.room as usize), obj.pos.0, obj.pos.1, sx.max(0) as u32, sy.max(0) as u32, obj.mask);
            self.st.broken_barricades.push(obj.guid);
        }
    }

    /// Combat rules also cover kills by player-owned monsters, hirelings and party shares.
    fn kill_experience(&mut self, killer: UnitId, victim: UnitId) {
        if self.st.combat.rules.is_some() {
            return self.award_kill_experience(killer, victim);
        }
        if self.u(killer).kind != UNIT_PLAYER {
            return;
        }
        let base = self.u(victim).stat(stat::EXPERIENCE);
        let victim_level = self.u(victim).stat(stat::LEVEL);
        let class = self.u(killer).class;
        let level = self.u(killer).stat(stat::LEVEL);
        let table = &self.st.rules.experience;
        let gain = self.experience_for(killer, victim_level, base, level);
        let current = self.u(killer).stat(stat::EXPERIENCE) as u32;
        let update = experience::player_update_experience(table, class, level, current, gain);
        let frame = self.now();
        let u = self.um(killer);
        u.set(stat::LASTEXP, update.last as i32);
        u.set(stat::EXPERIENCE, update.experience as i32);
        if let Some(level) = update.level_up {
            u.set(stat::LEVEL, level);
            self.dispatch_sorc_events(0xC, killer, combat::skill_sor::Other::None, None);
        }
        self.log(Event::Experience { frame, unit: killer, gain, total: update.experience, level_up: update.level_up });
    }

    /// The `(type, value)` pairs of a monster-type stat (to-hit or damage percent against a
    /// type) on `unit`, at most 0x80.
    pub(crate) fn stat_bonus_layers(&self, unit: UnitId, stat: u16) -> Vec<(i16, i32)> {
        self.u(unit).stat_layers(stat, 0x80)
    }

    /// Whether monster type `monster` counts as type `of` (the montype equivalence).
    pub(crate) fn mon_type_counts_as(&self, of: i32, monster: i32) -> bool {
        self.st.combat.rules.as_ref().is_some_and(|r| r.summon.mon_types.counts_as(of, monster))
    }

    /// MonStats `MonType` of a monster unit, `None` for other units.
    pub(crate) fn monster_mon_type(&self, unit: UnitId) -> Option<i32> {
        (self.u(unit).kind == UNIT_MONSTER).then(|| i32::from(self.st.class_rules(unit).class.mon_type))
    }

    /// Dispatch death damage by base class. Siege Beasts trigger rider escape, Stygian Dolls explode
    /// and other classes deal area damage.
    fn on_death_dispatch(&mut self, unit: UnitId) -> i32 {
        self.change_anim_mode(unit, mode::DEATH);
        self.on_death(unit);
        self.on_colossal_death(unit);
        self.try_drop_treasure(unit);
        let alignment = AiHost::alignment(self, unit);
        quest_hooks::count_kill(self.st, unit, alignment);
        if let Some(room) = self.u(unit).room {
            let guid = self.u(unit).guid;
            self.st.ai.record_death(room, guid);
        }
        let class = &self.st.class_rules(unit).class;
        if self.u(unit).kind != UNIT_MONSTER || !class.flag(flag::DEATH_DMG) {
            return 1;
        }
        match class.base_id {
            BASE_OWNER_CAST_OR_DIE => self.owner_cast_or_die(unit),
            combat::death_damage::BASE_STYGIAN_DOLL => self.doll_corpse_explosion(unit),
            _ => self.death_area_damage(unit),
        }
        1
    }

    /// Use the mode transition target as the killer for treasure drops.
    fn try_drop_treasure(&mut self, unit: UnitId) {
        self.try_drop_treasure_with(unit, false);
    }

    /// Quality uses the attacker and its immediate AI owner, independent of quest credit.
    fn drop_magic_find(&self, attacker: UnitId) -> i32 {
        let unit = self.u(attacker);
        match unit.kind {
            UNIT_PLAYER => unit.stat(stat::ITEM_MAGICBONUS),
            UNIT_MONSTER => {
                let bonus = self.ai_owner(attacker).map_or(0, |owner| self.u(owner).stat(stat::ITEM_MAGICBONUS));
                unit.stat(stat::ITEM_MAGICBONUS).wrapping_add(bonus)
            }
            _ => 0,
        }
    }

    /// Every attacker contributes its own gold bonus. Only monsters can have an AI owner.
    fn drop_gold_bonus(&self, attacker: UnitId) -> i32 {
        let unit = self.u(attacker);
        let bonus = unit.stat(stat::ITEM_GOLDBONUS);
        if unit.kind == UNIT_MONSTER && let Some(owner) = self.ai_owner(attacker) {
            return bonus.wrapping_add(self.u(owner).stat(stat::ITEM_GOLDBONUS));
        }
        bonus
    }

    /// NoDrop uses the level of the attacker or its immediate player owner. A dead owner
    /// still identifies the party, but only living members contribute to its count.
    fn drop_party_in_level(&self, attacker: UnitId) -> Option<i32> {
        use crate::egress::frame::NO_PARTY;

        let player = match self.u(attacker).kind {
            UNIT_PLAYER => attacker,
            UNIT_MONSTER => self.ai_owner(attacker)?,
            _ => return None,
        };
        let owner = self.u(player);
        if owner.kind != UNIT_PLAYER || owner.client.is_none() {
            return None;
        }
        let party = self.st.combat.parties.get(&player).copied().unwrap_or(NO_PARTY);
        let Some(room) = owner.room.filter(|_| party != NO_PARTY) else {
            return Some(i32::from(dead_state::unit_alive(self.st, player)));
        };
        let level = |r| room_level(self.st, r).or_else(|| self.st.quests.as_ref()?.room_levels.get(&r).copied());
        let own_level = level(room);
        let same_level = |r| r == room || (own_level.is_some() && level(r) == own_level);
        let members = self.st.combat.party_lists.get(&party).into_iter().flatten();
        let count = members
            .map(|&id| self.u(id))
            .filter(|u| u.kind == UNIT_PLAYER && u.client.is_some() && u.room.is_some_and(same_level))
            .filter(|u| dead_state::unit_alive(self.st, u.id))
            .count();
        Some(count as i32)
    }

    /// Only the attacker's experience state can redirect quest treasure credit.
    /// A matching list replaces the AI owner even if the caster has left.
    fn drop_quest_player(&self, attacker: UnitId) -> Option<UnitId> {
        let unit = self.u(attacker);
        if unit.kind == UNIT_PLAYER {
            return Some(attacker);
        }
        let states = &unit.states;
        let rules = &self.st.rules.states;
        let owner = if let Some(index) = states.by_flags(0x800)
            && (0..rules.flags.len() as u32).any(|s| states.get(s) && rules.flag(s, states::flag::EXP))
        {
            let list = &states.lists[index];
            AiHost::find_unit(self, list.owner_type, list.owner_guid)?
        } else if unit.kind == UNIT_MONSTER {
            self.ai_owner(attacker)?
        } else {
            return None;
        };
        (self.u(owner).kind == UNIT_PLAYER).then_some(owner)
    }

    /// SuperUniques take priority. Classic requires a boss number, while a
    /// native missing row uses the unique column. Champions can also be unique.
    fn drop_victim_kind(&self, unit: UnitId, difficulty: u8, native: bool) -> (crate::item::drop::VictimKind, Option<usize>) {
        use combat::summon::montype;
        use crate::item::drop::VictimKind;

        if self.check_monster_type(unit, montype::SUPERUNIQUE) {
            let boss = self.st.combat.monskill.boss_no.get(&unit).copied().unwrap_or(-1);
            if native || boss != -1 {
                let index = usize::try_from(boss).ok();
                let tc = index.and_then(|row| self.st.ai.super_unique_treasure.get(row))
                    .map(|row| row[usize::from(difficulty).min(2)]);
                return (VictimKind::SuperUnique(tc), index);
            }
        }
        let kind = if self.check_monster_type(unit, montype::CHAMPION) {
            VictimKind::Champion
        } else if self.check_monster_type(unit, montype::UNIQUE) {
            VictimKind::Unique
        } else {
            VictimKind::Normal
        };
        (kind, None)
    }

    /// Apply the Find Item modifier to [`Self::try_drop_treasure`].
    fn try_drop_treasure_with(&mut self, unit: UnitId, item_find: bool) {
        // A resurrected monster skips its death drop. Legacy Find Item goes
        // straight to treasure selection once the corpse passes the skill checks.
        let native = self.st.loot.as_ref().is_some_and(|loot| loot.data.tcs.native_monsters.is_some());
        if (!item_find || native) && self.st.combat.summon.has_flag(unit, combat::summon::uflag::NOTC) {
            return;
        }
        let Some(mut loot) = self.st.loot.take() else { return };
        let attacker = self.u(unit).target;
        let party_in_level = attacker.and_then(|k| self.drop_party_in_level(k));
        let killer = attacker.map(|k| {
            let quest_record = self
                .drop_quest_player(k)
                .and_then(|p| self.u(p).client)
                .and_then(|client| {
                    self.st
                        .quests
                        .as_deref()
                        .and_then(|q| q.player_by_client(client).map(|pi| q.players[pi].record))
                });
            crate::item::ground::Killer {
                // This flag gates the party contribution to NoDrop.
                is_player: party_in_level.is_some(),
                magic_find: self.drop_magic_find(k),
                gold_bonus: self.drop_gold_bonus(k),
                quest_record,
            }
        });
        let rules = self.st.class_rules(unit);
        let player_count = self.st.effective_drop_players();
        let game = crate::item::ground::DropGame {
            expansion: rules.expansion,
            difficulty: rules.difficulty,
            player_count,
            party_in_level: party_in_level.unwrap_or(1).min(player_count.max(1)),
            closed_non_ladder: self.st.closed_non_ladder(),
        };
        let u = self.u(unit);
        let (kind, boss_row) = self.drop_victim_kind(unit, rules.difficulty, native);
        let conditions = crate::item::drop::DropConditions {
            item_find,
            boss_row,
            desecrated: native && u.desecrated(),
            herald_tier: if native { u.stat(crate::item::tc::native::HERALD_TIER) } else { 0 },
            herald_treasure_level: u.terror.and_then(|terror| terror.herald).map_or(0, |h| h.treasure_level),
            open_host: self.st.quests.as_ref().is_some_and(|quests| quests.open_host),
            ladder: self.st.ladder,
            game_quests: self.st.quests.as_ref().map(|quests| &quests.flags),
        };
        let victim = crate::item::ground::Victim {
            class_id: u.class_id,
            level: u.stat(stat::LEVEL),
            pos: u.pos,
            room: u.room,
            monstats_flags: rules.class.flags,
            treasure: rules.class.treasure,
            tc_quest_id: rules.class.tc_quest_id,
            tc_quest_cp: rules.class.tc_quest_cp,
            kind,
            playercount: Some(u.stat(stat::MONSTER_PLAYERCOUNT)),
            object: false,
        };
        let mut seed = self.u(unit).seed.clone();
        loot.decide_drops_with(&mut self.st.map, &game, &victim, killer.as_ref(), &mut seed, conditions);
        self.um(unit).seed = seed;
        let frame = self.now();
        for (_, what) in loot.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit, what });
        }
        self.st.loot = Some(loot);
    }

    /// Replace live collision with corpse collision unless the class retains its footprint, then
    /// cancel AI and regeneration timers.
    fn on_death(&mut self, unit: UnitId) {
        let u = self.um(unit);
        if u.hover_expire.take().is_some() {
            u.link_for_update();
            u.hover_changed = true;
        }
        u.upgrade_life = false;
        self.update_pack_on_death(unit);
        // Release targeting nodes.
        self.free_unit_nodes(unit);
        self.st.ai.clear_attack_overrides_on_death(unit);
        // Boss status affects the state bits only, not list persistence.
        self.remove_death_stat_lists(unit);
        let keep = if self.st.class_rules(unit).class.flag(flag::BOSS) { states::flag::BOSS_STAY_DEATH } else { states::flag::MON_STAY_DEATH };
        let st = &mut *self.st;
        st.units[unit as usize].states.filter_by_context(&st.rules.states, keep);
        if !self.st.class_rules(unit).class.flag2(flag::DEAD_COL) {
            // Force removal of the live footprint even in Death or Dead.
            let st = &mut self.st;
            if let Some(path) = st.units[unit as usize].path.dynamic.as_mut() {
                path.set_corpse_collision_server(&mut st.map, true);
                let [x, y] = path.subtile();
                st.units[unit as usize].pos = (i32::from(x), i32::from(y));
            }
        }
        self.remove_kind(unit, EVENT_AI_THINK);
        self.remove_kind(unit, EVENT_STAT_REGEN);
        self.remove_kind(unit, combat::aura::EVENT_PERIODIC_STATS);
    }

    // ---- player Attack ----

    /// A valid skill click advances the pierce seed once, even if the player is still
    /// animating or cannot pay for the skill. Missiles from the same click share the seed.
    fn begin_skill_command(&mut self, player: UnitId, left: bool, pos: (i32, i32), room: Option<u32>) -> Option<i32> {
        let unit = self.u(player);
        if unit.pos.0.abs_diff(pos.0) > 50 || unit.pos.1.abs_diff(pos.1) > 50 {
            return None;
        }
        let map = &self.st.map;
        if !map.room_acts.is_empty()
            && let (Some(from), Some(to)) = (unit.room, room)
            && map.room_act(from as usize) != map.room_act(to as usize)
        {
            return None;
        }
        let selected = if left {
            self.st.combat.left_skill.get(&player).copied().unwrap_or(combat::skill::ATTACK)
        } else {
            *self.st.combat.right_skill.get(&player)?
        };
        let next = unit.stat(combat::cstat::PIERCE_IDX).wrapping_add(1);
        self.um(player).set(combat::cstat::PIERCE_IDX, next);
        Some(selected)
    }

    /// Resolve the hand, dual swing and fallback once per click. Shift orders always
    /// start in place, leaving hit resolution to the attack's own reach check.
    fn player_attack_hand(&mut self, client: usize, opcode: u8, unit_type: u32, guid: u32) -> Option<WalkRequest> {
        let player = self.st.units.iter().find(|u| u.client == Some(client))?.id;
        if self.st.has_cursor_item(client) {
            return None;
        }
        let left = matches!(opcode, 0x06 | 0x07 | 0x09 | 0x0A);
        if unit_type == u32::from(crate::item::pickup::UNIT_ITEM) {
            self.skill_on_ground_item_hand(player, left, guid);
            return None;
        }
        if unit_type == u32::from(combat::skill_sor::UNIT_OBJECT) {
            self.skill_on_object_hand(player, left, guid);
            return None;
        }
        let target = self.st.actor_by_guid(unit_type, guid)?.id;
        let selected = self.begin_skill_command(player, left, self.u(target).pos, self.u(target).room)?;
        let skill_id = self.cast_usability_hand(player, left, selected).ok()?;
        // The resolved skill's range determines whether to close on the target.
        // Standalone areas without skill rows only know the basic swings.
        let basic = matches!(skill_id, combat::skill::ATTACK | combat::skill::LEFT_HAND_SWING);
        let range = if self.st.combat.rules.is_none() {
            i32::from(basic)
        } else if !self.st.rules.native_d2r || basic || self.warlock_melee_skill(skill_id) {
            self.skill_weapon_class(player, skill_id)
        } else {
            0
        };
        // Attack, Throw and Unsummon filter a registered target at startup, after the
        // command has chosen between closing the distance and starting in place.
        let ordinary = if self.st.rules.native_d2r {
            range == 1 && skill_id == combat::skill::ATTACK
        } else {
            matches!(skill_id, combat::skill::ATTACK | combat::skill::THROW | combat::skill::UNSUMMON)
        };
        if self.u(target).dead()
            && !ordinary
            && !self.classic_charge_attack(skill_id)
            && !self.classic_paladin_melee(skill_id)
            && !self.corpse_skill_selected_hand(player, left)
        {
            return None;
        }
        if matches!(opcode, 0x06 | 0x09 | 0x0D | 0x10) {
            let approach = match range {
                1 => !melee_reach(self, player, target, i32::from(HitHost::in_moving_mode(self, target))),
                // Legacy loc skills approach even within melee reach.
                4 => !self.st.rules.native_d2r,
                _ => false,
            };
            if approach {
                return Some(WalkRequest { client, unit_type: unit_type as u8, guid, action: WalkAction::Skill { id: skill_id, left } });
            }
        }
        self.start_unit_skill(player, target, left, skill_id);
        None
    }

    /// Arrival dispatches the stored skill directly, even if the player changed
    /// selections during the walk. A vanished target consumes the order.
    fn finish_skill_approach(&mut self, client: usize, unit_type: u32, guid: u32, id: i32, left: bool) -> bool {
        let Some(player) = self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id) else { return false };
        let Some(target) = self.st.actor_by_guid(unit_type, guid).map(|u| u.id) else { return false };
        if self.u(target).room.is_none() || AiHost::unit_act(self, target) != AiHost::unit_act(self, player)
            || (AiHost::is_dead(self, target) && !self.classic_paladin_melee(id)
                && !(unit_type == UNIT_MONSTER && (id == combat::skill::ATTACK || self.classic_charge_attack(id))))
            || self.st.has_cursor_item(client)
        {
            return false;
        }
        self.start_unit_skill(player, target, left, id);
        self.st.combat.current_skill.get(&player) == Some(&id)
    }

    fn start_unit_skill(&mut self, player: UnitId, target: UnitId, left: bool, skill_id: i32) {
        if !self.can_start_skill_command(player, skill_id) {
            return;
        }
        if !self.bow_attack_with_hand(player, target, left, skill_id) {
            self.melee_attack1(player, target);
        }
    }

    /// Begin a basic melee swing. Melee-only forms roll accumulated state damage
    /// at startup. The ordinary attack roll belongs to the first action marker.
    pub(crate) fn melee_attack1(&mut self, player: UnitId, target: UnitId) {
        self.cancel_interaction(player);
        self.st.combat.select_melee_attack(player);
        let (state, bonus) = self.form_attack1(player).unwrap_or_else(|| {
            if let Some(arms) = self.st.combat.arms.get(&player).cloned() {
                return self.human_melee_animation(player, &arms);
            }
            // Standalone encounters can supply a hand-to-hand record without combat arms.
            let class = self.u(player).class;
            let record = self.st.rules.player_attack.get(class as usize).cloned().unwrap_or_else(AnimRecord::default_record);
            let speed = anim::player_attack_speed(&record, self.u(player).stat(stat::ATTACKRATE));
            (AnimState::init(record, speed), anim::player_frame_bonus(class, 0))
        });
        let frame = self.now();
        let target_ref = self.u(target).path_target_ref();
        let u = self.um(player);
        u.combat_queue.clear();
        u.mode = PLAYER_ATTACK1;
        u.target = Some(target);
        if let Some(path) = u.path.dynamic.as_mut() {
            path.set_target(target_ref);
        }
        u.anim = state;
        u.do_update = true;
        self.init_form_attack_frame(player, combat::skill::ATTACK);
        self.log(Event::Mode { frame, unit: player, mode: PLAYER_ATTACK1 });
        self.filter_skill_target(player, target, false);
        if self.cancel_town_skill(player, combat::skill::ATTACK) {
            return;
        }
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        if self.any_state_flag(player, combat::shapeshift::STATE_FLAG_MELEEONLY) {
            let level = combat::skill_level(self.st, self.u(player), combat::skill::ATTACK);
            if self.get_target_ex(player).is_none() || !self.accumulated_state_damage(player, level) {
                self.player_set_idle(player);
                return;
            }
        }
        self.setup_anim_events(player, bonus);
    }

    fn player_end_anim(&mut self, player: UnitId) {
        if self.player_combat_end_anim(player) {
            return;
        }
        self.st.combat.current_skill.remove(&player);
        let frame = self.now();
        let u = self.um(player);
        u.mode = PLAYER_NEUTRAL;
        u.target = None;
        u.combat_queue.clear();
        self.log(Event::Mode { frame, unit: player, mode: PLAYER_NEUTRAL });
    }
}

/// Rotate the first element checked across cold, fire, lightning and poison using a game-wide
/// counter. Pick the first positive damage. Use 0x10 for no element or result flag 0x2000 and
/// replace hit class zero with 0xD.
pub(crate) fn elemental_damage_type_flags(counter: &mut u8, hit_class: i32, damage: &Damage) -> i32 {
    let table: [(i32, i32); 4] = [(damage.cold, 0x30), (damage.fire, 0x20), (damage.ltng, 0x40), (damage.pois, 0x50)];
    let start = usize::from(*counter % 4);
    *counter = counter.wrapping_add(1);
    let mut flags = 0;
    for k in start..start + 4 {
        let (value, flag) = table[k % 4];
        if value > 0 {
            flags = flag;
            break;
        }
    }
    if flags == 0 && damage.result_flags & 0x2000 != 0 {
        flags = 0x10;
    }
    let hit_class = if hit_class == 0 { 0xD } else { hit_class };
    flags | hit_class
}

/// Roll hit recovery with the victim's seed. Non-monsters always qualify for the mode check.
/// Monsters need bit 3.
pub(crate) fn should_skip_hit_recovery(frozen: bool, max_hp: i32, gethit_flag: bool, damage: &Damage, seed: &mut Seed) -> bool {
    if frozen || (damage.pois != 0 && damage.pois == damage.dmg_total) || damage.dmg_total < 0x100 {
        return true;
    }
    let divisor = match damage.hit_class {
        2 | 6 | 10 | 11 => 8,
        4 | 8 => 0x20,
        5 => 0x40,
        _ => 0x10,
    };
    let total = damage.dmg_total;
    let recovers = total >= max_hp / divisor
        && (total >= max_hp / (divisor / 2) || seed.draw_masked(2) != 0)
        && (total >= max_hp / (divisor >> 2) || seed.draw_masked(4) != 0)
        && gethit_flag;
    !recovers
}

/// Change AI state through the mode transition.
fn set_ai_state_wrapped(unit: &mut Unit, state: i32) {
    let current = unit.ai_state;
    let state = if current >= 0x10 {
        current - 0x10
    } else if current == 0xD && state == 3 {
        0xD
    } else {
        state
    };
    unit.ai_state = state;
}

/// Set AI state directly.
fn set_plain_ai_state(unit: &mut Unit, state: i32) {
    unit.ai_state = state;
}

// ---- host traits ----

impl AiHost for Ctx<'_> {
    fn state_granted_by(&self, srvdofunc: i32, state: u32) -> bool {
        states::vanilla::granted_by(self.skill_rows(), srvdofunc, state)
    }
    fn state_unclaimed(&self, state: u32) -> bool {
        states::vanilla::unclaimed(self.skill_rows(), state)
    }
    fn attached_state(&self) -> Option<u32> {
        states::vanilla::attached(self.skill_rows())
    }
    fn frame(&self) -> u32 {
        self.st.frame
    }
    fn difficulty(&self) -> u8 {
        self.st.rules.difficulty
    }
    fn unit_state(&self, unit: UnitId, state: u32) -> bool {
        self.u(unit).state(state)
    }
    fn unit_type(&self, unit: UnitId) -> u32 {
        self.u(unit).kind
    }
    fn unit_act(&self, unit: UnitId) -> u8 {
        if !self.st.map.room_acts.is_empty() {
            return self.u(unit).room.map_or(0, |r| self.st.map.room_act(r as usize));
        }
        0
    }
    fn unit_mode(&self, unit: UnitId) -> u32 {
        self.u(unit).mode
    }
    fn position(&self, unit: UnitId) -> (i32, i32) {
        self.u(unit).pos
    }
    fn unit_size_x(&self, unit: UnitId) -> i32 {
        size_x(self.st, self.u(unit))
    }
    fn room(&self, unit: UnitId) -> Option<u32> {
        self.u(unit).room
    }
    fn room_level(&self, _room: u32) -> i32 {
        // Blood Moor.
        2
    }
    fn room_los_draw(&self, room: u32) -> bool {
        self.st.ai.rooms.get(&room).is_some_and(|room| room.los_draw)
    }
    fn room_in_town(&self, room: u32) -> bool {
        self.effect_room_in_town(room)
    }
    fn adjacent_rooms(&self, room: u32) -> Vec<u32> {
        vec![room]
    }
    fn room_last_dead(&self, room: u32) -> [u32; 4] {
        self.st.ai.room_last_dead(room)
    }
    fn level_mon_spc_walk(&self, _level: i32) -> u8 {
        0
    }
    fn find_unit(&self, kind: u32, guid: u32) -> Option<UnitId> {
        let freed = &self.st.combat.summon.freed;
        self.st.units.iter().find(|u| u.kind == kind && u.guid == guid && !freed.contains(&u.id)).map(|u| u.id)
    }
    fn is_dead(&self, unit: UnitId) -> bool {
        // Check the dead flag for all units. Players also count as dead in Death and Dead modes
        // regardless of life.
        combat::summon::check_for_mode_zero_death(&*self.st, unit)
    }
    fn alignment(&self, unit: UnitId) -> i32 {
        self.st.attack_alignment(unit)
    }
    fn unit_node_chain(&self, table: usize) -> Vec<UnitId> {
        // Each player table starts with the player, then summons newest first.
        let Some(player) = self.st.combat.summon.player_head(table) else { return Vec::new() };
        let mut chain = vec![player];
        if let Some(summons) = self.st.combat.summon.player_nodes.get(&table) {
            chain.extend(summons.iter().copied().filter(|&u| !self.u(u).dead()));
        }
        if let Some(act) = self.st.map.active_act
            && !self.st.map.room_acts.is_empty()
        {
            chain.retain(|&u| self.u(u).room.is_some_and(|r| self.st.map.room_act(r as usize) == act));
            // Keep the player at the head so act filtering also hides its summons when the player
            // leaves the active act.
            if chain.first() != Some(&player) {
                return Vec::new();
            }
        }
        chain
    }
    fn collision_blocks(&self, unit: UnitId, other: UnitId, mask: u32) -> bool {
        // Test the line between path positions in the first unit's room, trimming each end by the
        // unit's clamped size.
        let (a, b) = (self.u(unit), self.u(other));
        let map = &self.st.map;
        if !map.room_acts.is_empty()
            && let (Some(ar), Some(br)) = (a.room, b.room)
            && map.room_act(ar as usize) != map.room_act(br as usize)
        {
            return true;
        }
        let Some(room) = map.room_at_near(a.room.map(|r| r as usize), a.pos.0, a.pos.1) else { return false };
        crate::path::unit_line_collision(map, Some(room), a.pos, size_x(self.st, a), b.pos, size_x(self.st, b), mask)
    }
    fn in_melee_range(&self, unit: UnitId, target: UnitId) -> bool {
        melee_reach(self, unit, target, 0)
    }
    fn collision_pattern(&self, unit: UnitId) -> u32 {
        // Players use the small collision pattern.
        self.u(unit).path.dynamic.as_ref().map_or(PATTERN_SMALL_UNIT, |p| p.collision_pattern) as u32
    }
    fn block_player(&self, _room: Option<u32>, x: i32, y: i32, pattern: u32, mask: u32) -> bool {
        // The area map has one room; the AI's room ids are not map rooms.
        let map = &self.st.map;
        map.block_player_type(map.room_at(x, y), x, y, pattern as i32, mask as u16)
    }
    fn path_collision_flags(&mut self, unit: UnitId) -> u32 {
        let Some(path) = self.st.units[unit as usize].path.dynamic.as_mut() else { return 0 };
        if path.velocity == 0 {
            // Probe the full width with the monster's own footprint still on the map.
            let [x, y] = path.subtile();
            path.collision_result = self.st.map.block_all_width(path.room, i32::from(x), i32::from(y), path.unit_size, 0x7fff);
        }
        u32::from(path.collision_result)
    }
    fn ai_state(&self, unit: UnitId) -> i32 {
        self.u(unit).ai_state
    }
    fn check_monster_type(&self, unit: UnitId, kind: u16) -> bool {
        self.check_monster_type(unit, kind)
    }
    fn unit_is_marked_boss(&self, unit: UnitId) -> bool {
        self.marked_boss(unit)
    }
    fn can_hit_target(&self, _unit: UnitId, _target: UnitId) -> bool {
        true
    }
    fn ai_owner_unit(&self, unit: UnitId) -> Option<UnitId> {
        self.ai_owner(unit)
    }
    fn unit_owner(&self, unit: UnitId) -> Option<UnitId> {
        let summon = &self.st.combat.summon;
        let &owner = summon.stored_owner.get(&unit)?;
        // Room retirement leaves a vacant slot. The stored monster GUID
        // resolves again only if that monster returns to the live table.
        if self.u(owner).kind == inactive::UNIT_FREED {
            return self.find_monster(self.u(owner).guid);
        }
        (!summon.freed.contains(&owner)).then_some(owner)
    }
    fn pets(&self, owner: UnitId) -> Vec<UnitId> {
        let Some(lists) = self.st.combat.summon.pets.get(&owner) else { return Vec::new() };
        lists.iter().flat_map(|l| l.pets.iter()).filter_map(|&g| AiHost::find_unit(self, UNIT_MONSTER, g)).collect()
    }
    fn player_pet_type(&self, owner: UnitId, guid: u32) -> Option<i32> {
        // Loaded hireling ID or zero for summons without a hireling record.
        let lists = self.st.combat.summon.pets.get(&owner)?;
        if !lists.iter().any(|l| l.pets.contains(&guid)) {
            return None;
        }
        Some(self.st.combat.merc.pet_data.get(&(owner, guid)).map_or(0, |data| data.kind))
    }
    fn hireling_row(&self, expansion: bool, kind: i32, level: i32) -> Option<crate::monster::ai::HirelingRow> {
        self.st.combat.merc.tables.as_ref()?.text(expansion, kind, level).map(|row| row.ai_row())
    }
    fn pet_types_count(&self) -> i32 {
        self.st.combat.rules.as_ref().map_or(0, |r| r.summon.pet_types.len() as i32)
    }
    fn ai_cmd(&self, _unit: UnitId) -> Option<[i32; 5]> {
        None
    }
    fn find_switch_ai_target(&mut self, _unit: UnitId, _need_los: bool) -> Option<(UnitId, i32)> {
        None
    }
    fn validate_switch_target(&mut self, _: UnitId, _: &mut Option<UnitId>, _: &mut i32, _: UnitId, _: i32) -> bool {
        false
    }
    fn threat_scan(&mut self, _unit: UnitId, _need_los: bool) -> (Option<UnitId>, i32) {
        (None, 0)
    }
    fn los_alternative(&mut self, _unit: UnitId, _target: UnitId) -> Option<(UnitId, i32)> {
        None
    }
    fn nearest_door(&mut self, _unit: UnitId, _radius: u32) -> Option<UnitId> {
        None
    }
    fn object_monster_ok(&self, _object: UnitId) -> bool {
        false
    }
    fn interact(&mut self, _unit: UnitId, _kind: u32, _object: UnitId) {}
    fn boss_emergency_teleport(&mut self, _monster: &mut AiMonster, _param: &AiParam) -> bool {
        false
    }
    fn remove_timers(&mut self, unit: UnitId, kind: u32) {
        self.remove_kind(unit, kind as u8);
    }
    fn set_event(&mut self, unit: UnitId, kind: u32, frame: u32) {
        self.set_event_kind(unit, kind as u8, frame, 0, 0);
    }
    fn transition(&mut self, monster: &mut AiMonster, change: ModeChange, reset: bool) -> i32 {
        // Skill startup runs inside the transition, before the acting AI copy is written back.
        // A summon with no configured class needs the spawner choice from this decision.
        let unit = self.um(monster.id);
        unit.seed = monster.seed.clone();
        if let Some(live) = unit.ai.as_mut() {
            live.ai.generic_spawner = monster.ai.generic_spawner;
        }
        self.mon_sync_flag_in(monster.id, monster.flags);
        let result = self.lifecycle_transition(monster.id, change, reset);
        monster.flags = self.mon_sync_flag_out(monster.id, monster.flags);
        monster.seed = self.u(monster.id).seed.clone();
        monster.mode = self.u(monster.id).mode;
        result
    }
    fn set_step_num(&mut self, unit: UnitId, steps: u8) {
        if let Some(path) = self.um(unit).path.dynamic.as_mut() {
            path.set_step_num(steps);
        }
    }
    fn set_path_overrides(&mut self, unit: UnitId, path_type: i32, velocity: i32, steps: u8) {
        // Apply nonzero path overrides and cap steps at 0x4D.
        let params = &mut self.um(unit).path;
        if path_type != 0 {
            params.override_type = path_type;
        }
        if velocity != 0 {
            params.override_velocity = velocity;
        }
        if steps != 0 {
            params.override_steps = steps.min(0x4d);
        }
    }
    fn reset_path_overrides(&mut self, unit: UnitId) {
        let params = &mut self.um(unit).path;
        params.override_type = 0;
        params.override_velocity = 0;
        params.override_steps = 0;
    }
    fn walk_towards_unit_offset(&mut self, unit: UnitId, target: Option<UnitId>, offset: u8, flag: i32) -> i32 {
        // Walk away from the target by `offset` on each axis. Forced movement takes one step with
        // flag 4. Pathfinding consumes no random draws, so keep the AI seed.
        let Some(target) = target else { return 0 };
        let (ux, uy) = self.u(unit).pos;
        let (tx, ty) = self.u(target).pos;
        let dx = match tx.cmp(&ux) {
            std::cmp::Ordering::Greater => -1,
            std::cmp::Ordering::Less => 1,
            std::cmp::Ordering::Equal => 0,
        };
        let dy = match ty.cmp(&uy) {
            std::cmp::Ordering::Greater => -1,
            std::cmp::Ordering::Less => 1,
            std::cmp::Ordering::Equal => 0,
        };
        if offset > 5 {
            // Override only the step count.
            self.set_path_overrides(unit, 0, 0, offset);
        }
        let off = i32::from(offset);
        let (x, y) = (ux.wrapping_add(off.wrapping_mul(dx)), off.wrapping_mul(dy).wrapping_add(uy));
        // Walking does not switch modes under Decrepify.
        self.set_step_num(unit, 1);
        let change = ModeChange { mode: mode::WALK, target: None, x, y, path_type: None };
        let result = self.lifecycle_transition(unit, change, true);
        if result == 0 && flag != 0 {
            self.remove_kind(unit, EVENT_AI_THINK);
        }
        result
    }
    fn free_ai(&mut self, _unit: UnitId) {}
    fn attach_event_sound(&mut self, _unit: UnitId, _sound: u32) {}
    fn create_minion(&mut self, _unit: UnitId, _cmd_id: i32) {}
    fn create_ai_cmd(&mut self, _unit: UnitId, _cmd_id: i32) {}
}

/// Player reach uses the equipped weapon's range adder. A monster range of 0xFF
/// gives reach 2 for weapon class 6 and zero otherwise.
fn melee_range_of(ctx: &Ctx<'_>, unit: UnitId) -> i32 {
    if ctx.u(unit).kind == UNIT_MONSTER {
        let range = ctx.st.class_rules(unit).class.melee_rng;
        if range == 0xFF {
            if ctx.mon_weapon_class_index(unit) == 6 { 2 } else { 0 }
        } else {
            i32::from(range)
        }
    } else {
        ctx.equipped_weapon_info(unit)
            .and_then(|(guid, _, _)| ctx.equipped_item(guid))
            .map_or(0, |item| i32::from(item.profile.range_adder))
    }
}

/// Base IDs 0x102 and 0x105 use a strict range plus 8 check. Otherwise allow reach plus extension
/// plus one, checking collision mask 0x804 only for positive distances.
fn melee_reach(ctx: &Ctx<'_>, unit: UnitId, target: UnitId, extend: i32) -> bool {
    let a = ctx.u(unit);
    let b = ctx.u(target);
    let d = distance_between((a.pos, size_x(ctx.st, a)), (b.pos, size_x(ctx.st, b)));
    let range = melee_range_of(ctx, unit);
    if b.kind == UNIT_MONSTER && matches!(ctx.st.class_rules(target).class.base_id, 0x102 | 0x105) && range + 8 > d {
        return true;
    }
    let reach = range + extend + 1;
    if d > 0 && reach < d {
        return false;
    }
    if d <= 0 {
        return true;
    }
    !AiHost::collision_blocks(ctx, unit, target, 0x804)
}

impl Ctx<'_> {
    /// Check the monster class's boss flag.
    pub(crate) fn marked_boss(&self, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER && self.st.class_rules(unit).class.flag(flag::BOSS)
    }
}

impl HitHost for Ctx<'_> {
    fn unit_type(&self, unit: UnitId) -> u32 {
        self.u(unit).kind
    }
    fn unit_mode(&self, unit: UnitId) -> u32 {
        self.u(unit).mode
    }
    fn prevent_heal_exempt(&self, unit: UnitId) -> bool {
        if self.st.rules.native_d2r {
            self.st.class_rules(unit).class.no_prevent_monster_heal
        } else {
            hit::LEGACY_PREVENT_HEAL_EXEMPT.contains(&self.u(unit).class_id)
        }
    }
    fn seed_mut(&mut self, unit: UnitId) -> &mut Seed {
        &mut self.um(unit).seed
    }
    fn can_attack(&self, attacker: UnitId, defender: UnitId) -> bool {
        // Resolve owners before checking attack eligibility. Converted units fight on the player's
        // side.
        self.check_if_can_attack(attacker, defender)
    }
    fn is_monster_unit(&self, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER
    }
    fn melee_range(&self, unit: UnitId) -> i32 {
        melee_range_of(self, unit)
    }
    fn in_melee_range(&mut self, attacker: UnitId, defender: UnitId, range: i32) -> bool {
        melee_reach(self, attacker, defender, range)
    }
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32 {
        self.u(unit).stat(stat)
    }
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32 {
        self.u(unit).stat(stat)
    }
    fn defense(&mut self, unit: UnitId) -> i32 {
        // Base defense is armor plus one quarter of dexterity. Apply skill and item percentages with
        // the divisor reversed for nonpositive bases, then the override. Holy Shield adds its first
        // calculation only with a shield and a valid skill and level.
        let u = self.u(unit);
        let mut base = u.stat(stat::ARMORCLASS).wrapping_add(u.stat(stat::DEXTERITY) / 4);
        let pct = u.stat(171).wrapping_add(u.stat(16)).wrapping_add(self.holy_shield_defense_percent(unit));
        let u = self.u(unit);
        base = base.wrapping_add(pct.wrapping_mul(base) / if base > 0 { 100 } else { -100 });
        let over = u.stat(182);
        if over != 0 {
            base = base.wrapping_add(apply_percent(base, over, 100));
        }
        base
    }
    fn attack_rate(&self, unit: UnitId) -> i32 {
        // Player attack rating adds five times dexterity above seven and the class hit factor.
        let u = self.u(unit);
        u.stat(stat::TOHIT) + 5 * (u.stat(stat::DEXTERITY) - 7) + u.stat(1000)
    }
    fn block_rate(&mut self, unit: UnitId, expansion: i32) -> i32 {
        let u = self.u(unit);
        if u.kind == UNIT_MONSTER {
            let class = &self.st.class_rules(unit).class;
            let act2 = class.base_id == 0 && u.room.and_then(|room| room_level(self.st, room))
                .map_or_else(|| self.unit_act(unit) == 1, |level| combat::death_tail::act_of_level(level) == 1);
            return if class.can_block(u.components[7], act2) { u.stat(stat::TOBLOCK).min(75) } else { 0 };
        }
        if u.kind == UNIT_PLAYER {
            return self.player_block_rate(unit, expansion);
        }
        0
    }
    fn in_moving_mode(&self, unit: UnitId) -> bool {
        let u = self.u(unit);
        if u.kind == UNIT_MONSTER {
            matches!(u.mode, mode::WALK | mode::RUN)
                || matches!(u.mode, mode::SKILL1 | mode::SKILL2) && self.st.class_rules(unit).class.base_id == 0x6E
        } else {
            matches!(u.anim.seq.as_ref().map_or(u.mode, |seq| seq.mode), 2 | 3 | combat::pmode::TOWN_WALK)
        }
    }
    fn active_weapon_tohit_bonus(&self, unit: UnitId) -> Option<i32> {
        let weapon = self.equipped_item(self.active_weapon_guid(unit)?)?;
        Some(self.item_bonus(unit, &weapon.profile, 0))
    }
    fn item_stat_bonus_values(&self, unit: UnitId, stat: u16) -> Vec<(i16, i32)> {
        self.stat_bonus_layers(unit, stat)
    }
    fn passive_weapon_block(&self, unit: UnitId) -> i32 {
        self.ass_passive_weapon_block(unit)
    }
    fn weapon_class(&mut self, unit: UnitId, _slot: i32, _transform: i32) -> u32 {
        self.ass_weapon_class(unit)
    }
    fn unit_state(&self, unit: UnitId, state: u32) -> bool {
        self.u(unit).state(state)
    }
    fn mon_type_equiv(&self, a: u32, b: i32) -> bool {
        self.mon_type_counts_as(a as i32, b)
    }
    fn monstats_mon_type(&self, unit: UnitId) -> Option<i32> {
        self.monster_mon_type(unit)
    }
    fn check_monster_type(&mut self, unit: UnitId, kind: u16) -> bool {
        Ctx::check_monster_type(self, unit, kind)
    }
    fn unit_is_marked_boss(&self, unit: UnitId) -> bool {
        self.marked_boss(unit)
    }
    fn merc_type(&self, unit: UnitId) -> i32 {
        self.merc_type_of(unit)
    }
    fn is_demon(&self, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER && self.st.class_rules(unit).class.flag(flag::DEMON)
    }
    fn is_undead(&self, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER
            && (self.st.class_rules(unit).class.flag(flag::L_UNDEAD) || self.st.class_rules(unit).class.flag(flag::H_UNDEAD))
    }
    /// Apply a timed state with default expiry.
    fn set_state_with_expiry(&mut self, args: StateArgs) {
        self.set_state_with_expiry_list(args, Expire::Default);
    }
}

impl Ctx<'_> {
    /// Return the refreshed or attached list index, or `None` if the timed state could not be
    /// applied.
    pub(super) fn set_state_with_expiry_list(&mut self, args: StateArgs, expire: Expire) -> Option<usize> {
        let owner = (self.u(args.unit).kind, self.u(args.unit).guid);
        self.set_state_with_expiry_owner(args, owner, expire)
    }

    /// Specify the owner type and GUID explicitly for states owned by objects such as shrines.
    pub(crate) fn set_state_with_expiry_owner(
        &mut self,
        args: StateArgs,
        owner: (u32, u32),
        expire: Expire,
    ) -> Option<usize> {
        let target = args.target;
        let rules = self.st.class_rules(target);
        if !rules.states.valid(args.state) {
            return None;
        }
        if self.u(target).kind == UNIT_MONSTER && (rules.class.flag(flag::NPC) || !rules.class.flag2(flag::IS_ATT)) {
            return None;
        }
        let mut duration = args.duration_frames;
        let curse = rules.states.flag(args.state, states::flag::CURSE);
        if curse {
            let resistance = self.u(target).stat(stat::CURSE_RESISTANCE);
            if resistance >= 100 {
                return None;
            }
            if resistance != 0 {
                duration -= apply_percent(duration, resistance, 100);
            }
            if self.attracted(target) {
                return None;
            }
        }
        let mut flags = if curse { 0x20 } else { 0 };
        let states = &self.u(target).states;
        let existing = if curse { states.by_flags(0x20) } else { states.by_state(args.state) };
        if let Some(index) = existing {
            let list = &self.u(target).states.lists[index];
            if list.state == args.state && list.skill == args.skill {
                if args.skill_level == list.skill_level {
                    if duration != 0 {
                        let expiry = (self.now() as i32).wrapping_add(duration);
                        self.um(target).states.lists[index].set_timeout(expiry);
                        self.set_event_kind(target, EVENT_REMOVE_STATE, expiry as u32, 0, 0);
                    }
                    return Some(index);
                }
                if args.skill_level < list.skill_level {
                    return None;
                }
            }
            self.remove_stat_list(target, index);
        }
        self.set_state(target, args.state, true);
        let mut expiry = 0;
        if duration != 0 {
            expiry = (self.now() as i32).wrapping_add(duration);
            flags |= 2;
            self.set_event_kind(target, EVENT_REMOVE_STATE, expiry as u32, 0, 0);
        }
        let rules = &self.st.rules.states;
        if rules.flag(args.state, states::flag::EXP) {
            flags |= 0x800;
        }
        if rules.flag(args.state, states::flag::AURA) {
            flags |= 8;
        }
        let (owner_type, owner_guid) = owner;
        let mut list = StatList::new(flags, expiry, owner_type, owner_guid);
        list.state = args.state;
        list.skill = args.skill;
        list.skill_level = args.skill_level;
        if args.stat != u32::MAX {
            list.set_stat(args.stat, args.skill_calc, 0);
        }
        list.expire = expire;
        self.um(target).states.attach(list);
        combat::item_events::sync_state_item_events(self.st, target, [args.stat as i32]);
        self.reconcile_state_vitals(target);
        Some(self.u(target).states.lists.len() - 1)
    }

    /// Apply defensive reduction, damage and hit reactions for a barrel or trap counterattack.
    pub(crate) fn apply_object_counter_attack(&mut self, object_class: i32, victim: UnitId, damage: &mut Damage) {
        if self.u(victim).room.is_none() || self.unit_in_town(victim) || combat::summon::check_for_mode_zero_death(&*self.st, victim) {
            return;
        }
        if self.u(victim).kind == UNIT_MONSTER && !self.st.class_rules(victim).class.flag(flag::KILLABLE) {
            return;
        }
        if self.u(victim).kind == UNIT_PLAYER && self.u(victim).god_mode {
            zero_player_damage(damage);
            return;
        }
        let mut obj_host = ObjectDamageHost { ctx: self };
        defense::apply_defensive_reduction(&mut obj_host, u32::MAX, victim, damage);
        let ctx = obj_host.ctx;
        // Objects have no stat list, so their alignment is zero. A monster on the
        // same side still gets the rolled hit reaction, but takes no life damage.
        if damage.hit_flags & 0x1000 == 0 && AiHost::alignment(ctx, ctx.st.attack_target_owner(victim)) == 0 {
            damage.result_flags &= !3;
            ctx.get_hit_calculation(victim, victim, damage);
            return;
        }
        let hp = ctx.u(victim).stat(stat::HITPOINTS);
        damage.phys = damage.phys.min(hp);
        ctx.apply_healing(victim, damage.abs_life);
        let hp = ctx.u(victim).stat(stat::HITPOINTS);
        let mut new_hp = hp;
        if damage.dmg_total > 0 {
            new_hp = hp.wrapping_sub(damage.dmg_total);
            if new_hp < 0x100 {
                new_hp = 0;
            }
            ctx.um(victim).set(stat::HITPOINTS, new_hp);
        }
        if new_hp > 0 {
            damage.result_flags &= !2;
            let victim_unit = ctx.u(victim);
            if damage.dmg_total != 0 && victim_unit.kind == UNIT_MONSTER && victim_unit.stat(stat::HPREGEN) != 0 {
                ctx.remove_kind(victim, EVENT_STAT_REGEN);
                let frame = ctx.now() + 1;
                ctx.set_event_kind(victim, EVENT_STAT_REGEN, frame, 0, 0);
            }
            if damage.dmg_total != 0 && ctx.u(victim).kind == UNIT_MONSTER {
                ctx.clear_rem_hit_states(victim);
            }
        } else {
            damage.result_flags |= 2;
        }
        if damage.result_flags & 1 != 0 {
            if damage.hit_class & 0xF0 == 0 {
                damage.hit_class = ctx.elemental_hit_class(damage.hit_class, damage);
            }
            ctx.um(victim).last_hit_class = damage.hit_class as u8;
        }
        if ctx.u(victim).state(STATE_UNINTERRUPTABLE) {
            if damage.result_flags & 2 != 0 {
                ctx.set_state(victim, STATE_DEATH_DELAY, true);
            }
            return;
        }
        if ctx.u(victim).kind == UNIT_MONSTER {
            if damage.result_flags & 2 != 0 {
                ctx.kill_monster_by(victim, None, true);
            } else {
                ctx.get_hit_calculation(victim, victim, damage);
            }
        } else {
            ctx.player_hit_from(combat::HitSource::Object(object_class), victim, damage);
        }
    }
}

impl DamageHost for Ctx<'_> {
    fn unit_type(&self, unit: UnitId) -> u32 {
        self.u(unit).kind
    }
    fn seed_mut(&mut self, unit: UnitId) -> &mut Seed {
        &mut self.um(unit).seed
    }
    fn recalc_dual_wield_weapon_stats(&mut self, unit: UnitId, reset: i32) {
        use crate::item::stats::{WeaponStats, can_dual_wield, update_weapon_stats};
        let u = self.u(unit);
        if (u.kind == UNIT_PLAYER && (reset != 0 || can_dual_wield(u.class_id)))
            || (u.kind == UNIT_MONSTER && u.weapon_graph.is_some())
        {
            let selected = self.active_weapon(unit);
            update_weapon_stats(self.st, unit, WeaponStats::Damage { selected, reset: reset != 0 });
        }
    }
    fn apply_equipped_weapon_stats(&mut self, unit: UnitId, reset: i32) {
        use crate::item::stats::{WeaponStats, update_weapon_stats};
        let u = self.u(unit);
        if reset != 0 && (u.kind == UNIT_PLAYER || u.weapon_graph.is_some()) {
            update_weapon_stats(self.st, unit, WeaponStats::Equipped);
        }
    }
    fn alignment(&self, unit: UnitId) -> i32 {
        AiHost::alignment(self, unit)
    }
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32 {
        self.u(unit).stat(stat)
    }
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32 {
        self.u(unit).stat(stat)
    }
    fn set_unit_stat(&mut self, unit: UnitId, stat: u32, value: i32, _layer: u16) {
        self.um(unit).set(stat, value);
    }
    fn is_demon(&self, unit: UnitId) -> bool {
        HitHost::is_demon(self, unit)
    }
    fn is_undead(&self, unit: UnitId) -> bool {
        HitHost::is_undead(self, unit)
    }
    fn merc_type(&self, unit: UnitId) -> i32 {
        self.merc_type_of(unit)
    }
    fn active_weapon(&self, unit: UnitId) -> Option<ItemId> {
        if self.u(unit).kind == UNIT_MONSTER {
            self.monster_melee_weapon(unit)
        } else {
            self.active_weapon_guid(unit)
        }
    }
    fn item_is_a(&mut self, unit: UnitId, item: ItemId, item_type: u32) -> bool {
        self.damage_weapon_profile(unit, item).is_some_and(|w| w.is_a(item_type as i32))
    }
    fn item_stat_bonus_values(&self, unit: UnitId, stat: u16) -> Vec<(i16, i32)> {
        self.stat_bonus_layers(unit, stat)
    }
    fn mon_type_equiv(&self, a: i32, b: i32) -> bool {
        self.mon_type_counts_as(a, b)
    }
    fn monstats_mon_type(&self, unit: UnitId) -> Option<i32> {
        self.monster_mon_type(unit)
    }
    fn monstats_crit(&self, unit: UnitId) -> Option<u8> {
        (self.u(unit).kind == UNIT_MONSTER).then_some(self.st.class_rules(unit).class.crit as u8)
    }
    /// Return 1 for a Barbarian wielding a versatile weapon alongside another arm item, 2 for
    /// two-handed use including a lone versatile weapon, or -1 otherwise.
    fn weapon_handedness(&self, unit: UnitId) -> i32 {
        if self.u(unit).kind == UNIT_MONSTER {
            let Some(gear) = self.monster_gear(unit) else { return -1 };
            let two_handed = gear.items.iter().any(|item| {
                item.mode == crate::item::generate::mode::EQUIPMENT && matches!(item.body_loc, 4 | 5)
                    && gear.tables.item(item.class_id).is_some_and(|row| row.two_handed())
            });
            return if two_handed { 2 } else { -1 };
        }
        let Some(arms) = self.st.combat.arms.get(&unit) else { return -1 };
        let u = self.u(unit);
        let barb = |w: &combat::Equipped| u.kind == UNIT_PLAYER && u.class == 4 && w.profile.one_or_two_handed;
        match (arms.weapon.as_ref(), arms.other.as_ref()) {
            (Some(a), Some(b)) if barb(a) || barb(b) => 1,
            (Some(a), Some(b)) if a.profile.two_handed || b.profile.two_handed => 2,
            (Some(a), None) | (None, Some(a)) if a.profile.two_handed || barb(a) => 2,
            _ => -1,
        }
    }
    fn weapon_damage_bonuses(&mut self, unit: UnitId, item: ItemId) -> (i32, i32, i32) {
        let Some(profile) = self.damage_weapon_profile(unit, item) else { return (0, 0, 0) };
        (profile.str_bonus, profile.dex_bonus, self.item_bonus(unit, &profile, 1))
    }
    fn item_bonus_damage(&mut self, unit: UnitId, item: ItemId, kind: i32) -> i32 {
        match self.damage_weapon_profile(unit, item) {
            Some(profile) => self.item_bonus(unit, &profile, kind as u32),
            None => 0,
        }
    }
    fn dispatch_unit_events(&mut self, kind: u32, target: UnitId, unit: UnitId, damage: &mut Damage) {
        self.dispatch_sorc_events(kind as u8, target, combat::skill_sor::Other::Unit(unit), Some(damage));
    }
    fn set_overlay(&mut self, unit: UnitId, overlay: u32, _arg: i32) {
        self.set_unit_overlay(unit, overlay as i32);
    }
}

impl DefenseHost for Ctx<'_> {
    fn native_states(&self, unit: UnitId) -> Option<(&StateRules, &UnitStates)> {
        self.st.rules.native_d2r.then(|| (&self.st.rules.states, &self.u(unit).states))
    }

    fn current_stat(&self, unit: UnitId, stat: u32) -> i32 {
        self.u(unit).stat(stat)
    }
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32 {
        self.u(unit).stat(stat)
    }
    fn unit_state(&self, unit: UnitId, state: u32) -> bool {
        self.u(unit).state(state)
    }
    fn sanctuary_state(&self) -> Option<u32> {
        self.st.combat.rules.as_ref().map_or(Some(defense::STATE_SANCTUARY), |r| defense::sanctuary_state_from_skills(&r.skills))
    }
    fn is_plain_monster(&self, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER && self.merc_type_of(unit) == 0
    }
    fn is_monster(&self, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER
    }
    fn is_undead(&self, unit: UnitId) -> bool {
        HitHost::is_undead(self, unit)
    }
    fn is_demon(&self, unit: UnitId) -> bool {
        HitHost::is_demon(self, unit)
    }
    fn expansion(&self) -> bool {
        self.st.rules.expansion
    }
    fn difficulty(&self) -> u8 {
        self.st.rules.difficulty
    }
    fn resist_penalty(&self) -> i32 {
        self.st.resist_penalty
    }
    fn experience_multiplier(&self, attacker: UnitId, defender: UnitId) -> i32 {
        let unit = |id: UnitId| {
            let player = self.u(id).kind == UNIT_PLAYER;
            let monster = self.u(id).kind == UNIT_MONSTER;
            let class = monster.then(|| &self.st.class_rules(id).class);
            defense::MultiplierUnit {
                player,
                merc: monster && self.is_hireling(id),
                revive: self.st.combat.summon.has_flag(id, combat::summon::uflag::ISREVIVE),
                boss: class.is_some_and(|class| class.flag(flag::BOSS)),
                flag_bit7: class.is_some_and(|class| class.flag(7)),
            }
        };
        let boss_percent = self.st.combat.rules.as_ref().map(|rules| rules.hireable_boss_damage_percent);
        defense::experience_multiplier_for(Some(unit(attacker)), Some(unit(defender)), attacker == defender, boss_percent)
    }
    fn dispatch_unit_events(&mut self, kind: u32, defender: UnitId, attacker: UnitId, damage: &mut Damage) {
        if kind == defense::UNIT_EVENT_ABSORB_RESISTED_DAMAGE {
            if self.st.rules.native_d2r && self.u(defender).kind == UNIT_PLAYER && damage.dmg_total > 0 {
                self.blood_oath_transfer(attacker, defender, damage);
            }
            return;
        }
        self.dispatch_sorc_events(kind as u8, defender, combat::skill_sor::Other::Unit(attacker), Some(damage));
    }
}

/// Object counterattacks use `u32::MAX` as a non-monster attacker with zero pierce and a 100%
/// experience multiplier.
struct ObjectDamageHost<'a, 'b> {
    ctx: &'a mut Ctx<'b>,
}

impl DefenseHost for ObjectDamageHost<'_, '_> {
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32 {
        if unit == u32::MAX { 0 } else { self.ctx.u(unit).stat(stat) }
    }
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32 {
        if unit == u32::MAX { 0 } else { self.ctx.u(unit).stat(stat) }
    }
    fn unit_state(&self, unit: UnitId, state: u32) -> bool {
        unit != u32::MAX && self.ctx.u(unit).state(state)
    }
    fn sanctuary_state(&self) -> Option<u32> {
        self.ctx.st.combat.rules.as_ref().map_or(Some(defense::STATE_SANCTUARY), |r| defense::sanctuary_state_from_skills(&r.skills))
    }
    fn is_plain_monster(&self, unit: UnitId) -> bool {
        unit != u32::MAX && self.ctx.u(unit).kind == UNIT_MONSTER && self.ctx.merc_type_of(unit) == 0
    }
    fn is_monster(&self, unit: UnitId) -> bool {
        unit != u32::MAX && self.ctx.u(unit).kind == UNIT_MONSTER
    }
    fn is_undead(&self, unit: UnitId) -> bool {
        unit != u32::MAX && HitHost::is_undead(self.ctx, unit)
    }
    fn is_demon(&self, unit: UnitId) -> bool {
        unit != u32::MAX && HitHost::is_demon(self.ctx, unit)
    }
    fn expansion(&self) -> bool {
        self.ctx.st.rules.expansion
    }
    fn difficulty(&self) -> u8 {
        self.ctx.st.rules.difficulty
    }
    fn resist_penalty(&self) -> i32 {
        self.ctx.st.resist_penalty
    }
    fn experience_multiplier(&self, _attacker: UnitId, _defender: UnitId) -> i32 {
        100
    }
    fn dispatch_unit_events(&mut self, _kind: u32, _defender: UnitId, _attacker: UnitId, _damage: &mut Damage) {}
}

#[cfg(test)]
mod corpse_airborne_tests {
    use super::*;
    use crate::egress::frame::Game;

    #[test]
    fn airborne_corpse_is_untargetable_and_lands_on_nearest_walkable_tile() {
        let mut rules = crate::monster::live_tests::fixture_rules();
        rules.class.flags2 |= 1 << 7; // M2_CORPSE_SEL
        let mut game = Game::default();
        let mut grid = crate::path::RoomGrid::new(0, 0, 40, 40, false);
        // Mark tile (25, 25) as solid wall (0x0005), leaving neighbors walkable.
        let wall_idx = ((25 - grid.y0) * grid.width + (25 - grid.x0)) as usize;
        grid.cells[wall_idx] = 0x0005;
        let mut map = CollisionMap::default();
        map.rooms.push(grid);
        let spawn = SpawnSpec {
            guid: 500,
            x: 10,
            y: 10,
            seed: (1, 2),
            room: 0,
            class: None,
            creation_level: None,
        };
        let mut area = Area::with_map(rules, Vec::new(), &game, &[], &[spawn], MonsterRegion::default(), map);
        // Kill the monster cleanly into DEAD corpse mode.
        let uid = area.st.units.iter().position(|u| u.guid == 500).unwrap() as UnitId;
        area.st.units[uid as usize].mode = mode::DEAD;
        area.st.units[uid as usize].set(stat::HITPOINTS, 0);

        // Grounded corpse is selectable and consumable.
        let (sel_before, cons_before) = area.with_game_ctx(Some(&mut game), |ctx| {
            (ctx.is_selectable_corpse(uid), ctx.corpse_consumable(uid, false))
        });
        assert!(sel_before);
        assert!(cons_before);

        // Snapshot reports dead grounded corpse.
        let snap = area.query_monsters_and_corpses();
        assert_eq!(snap.len(), 1);
        assert_eq!((snap[0].unit_id, snap[0].x, snap[0].y, snap[0].is_corpse, snap[0].airborne), (500, 10, 10, true, false));

        // Mark airborne -> corpse becomes completely untargetable by all corpse skills.
        assert!(area.set_corpse_airborne(500, true));
        let (sel_air, cons_air) = area.with_game_ctx(Some(&mut game), |ctx| {
            (ctx.is_selectable_corpse(uid), ctx.corpse_consumable(uid, false))
        });
        assert!(!sel_air);
        assert!(!cons_air);

        // Land onto wall tile (25, 25) -> snaps to adjacent walkable tile, clears airborne, re-enables skills at new pos.
        let landed = area.land_corpse(500, 25, 25).expect("corpse landed");
        assert_ne!(landed, (25, 25), "must not land on wall tile");
        assert!((landed.0 - 25).abs().max((landed.1 - 25).abs()) == 1, "snaps to nearest walkable neighbor: {landed:?}");
        assert_eq!(area.st.units[uid as usize].pos, landed);
        assert!(!area.st.units[uid as usize].airborne);
        assert!(area.st.units[uid as usize].do_update, "landing queues normal 0x69 corpse position sync");
        let (sel_after, cons_after) = area.with_game_ctx(Some(&mut game), |ctx| {
            (ctx.is_selectable_corpse(uid), ctx.corpse_consumable(uid, false))
        });
        assert!(sel_after);
        assert!(cons_after);
        // Consumed corpses (STATE_CORPSE_NODRAW) are no longer reported as grabbable corpses.
        area.with_ctx(|ctx| ctx.set_state(uid, combat::skill_bar::STATE_CORPSE_NODRAW, true));
        let snap_consumed = area.query_monsters_and_corpses();
        assert!(!snap_consumed[0].is_corpse);
    }

    #[test]
    fn make_dead_corpse_transitions_fresh_monster_into_selectable_non_blocking_corpse() {
        let mut rules = crate::monster::live_tests::fixture_rules();
        rules.class.flags2 |= 1 << 7; // M2_CORPSE_SEL
        rules.class.velocity = 6;
        let mut game = Game::default();
        let grid = crate::path::RoomGrid::new(0, 0, 40, 40, false);
        let mut map = CollisionMap::default();
        map.rooms.push(grid);
        let spawn = SpawnSpec {
            guid: 600,
            x: 15,
            y: 15,
            seed: (3, 4),
            room: 0,
            class: None,
            creation_level: None,
        };
        let mut area = Area::with_map(rules, Vec::new(), &game, &[], &[spawn], MonsterRegion::default(), map);
        let uid = area.st.units.iter().position(|u| u.guid == 600).unwrap() as UnitId;
        let max_hp = area.st.units[uid as usize].stat(stat::MAXHP);
        assert!(max_hp > 0);
        // Live monster holds COLLIDE_MONSTER before corpse placement.
        assert_ne!(area.st.map.cell(Some(0), 15, 15).unwrap_or(0) & crate::path::COLLIDE_MONSTER, 0);

        let selectable = area.make_dead_corpse(600).expect("corpse placed");
        assert!(selectable);
        let u = &area.st.units[uid as usize];
        assert_eq!(u.mode, mode::DEAD);
        assert_eq!(u.stat(stat::HITPOINTS), 0);
        assert_eq!(u.stat(stat::MAXHP), max_hp);
        assert!(!u.airborne);
        assert_eq!(area.st.map.cell(Some(0), 15, 15).unwrap_or(0) & crate::path::COLLIDE_MONSTER, 0);
        assert_eq!(area.with_ctx(|ctx| ctx.timers.pending(TimerFamily::Monster, uid, EVENT_AI_THINK)), 0);
        let (sel, cons) = area.with_game_ctx(Some(&mut game), |ctx| {
            (ctx.is_selectable_corpse(uid), ctx.corpse_consumable(uid, false))
        });
        assert!(sel);
        assert!(cons);
        let snap = area.query_monsters_and_corpses();
        assert_eq!(snap.len(), 1);
        assert!(snap[0].is_corpse && !snap[0].alive && !snap[0].airborne);
    }
}

#[cfg(test)]
mod state_derived_tests {
    use super::*;
    use crate::item::statlist::{StateOps, build_stat_costs};

    const STRENGTH: u32 = 0;
    const ENERGY: u32 = 1;
    const DEXTERITY: u32 = 2;
    const VITALITY: u32 = 3;
    const ARMORCLASS: u32 = 31;
    const ARMOR_PERCENT: u32 = 94;
    const STRENGTH_PERCENT: u32 = 90;
    const DEXTERITY_PERCENT: u32 = 91;
    const VITALITY_PERCENT: u32 = 92;
    const ENERGY_PERCENT: u32 = 93;
    const MAXHP: u32 = stat::MAXHP;
    const MAXMANA: u32 = combat::cstat::MAXMANA;
    const MAXSTAMINA: u32 = combat::cstat::MAXSTAMINA;

    fn ops() -> std::sync::Arc<StateOps> {
        let mut rows = vec![vec![0u8; 0x144]; 100];
        for row in &mut rows {
            row[0x56..0x5E].fill(0xFF);
        }
        let mut set = |id: u32, op: u8, targets: &[u32]| {
            rows[id as usize][0x54] = op;
            for (slot, &target) in targets.iter().enumerate() {
                let at = 0x58 + 2 * slot;
                rows[id as usize][at..at + 2].copy_from_slice(&(target as u16).to_le_bytes());
            }
        };
        set(STRENGTH_PERCENT, 11, &[STRENGTH]);
        set(DEXTERITY_PERCENT, 11, &[DEXTERITY]);
        set(VITALITY_PERCENT, 11, &[VITALITY]);
        set(ENERGY_PERCENT, 11, &[ENERGY]);
        set(ENERGY, 8, &[MAXMANA]);
        set(VITALITY, 9, &[MAXHP, MAXSTAMINA]);
        set(ARMOR_PERCENT, 1, &[ARMORCLASS]);
        set(ITEM_ARMOR_PERCENT, 1, &[ARMORCLASS]);
        set(stat::ITEM_MAXHP_PERCENT, 11, &[MAXHP]);
        std::sync::Arc::new(StateOps::new(&build_stat_costs(&rows)))
    }

    fn area() -> Area {
        let mut game = Game::default();
        let vitals = crate::egress::vitals::PlayerVitals { hitpoints: 100 << 8, max_life: 100 << 8, position: (100, 100), ..Default::default() };
        game.clients.push(Client { guid: 10, room: Some(1), unit: Some(vitals), ..Default::default() });
        let player = PlayerSpec {
            client: 0, strength: 100, dexterity: 50, armor_class: 100, tohit: 0, tohit_factor: 5,
            seed: (1, 2), vitality: 20, energy: 10, stats: &[],
        };
        let spawn = SpawnSpec { guid: 20, x: 101, y: 100, seed: (3, 4), room: 1, class: None, creation_level: None };
        let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player], &[spawn]);
        let player = &mut area.st.units[0];
        player.states.ops = Some(ops());
        player.vital_rates = (12, 4, 8);
        for (id, value) in [(MAXHP, 100 << 8), (stat::HITPOINTS, 100 << 8), (MAXMANA, 50 << 8), (MAXSTAMINA, 80 << 8)] {
            player.set(id, value);
        }
        player.set(ARMORCLASS, 100);
        area
    }

    fn list(stats: &[(u32, i32)]) -> StatList {
        let mut list = StatList::new(0, 0, 0, 10);
        list.state = 20;
        for &(id, value) in stats {
            list.set_stat(id, value, 0);
        }
        list
    }

    #[test]
    fn state_percentages_scale_attributes_and_chain_into_vitals() {
        let mut area = area();
        let player = &mut area.st.units[0];
        player.states.attach(list(&[(STRENGTH_PERCENT, 50), (DEXTERITY_PERCENT, 10), (VITALITY_PERCENT, 100), (ENERGY_PERCENT, 50)]));
        assert_eq!([STRENGTH, DEXTERITY, VITALITY, ENERGY].map(|id| player.stat(id)), [150, 55, 40, 15]);
        assert_eq!(player.stat(MAXHP), (100 << 8) + 20 * 12 * 64);
        assert_eq!(player.stat(MAXSTAMINA), (80 << 8) + 20 * 4 * 64);
        assert_eq!(player.stat(MAXMANA), (50 << 8) + 5 * 8 * 64);
        // The maximum life percentage does not scale vitality's life.
        player.states.attach(list(&[(stat::ITEM_MAXHP_PERCENT, 10)]));
        assert_eq!(player.stat(MAXHP), (110 << 8) + 20 * 12 * 64);
    }

    #[test]
    fn flat_attribute_and_armor_ops_revert_when_the_state_ends() {
        let mut area = area();
        let ids = [MAXHP, MAXMANA, MAXSTAMINA, ARMORCLASS];
        let before = ids.map(|id| area.st.units[0].stat(id));
        area.st.units[0].states.attach(list(&[(ENERGY, 4), (VITALITY, 5), (ARMOR_PERCENT, 50)]));
        area.st.reconcile_state_vitals(0);
        let player = &area.st.units[0];
        assert_eq!(ids.map(|id| player.stat(id)), [before[0] + 5 * 12 * 64, before[1] + 4 * 8 * 64, before[2] + 5 * 4 * 64, 150]);
        assert_eq!(player.stat(stat::HITPOINTS), player.stat(MAXHP), "full life stays full");
        area.st.units[0].states.lists.clear();
        area.st.reconcile_state_vitals(0);
        let player = &area.st.units[0];
        assert_eq!(ids.map(|id| player.stat(id)), before);
        assert_eq!(player.stat(stat::HITPOINTS), before[0]);
    }

    #[test]
    fn enhanced_defense_on_a_state_is_applied_once() {
        let mut area = area();
        let defense = |area: &mut Area| area.with_ctx(|ctx| hit::HitHost::defense(ctx, 0));
        let before = defense(&mut area);
        area.st.units[0].states.attach(list(&[(ITEM_ARMOR_PERCENT, 100)]));
        assert_eq!(area.st.units[0].stat(ARMORCLASS), 100);
        assert_eq!(defense(&mut area), 2 * before);
    }

    #[test]
    fn missed_melee_swing_reaches_the_attack_events() {
        let mut area = area();
        area.st.combat.rules = Some(combat::CombatRules::default());
        // Cast-on-attack draws from its owner's seed once the melee flag is present.
        let packed = (ENERGY << 16) as i32;
        for (unit, kind) in [(0, 7), (1, 3)] {
            area.st.combat.sorc.add_event(unit, combat::skill_sor::UnitEvent { kind, skill: packed, level: 0, func: 20, queue: 2, owner: packed });
            area.st.units[unit as usize].set(ENERGY, 100);
        }
        let before = [area.st.units[0].seed.clone(), area.st.units[1].seed.clone()];
        area.st.units[0].combat_queue.push(CombatEntry { target: 1, damage: Damage::default() });
        area.with_ctx(|ctx| ctx.process_combat_queue_entry(0, 1));
        assert_ne!(area.st.units[0].seed, before[0], "domeleeattack");
        assert_ne!(area.st.units[1].seed, before[1], "attackedinmelee");
        assert!(area.st.units[0].combat_queue.is_empty());
    }

    #[test]
    fn only_the_attract_skills_target_state_counts_as_attract() {
        let mut area = area();
        area.st.rules.states.flags.resize(256, 0);
        let rules = area.st.rules.states.clone();
        area.st.units[1].states.set(&rules, STATE_ATTRACT, true);
        area.st.units[1].states.set(&rules, 120, true);
        let attracted = |area: &mut Area| area.with_ctx(|ctx| ctx.attracted(1));
        assert!(attracted(&mut area), "without a skill table the native state counts");
        let row = |srvdofunc, auratargetstate| combat::SkillRow { srvdofunc, auratargetstate, ..Default::default() };
        let mut with = |skills: Vec<combat::SkillRow>| {
            area.st.combat.rules = Some(combat::CombatRules { skills: skills.into(), ..Default::default() });
            attracted(&mut area)
        };
        assert!(!with(vec![row(30, STATE_ATTRACT as i32)]), "a repurposed state");
        assert!(with(vec![row(59, 120)]));
    }

    #[test]
    fn the_valkyrie_state_needs_the_valkyrie_summon_skill() {
        let mut area = area();
        area.st.rules.states.flags.resize(256, 0);
        let rules = area.st.rules.states.clone();
        area.st.units[1].states.set(&rules, combat::summon::STATE_VALKYRIE, true);
        let valkyrie = |area: &mut Area| area.st.has_valkyrie_state(1);
        assert!(valkyrie(&mut area), "without a skill table the native state counts");
        let mut with = |srvdofunc| {
            let skills = vec![combat::SkillRow { srvdofunc, ..Default::default() }];
            area.st.combat.rules = Some(combat::CombatRules { skills: skills.into(), ..Default::default() });
            valkyrie(&mut area)
        };
        assert!(!with(66), "a repurposed state");
        assert!(with(16));
    }

    #[test]
    fn the_ai_host_reads_repurposed_states_from_the_skill_table() {
        let mut area = area();
        let queries = |area: &mut Area| {
            area.with_ctx(|ctx| {
                let view = ai_view::AiView { ctx, unit: 2 };
                (view.state_granted_by(23, 22), view.state_unclaimed(184), view.attached_state())
            })
        };
        assert_eq!(queries(&mut area), (true, true, Some(143)));
        let row = combat::SkillRow { srvdofunc: 30, auratargetstate: 184, aurastate: 22, ..Default::default() };
        area.st.combat.rules = Some(combat::CombatRules { skills: vec![row].into(), ..Default::default() });
        assert_eq!(queries(&mut area), (false, false, None));
        let retail = [(23, 22), (129, 143)]
            .map(|(srvdofunc, aurastate)| combat::SkillRow { srvdofunc, aurastate, auratargetstate: -1, passivestate: -1, ..Default::default() });
        area.st.combat.rules = Some(combat::CombatRules { skills: retail.to_vec().into(), ..Default::default() });
        assert_eq!(queries(&mut area), (true, true, Some(143)));
    }

    #[test]
    fn cyclic_vital_ops_terminate_without_overflow() {
        const HP_FROM_MANA: u32 = 95;
        const MANA_FROM_HP: u32 = 96;
        const HP_SELF: u32 = 97;
        let mut rows = vec![vec![0u8; 0x144]; 100];
        for row in &mut rows {
            row[0x56..0x5E].fill(0xFF);
        }
        let mut set_op2 = |id: u32, base: u32, target: u32| {
            rows[id as usize][0x54] = 2;
            rows[id as usize][0x55] = 8; // shift right by 8 so scaled values stay bounded
            rows[id as usize][0x56..0x58].copy_from_slice(&(base as u16).to_le_bytes());
            rows[id as usize][0x58..0x5A].copy_from_slice(&(target as u16).to_le_bytes());
        };
        set_op2(HP_FROM_MANA, MAXMANA, MAXHP);
        set_op2(MANA_FROM_HP, MAXHP, MAXMANA);
        set_op2(HP_SELF, MAXHP, MAXHP);
        let mut area = area();
        let player = &mut area.st.units[0];
        player.states.ops = Some(std::sync::Arc::new(StateOps::new(&build_stat_costs(&rows))));
        player.states.attach(list(&[(HP_FROM_MANA, 1), (MANA_FROM_HP, 1), (HP_SELF, 1)]));
        assert!(player.stat(MAXHP) > 100 << 8);
        assert!(player.stat(MAXMANA) > 50 << 8);
    }
}

#[cfg(test)]
mod player_regen_sync_tests {
    use super::*;

    #[test]
    fn sync_carries_life_and_prevent_heal_states_to_player_vitals() {
        let mut area = crate::monster::live_tests::kill_award_area();
        area.st.rules.states.flags.resize(186, 0);
        area.st.rules.states.flags[2] |= 1 << combat::poison::FLAG_LIFE;
        let client = crate::egress::frame::Client { unit: Some(Default::default()), ..Default::default() };
        let mut game = Game { clients: vec![client.clone(), client], ..Default::default() };
        area.st.units[0].set(stat::HPREGEN, 30);
        let vitals = |game: &Game| game.clients[0].unit.map(|v| (v.suppressed_hpregen, v.prevent_heal)).unwrap();
        area.sync_players_out(&mut game);
        assert_eq!(vitals(&game), (0, false));
        let states = area.st.rules.states.clone();
        area.st.units[0].states.set(&states, 2, true);
        area.st.units[0].states.set(&states, combat::poison::STATE_PREVENTHEAL, true);
        area.sync_players_out(&mut game);
        assert_eq!(vitals(&game), (30, true));
    }
}
