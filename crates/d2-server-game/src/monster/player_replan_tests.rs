use super::*;
use crate::item::{ground::Loot, walk::{self, WalkAction, WalkRequest}};
use d2_gs::skill_casts::parse_cast;

fn pursuit() -> (Game, Area) {
    let mut player = archer_client(0xFFFF, 0).client;
    player.class = 3;
    player.room = Some(0);
    let mut target = observer_client(0xFFFF).client;
    target.room = Some(0);
    target.unit.as_mut().unwrap().position = (112, 100);
    let game = Game { clients: vec![player, target], ..Default::default() };
    let mut area = Area::new(monster_rules(1, [8; 3]), &game, &[archer_spec(), observer_spec()], &[]);
    area.st.combat.rules = Some(installed_combat_rules());
    area.st.loot = Some(Loot::new(inventory_moves::loot_data(), inventory_moves::LOOT_SEED));
    (game, area)
}

fn observer_mode(game: &Game, area: &Area) -> CastPacket {
    let player = &area.st.units[0];
    assert!(player_linked(&area.st, player));
    assert!(player_parts(&area.st, game, 0, player).mode.is_empty());
    let packets = player_parts(&area.st, game, 1, player).mode;
    assert_eq!(packets.len(), 1);
    parse_cast(&packets[0]).unwrap().0
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skill_approach_refreshes_the_observer_without_consuming_the_request() {
    let (mut game, mut area) = pursuit();
    let request = WalkRequest {
        client: 0,
        unit_type: 0,
        guid: OBSERVER_GUID,
        action: WalkAction::Skill { id: skill::ATTACK, left: true },
    };
    walk::start_skill(&mut area, &mut game, request);
    area.clear_update_data();
    area.relocate_player(1, 112, 105);
    assert!(walk::step(&mut area.st, &mut game).is_empty());
    assert!(!area.st.units[0].do_update);
    area.relocate_player(1, 112, 106);
    assert!(walk::step(&mut area.st, &mut game).is_empty());
    assert_eq!(area.st.pending_interacts[&0], request);
    let CastPacket::ToTarget { unit_id, target_type, target_id, x, y, .. } = observer_mode(&game, &area) else {
        panic!("expected an approach to the moving player")
    };
    assert_eq!((unit_id, target_type, target_id), (ARCHER_GUID, 0, OBSERVER_GUID));
    assert_eq!((i32::from(x), i32::from(y)), area.st.units[0].pos);
    area.clear_update_data();
    assert!(walk::step(&mut area.st, &mut game).is_empty());
    assert!(!area.st.units[0].do_update);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn targeted_charge_refreshes_its_cast_even_when_replacement_fails() {
    let (game, mut area) = pursuit();
    area.st.units[0].mode = pmode::SEQUENCE;
    area.st.units[0].target = Some(1);
    area.st.combat.current_skill.insert(0, 107);
    area.st.combat.skill_levels.entry(0).or_default().insert(107, 1);
    assert!(area.with_ctx(|ctx| ctx.pal_start(0, 107, 1)));
    area.clear_update_data();
    area.relocate_player(1, 112, 106);
    assert!(!area.with_ctx(|ctx| ctx.charge_movement(0)));
    assert!(matches!(observer_mode(&game, &area), CastPacket::OnUnit {
        unit_id: ARCHER_GUID, skill: 107, target_type: 0, target_id: OBSERVER_GUID, ..
    }));
    area.clear_update_data();
    assert!(!area.with_ctx(|ctx| ctx.charge_movement(0)));
    assert!(!area.st.units[0].do_update);

    // The target leaves the search radius. The path ends before the skill resolves.
    area.st.units[1].pos = (112, 220);
    assert!(area.with_ctx(|ctx| ctx.charge_movement(0)));
    assert!(area.st.units[0].do_update);
    assert!(!area.st.units[0].path.dynamic.as_mut().unwrap().take_owner_update());
}
