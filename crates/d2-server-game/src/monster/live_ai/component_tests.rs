use super::*;
use crate::data_source::DataSource;
use crate::egress::frame::Game;
use crate::live_handoff::{ClassTables, LiveGame};
use crate::monster::ai_act4;
use crate::monster::general_ai_table::GENERAL_AI;
use crate::monster::live::{Area, SpawnSpec};

fn pair(rules: Rules) -> Area {
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    Area::new(rules, &Game::default(), &[], &[spawn, SpawnSpec { guid: 33, x: 112, ..spawn }])
}

#[test]
fn component_reads_the_requested_monster_without_rerolling() {
    let mut area = pair(crate::monster::live_tests::fixture_rules());
    area.st.units[0].components[10] = 2;
    area.st.units[1].components[10] = 3;
    area.st.units[1].components[11] = 1;
    let seed = area.st.units[1].seed.words();
    area.with_ctx(|ctx| {
        let view = AiView { ctx, unit: 0 };
        assert_eq!(view.monster_component(ai_id(0), 10), 2);
        assert_eq!(view.monster_component(ai_id(1), 10), 3);
        assert_eq!(view.monster_component(ai_id(1), 11), 1);
        assert_eq!(view.monster_component(ai_id(1), 16), 0);
        for id in [0, ai_id(2), OBJECT_BASE] {
            assert_eq!(view.monster_component(id, 10), 0);
        }
    });
    assert_eq!(area.st.units[1].seed.words(), seed);
    area.st.units[1].kind = UNIT_PLAYER;
    area.with_ctx(|ctx| assert_eq!(AiView { ctx, unit: 0 }.monster_component(ai_id(1), 10), 0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_knight_components_and_abyss_missile_gate() {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let tables = ClassTables::read(&mut archives).unwrap();
    let game = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
    for class in [311, 312, 701, 702, 713] {
        let rules = tables.rules(class, game).unwrap();
        let name = GENERAL_AI[rules.ai.ai as usize].main;
        assert_eq!(name, if class == 311 { "ThinkAbyssKnight" } else { "ThinkOblivionKnight" });
        assert_eq!(rules.ai.skills[0], 335);
        assert_eq!(rules.class.components.counts[10], 4);
        let mut area = pair(rules);
        let rolled = area.st.units[0].components[10];
        assert!(rolled < 4);
        area.with_ctx(|ctx| assert_eq!(AiView { ctx, unit: 0 }.monster_component(ai_id(0), 10), rolled));
    }

    // Four is outside the installed choices. Supply it explicitly to exercise the rejected cast.
    for (component, cooldown) in [(3, 1), (4, 0)] {
        let mut area = pair(tables.rules(311, game).unwrap());
        area.st.units[0].components[10] = component;
        let mut knight = area.st.units[0].ai.clone().unwrap();
        knight.id = ai_id(0);
        let param = AiParam { target: Some(ai_id(1)), distance: 10, engaged: false };
        area.with_ctx(|ctx| {
            ai_act4::think("ThinkAbyssKnight").unwrap()(&mut AiView { ctx, unit: 0 }, &mut knight, &param);
        });
        assert_eq!(knight.ai.arg0, cooldown);
    }
}
