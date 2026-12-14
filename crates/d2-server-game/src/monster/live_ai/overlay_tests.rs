use super::*;
use crate::monster::ai::UNIT_MONSTER;
use crate::monster::ai_uber::CLASS_DEMON_HOLE;
use crate::monster::live::combat;
use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

fn overlays(area: &mut Area, game: &Game, recipient: usize, unit: usize) -> Vec<CastPacket> {
    area.monster_update(game, recipient, unit, Some(recipient as UnitId))
        .iter()
        .filter_map(|packet| match ServerMessage::decode(packet).ok()? {
            ServerMessage::Cast(overlay @ CastPacket::Overlay { .. }) => Some(overlay),
            _ => None,
        })
        .collect()
}

#[test]
fn last_valid_ai_overlay_reaches_each_observer_for_one_frame() {
    let (game, mut area) = mode_observers();
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();
    let target = ai_id(2) as i32;
    with_view(&mut area, 2, |v| {
        v.call(B::SetOverlay, &[target, 0x2E, 0]);
        v.call(B::SetOverlay, &[target, 0x96, 0]);
        v.call(B::SetOverlay, &[target, -1, 0]);
        v.call(B::SetOverlay, &[0, 0xCA, 0]);
    });
    assert_eq!(area.st.combat.overlays, BTreeMap::from([(2, 0x96)]));
    assert!(area.monster_linked(2));
    let unit_id = area.st.units[2].guid;
    for recipient in 0..2 {
        assert_eq!(overlays(&mut area, &game, recipient, 2), [CastPacket::Overlay { unit_type: UNIT_MONSTER as u8, unit_id, overlay: 0x96 }]);
    }
    combat::end_frame(&mut area.st);
    assert!(!area.monster_linked(2));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sand_raiders_queue_their_charge_color_at_the_threshold() {
    let data = installed();
    for (class, overlay) in [(29, 0x2E), (30, 0x96)] {
        let mut area = data.area(Fixture::new(CLASSIC, &[(class, (100, 100))], &[(104, 100)]));
        let raider = monster_ai(&mut area, 1);
        raider.ai.arg0 = raider.stats.aip(4, CLASSIC.difficulty) - 1;
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkSandRaider"]);
        assert_eq!(area.st.combat.overlays, BTreeMap::from([(1, overlay)]));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_the_demon_hole_marks_its_spawn_with_an_overlay() {
    let data = installed();
    let game = Game { clients: vec![client(0, (104, 100))], ..Game::default() };
    for (hole, minion) in [(CLASS_DEMON_HOLE, 0x2C8), (321, 19)] {
        let mut area = data.area(Fixture { extra: &[minion], ..Fixture::new(EXPANSION, &[(hole, (100, 100))], &[(104, 100)]) });
        area.st.init_mark = area.st.units.len();
        area.st.units[1].mode = mode::SKILL4;
        let spawner = monster_ai(&mut area, 1);
        spawner.ai.arg0 = 1;
        spawner.ai.arg1 = 1;
        area.st.frame = 2;
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkEvilHole"]);
        assert_eq!(area.st.units.len(), 3, "expected one spawn from class {hole}");
        assert_eq!(area.st.units[2].class_id, minion);
        assert!(!area.st.combat.overlays.contains_key(&1));
        let unit_id = area.st.units[2].guid;
        let sent = overlays(&mut area, &game, 0, 2);
        if hole == CLASS_DEMON_HOLE {
            assert_eq!(sent, [CastPacket::Overlay { unit_type: UNIT_MONSTER as u8, unit_id, overlay: 0xCA }]);
        } else {
            assert!(sent.is_empty());
        }
    }
}
