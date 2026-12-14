//! A full pet refresh can kill a Raven before a later entry raises the cap again.

use super::{LiveWorld, clone_tests::player, itemtail_tests::carried};
use crate::{
    data_source::DataRoot,
    egress::frame::STATE_IN_GAME,
    item::{
        affix,
        generate::{PAGE_NONE, mode},
        skill_select, stats,
    },
    monster::{
        ai::UnitId,
        live::combat::{cstat, item_charges, summon::PetList},
    },
    multi_peer::{ConnectionId, Peer, PeerIdentity},
};
use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

const RAVEN: i32 = 221;

fn druid(rank: u8) -> (LiveWorld, Peer, UnitId) {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let (_, mut hero) = player(1, b"Corvus", 5, 0);
    hero.client.level = 90;
    hero.strength = 200;
    hero.dexterity = 200;
    hero.new_skills = 2;
    if rank > 0 {
        hero.skills.push((RAVEN, i32::from(rank)));
    }
    let bootstrap = [ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
        unit_id: hero.client.guid,
        skills: hero.skills.iter().map(|&(id, level)| s2c::SkillLevel { skill: id as u16, level: level as u8 }).collect(),
    })];
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &hero, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    world.admit(peer, hero.client.clone(), &hero, &bootstrap, None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let unit = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    (world, peer, unit)
}

fn pelt(world: &mut LiveWorld, unit: UnitId) -> u32 {
    let loot = world.area.st.loot.as_mut().unwrap();
    let mut helm = carried(loot, *b"dr1 ", mode::EQUIPMENT, PAGE_NONE, (0, 0));
    helm.body_loc = 1;
    let mut bonus = affix::ModList { flags: 0x40, ..Default::default() };
    bonus.set(cstat::ITEM_SINGLESKILL, RAVEN as u32, 1);
    helm.mods = vec![bonus];
    let guid = helm.guid;
    loot.inventory(0).items.push(helm);
    stats::sync_player(&mut world.area.st, unit, 0);
    assert_eq!(skill_select::skill_level(&world.area.st, unit, RAVEN, skill_select::OWN), Some(1));
    guid
}

fn ravens(world: &LiveWorld, unit: UnitId) -> &PetList {
    let combat = &world.area.st.combat;
    &combat.summon.pets[&unit][combat.rules.as_ref().unwrap().skills[RAVEN as usize].pettype as usize]
}

fn learn_raven(world: &mut LiveWorld, peer: Peer, unit: UnitId) {
    world.apply(peer, &ClientMessage::SkillPoint(c2s::SkillPoint { skill: RAVEN as u16 }).encode());
    assert_eq!(world.area.st.combat.skill_levels[&unit][&RAVEN], 1);
}

fn set_mode(world: &mut LiveWorld, unit: UnitId, guid: u32, mode: u8) {
    let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
    inv.items.iter_mut().find(|i| i.guid == guid).unwrap().mode = mode;
    stats::sync_player(&mut world.area.st, unit, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn learning_raven_after_cranebeak_preserves_both_charged_ravens() {
    let (mut world, peer, unit) = druid(0);
    let axe = world.area.equip_cranebeak();
    world.apply(peer, &ClientMessage::SelectSkill(c2s::SelectSkill { skill: RAVEN as u16, hand: 0, source: axe }).encode());
    assert_eq!(item_charges::hand_owner(&world.area.st, unit, false, RAVEN), axe);
    let pair = world.area.cast_cranebeak_ravens(unit, axe);
    learn_raven(&mut world, peer, unit);
    assert_eq!(ravens(&world, unit).max, 5);
    assert_eq!(ravens(&world, unit).pets, pair);
    world.area.with_ctx(|ctx| ctx.update_pet_max(unit, RAVEN));
    assert_eq!(ravens(&world, unit).max, 1);
    assert_eq!(ravens(&world, unit).pets, [pair[1]]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn loaded_raven_precedes_cranebeak_and_trims_the_oldest() {
    let (mut world, _, unit) = druid(1);
    let axe = world.area.equip_cranebeak();
    let [_, second] = world.area.cast_cranebeak_ravens(unit, axe);
    world.area.update_passives_and_pets(unit);
    assert_eq!(ravens(&world, unit).max, 5);
    assert_eq!(ravens(&world, unit).pets, [second]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn learning_a_granted_raven_keeps_its_place_after_the_pelt_is_removed() {
    let (mut world, peer, unit) = druid(0);
    let helm = pelt(&mut world, unit);
    let axe = world.area.equip_cranebeak();
    learn_raven(&mut world, peer, unit);
    set_mode(&mut world, unit, helm, mode::CONTAINER);
    let [_, second] = world.area.cast_cranebeak_ravens(unit, axe);
    world.area.update_passives_and_pets(unit);
    assert_eq!(ravens(&world, unit).max, 5);
    assert_eq!(ravens(&world, unit).pets, [second]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn raven_pelt_and_charges_append_again_after_removal() {
    for (axe_first, re_equip_first) in [(true, false), (false, false), (true, true), (false, true)] {
        let (mut world, _, unit) = druid(0);
        let (axe, helm) = if axe_first {
            (world.area.equip_cranebeak(), pelt(&mut world, unit))
        } else {
            let helm = pelt(&mut world, unit);
            (world.area.equip_cranebeak(), helm)
        };
        if re_equip_first {
            // Leave inventory order unchanged while the first skill disappears and returns.
            let guid = if axe_first { axe } else { helm };
            set_mode(&mut world, unit, guid, mode::CONTAINER);
            set_mode(&mut world, unit, guid, mode::EQUIPMENT);
        }
        let pair = world.area.cast_cranebeak_ravens(unit, axe);
        stats::sync_player(&mut world.area.st, unit, 0);
        world.area.update_passives_and_pets(unit);
        let expected = if axe_first != re_equip_first { &pair[..] } else { &pair[1..] };
        assert_eq!(ravens(&world, unit).max, 5);
        assert_eq!(ravens(&world, unit).pets, expected, "axe first {axe_first}, re-equipped {re_equip_first}");
    }
}
