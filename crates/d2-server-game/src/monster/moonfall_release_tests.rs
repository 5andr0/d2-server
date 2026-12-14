use super::inventory_moves::{carry, equipped, loot_area};
use super::*;
use crate::item::{affix, drop::quality, stats};
use crate::monster::damage::Damage;
use crate::monster::live::unit_queue::QueuedMsg;

const METEOR: i32 = 56;
const CHARGE: u32 = ((METEOR as u32) << 6) | 11;
const ON_HIT: u32 = (198 << 16) | ((METEOR as u32) << 6) | 6;

fn charges(area: &Area, owner: u32) -> i32 {
    let node = item_charges::charged_node(&area.st, 0, METEOR, owner).unwrap();
    assert_eq!((node.owner, node.level, node.layer), (owner, 11, CHARGE as u16));
    node.charges
}

fn moonfall() -> (Area, u32) {
    let (mut area, _) = loot_area(&[]);
    area.st.rules.states = sorc::installed_states().clone();
    let player = &mut area.st.units[0];
    player.room = Some(0);
    player.set(stat::LEVEL, 90);
    player.set(stat::STRENGTH, 200);
    player.set(stat::DEXTERITY, 200);
    let loot = area.st.loot.as_mut().unwrap();
    let data = loot.data.clone();
    let index = data.tables.uniques.iter().position(|row| row.name == b"Moonfall").unwrap();
    assert_eq!(data.tables.uniques[index].code.to_le_bytes(), *b"9mt ");
    let owner = carry(loot, b"9mt ", |item| {
        equipped(4)(item);
        item.mods.clear();
        item.quality = quality::UNIQUE;
        item.file_index = index as i32;
        affix::apply_affix_stats(&data.tables, item, 3, None);
        // Refill the randomly initialized charge count before each cast.
        let stat = item_charges::STAT_ITEM_CHARGED_SKILL;
        let list = item.mods.iter_mut().find(|m| m.get(stat, CHARGE) != 0).unwrap();
        assert_eq!(list.get(stat, CHARGE) >> 8, 60);
        list.set(stat, CHARGE, (60 << 8) | 60);
    });
    stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(area.st.units[0].item_stats[&ON_HIT], 5);
    assert_eq!(charges(&area, owner), 60);
    area.st.units[0].set(cstat::MANA, 500 << 8);
    (area, owner)
}

fn check_meteor(area: &Area, level: i32, blocked: bool) {
    let mut flights = area.st.combat.flights.values().filter(|f| f.missile == 101);
    let cast = flights.next().map(|f| (f.owner, f.skill, f.level));
    assert_eq!(cast, (!blocked).then_some((0, METEOR, level)));
    assert!(flights.next().is_none());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charged_meteor_pays_and_starts_delay_only_on_release() {
    for wall in [None, Some(1), Some(0)] {
        let (mut area, owner) = moonfall();
        let at = (110, 108);
        area.st.combat.current_skill.insert(0, METEOR);
        area.st.combat.current_owner.insert(0, (METEOR, owner));
        area.st.combat.sorc.cursor.insert(0, at);
        assert!(area.with_ctx(|ctx| ctx.srv_start_skill(0, METEOR)));
        assert_eq!(charges(&area, owner), 60);
        if let Some(dx) = wall {
            area.st.map.add_width(Some(0), at.0 + dx, at.1, 1, 4);
        }
        area.with_ctx(|ctx| ctx.spawn_missile_function_at(0, METEOR, 11));
        let blocked = wall == Some(0);
        assert!(area.st.combat.do_done.contains(&0));
        check_meteor(&area, 11, blocked);
        assert_eq!(charges(&area, owner), if blocked { 60 } else { 59 });
        let states = &area.st.units[0].states;
        assert_eq!(states.get(STATE_SKILLDELAY), !blocked);
        let timeout = states.by_state(STATE_SKILLDELAY).map(|i| states.lists[i].timeout);
        assert_eq!(timeout, (!blocked).then_some(area.st.frame as i32 + 30));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn striking_meteor_queues_only_on_release_and_never_spends_charges() {
    for wall in [None, Some(1), Some(0)] {
        let (mut area, owner) = moonfall();
        let victim = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap();
        let target = victim.id;
        let (x, y) = victim.pos;
        let message = QueuedMsg::CastOnUnit {
            skill: METEOR as u16, level: 6, target_type: victim.kind as u8, target_guid: victim.guid, item_effect: 1,
        };
        if let Some(dx) = wall {
            area.st.map.add_width(Some(0), x + dx, y, 1, 4);
        }
        item_events::sync_player_item_events(&mut area.st, 0);
        area.st.units[0].queue.clear();
        area.st.units[0].seed = Seed::from_words(0, 4);
        let mut rolled = area.st.units[0].seed.clone();
        assert_eq!(rolled.draw() % 100, 4);
        let mut strike = Damage { result_flags: 5, hit_flags: 0x20, ..Damage::default() };
        area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, 0, skill_sor::Other::Unit(target), Some(&mut strike)));
        let blocked = wall == Some(0);
        if blocked {
            assert_eq!(area.st.units[0].seed, rolled);
            assert!(area.st.units[0].queue.is_empty());
        } else {
            assert_eq!(area.st.units[0].queue, [message]);
        }
        check_meteor(&area, 6, blocked);
        assert_eq!(charges(&area, owner), 60);
        assert!(!area.st.units[0].states.get(STATE_SKILLDELAY));
    }
}
