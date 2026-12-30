// SPDX-License-Identifier: AGPL-3.0-or-later
//! A joiner whose save is refused, at any step, leaves the world and the other players as they were.
use std::num::NonZeroU32;

use d2_items::{
    d2r_item_codec::{d2r_from_item, item_from_d2r},
    item_codec::Stat,
};
use d2_save::{
    d2r::D2rSave,
    layout::{
        d2r_head::Merc,
        d2r_item_lists::{Corpse, GolemSection, ItemList, Record},
    },
    stash::Stash,
};

use super::{
    unsaved_tests::{Pair, pairs},
    *,
};
use crate::{
    character::{native_items, native_load::NativeAdmission, native_starter, native_write::encode_save},
    data_source::DataRoot,
    monster::live::combat::merc_load::SKILL_IRON_GOLEM,
    multi_peer::{AdmitError, ConnectionId, PeerIdentity, QueueLoad},
    save_transfer::UploadGameSpec,
    session::{ApplicationLoad, queue_load_into},
};

const LATE: Peer = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
const NECROMANCER: u8 = 2;
const FIRST_NECROMANCER_SKILL: i32 = 66;
const REPLENISH_DURABILITY: u32 = 252;
/// Unit removal, player join and leave, party and pet updates, and a corpse assignment.
const ABOUT_A_JOINER: [u8; 7] = [0x0A, 0x59, 0x5B, 0x5C, 0x7A, 0x81, 0x8E];

struct Joiner {
    admission: NativeAdmission,
    player: LivePlayer,
    load: Vec<ServerMessage>,
}

/// A worn weapon that is damaged and repairs itself.
fn repairing_weapon(pair: &Pair) -> Record {
    let tables = pair.tables.save_tables();
    let worn = pair.admissions[0].save().items.player.items.iter().find(|record| {
        let (item, _) = item_from_d2r(&record.item, tables).unwrap();
        item.code == *b"hax "
    });
    let version = pair.admissions[0].save().version();
    let (mut item, data) = item_from_d2r(&worn.unwrap().item, tables).unwrap();
    let ext = item.ext.as_mut().unwrap();
    ext.cur_dur = Some(5);
    ext.lists[0].push(Stat { id: REPLENISH_DURABILITY, param: 0, value: 10 });
    Record { item: d2r_from_item(&item, &data, 0, version, tables).unwrap(), socketed: Vec::new() }
}

/// A Necromancer with a corpse, an equipped hireling and an Iron Golem.
fn joiner(pair: &Pair) -> Joiner {
    let path = std::env::var_os("D2_SERVER_TEST_DATA_D2R").expect("one extraction");
    let mut source = DataRoot::native_d2r(path).open(true).unwrap();
    let bytes = native_starter::create_for_edition(&mut source, "Late", NECROMANCER, 3, false, false, 1, 1).unwrap();
    let tables = pair.tables.save_tables();
    let mut save = D2rSave::parse_native(&bytes, tables).unwrap();
    let weapon = repairing_weapon(pair);
    let worn = || ItemList { count: 1, items: vec![weapon.clone()] };
    save.head.header.merc = Merc { flags: 0, seed: 0x1234, name: 3, hireling_id: 1, experience: 100_000 };
    save.skills.ranks[(SKILL_IRON_GOLEM - FIRST_NECROMANCER_SKILL) as usize] = 1;
    save.items.corpses.count = 1;
    save.items.corpses.corpses = vec![Corpse { unknown: 0, x: 0, y: 0, items: worn() }];
    let tail = save.items.tail.as_mut().unwrap();
    tail.mercenary.items = Some(worn());
    tail.golem = GolemSection { present: 1, item: Some(weapon.clone()) };
    let bytes = encode_save(&save, tables).unwrap();

    let game = UploadGameSpec { char_name: "Late", expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = NativeAdmission::from_network_save(&bytes, &game, 3, &pair.tables).unwrap().unwrap();
    admission.enable_shared_stash(&pair.tables).unwrap();
    let unit = NonZeroU32::new(3).unwrap();
    let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(unit).unwrap() else { panic!("native load") };
    let player = admission.live_player(unit).unwrap();
    Joiner { admission, player, load }
}

/// The steps of a host: check the stash, stage, check the baseline, commit.
fn enter(world: &mut LiveWorld, joiner: &Joiner, stash: &Stash, spoil: bool, queue_load: QueueLoad<'_>) -> Result<(), AdmitError> {
    let player = &joiner.player;
    world.validate_shared_stash(player, stash).map_err(AdmitError::Rejected)?;
    world.stage_admit(LATE, player.client.clone(), player, &joiner.load, joiner.admission.load_priming_at(), queue_load)?;
    if spoil {
        world.spoil_item(LATE).unwrap();
    }
    if let Err(error) = native_items::validate(&world.save_state(LATE)) {
        world.turn_away(LATE);
        return Err(AdmitError::Rejected(error));
    }
    Ok(world.commit_admit(LATE)?)
}

/// Everything a refused joiner must not change.
#[derive(Debug, PartialEq)]
struct Seen {
    queues: Vec<Vec<Vec<u8>>>,
    direct: Vec<(usize, Vec<u8>)>,
    deleted: Vec<(Option<u32>, u8, u32)>,
    timers: BTreeMap<u32, u32>,
    quests: String,
    ground_items: Vec<u32>,
    bodies: Vec<u32>,
    hirelings: Vec<u32>,
    inventories: Vec<usize>,
    host_seat: Option<u32>,
    summit: Vec<crate::monster::ai::UnitId>,
    seated: Vec<Option<Peer>>,
}

fn seen(world: &LiveWorld) -> Seen {
    let loot = world.area.st.loot.as_ref().unwrap();
    let players = world.slots.iter().take_while(|slot| slot.is_some()).count();
    Seen {
        queues: world.game.clients[..players].iter().map(|client| client.queue.chain()).collect(),
        direct: world.area.st.combat.direct.clone(),
        deleted: loot.deleted.clone(),
        timers: loot.replenish_timers.clone(),
        quests: format!("{:?}", world.area.quests()),
        ground_items: loot.items.iter().map(|ground| ground.item.guid).collect(),
        bodies: loot.corpses.iter().map(|body| body.guid).collect(),
        hirelings: loot.hirelings.iter().map(|hireling| hireling.guid).collect(),
        inventories: loot.inventories.iter().filter(|inventory| !inventory.items.is_empty()).map(|inventory| inventory.client).collect(),
        host_seat: world.host_seat,
        summit: world.area.st.colossal.living.clone(),
        seated: world.slots.iter().filter(|slot| slot.is_some()).map(|slot| slot.as_ref().map(|slot| slot.peer)).collect(),
    }
}

/// A game its next player would own, with a Summit fight in progress.
fn at_stake(pair: &mut Pair) {
    pair.world.ensure_act(4).unwrap();
    pair.step(2);
    pair.world.session_policy = d2_mod::SessionPolicy::SinglePlayer;
    pair.world.host_seat = None;
    let monster = pair.world.area.st.units.iter().find(|unit| unit.kind == crate::monster::ai::UNIT_MONSTER).unwrap().id;
    pair.world.area.st.colossal.living = vec![monster];
}

/// `reason` is part of the refusal.
fn refused(reason: &str, spoil: bool, stash: &Stash, break_world: fn(&mut LiveWorld), queue_load: QueueLoad<'_>) {
    for mut pair in pairs() {
        at_stake(&mut pair);
        break_world(&mut pair.world);
        let late = joiner(&pair);
        for peer in pair.peers {
            pair.world.flush(peer, false);
        }
        let before = seen(&pair.world);
        let entered = enter(&mut pair.world, &late, stash, spoil, queue_load);
        assert!(matches!(&entered, Err(AdmitError::Rejected(error)) if error.to_string().contains(reason)), "{reason}: {entered:?}");
        assert_eq!(seen(&pair.world), before, "{reason}");
        assert!(!pair.world.area.st.units.iter().any(|unit| unit.client == Some(2)), "{reason}: the unit stayed");

        pair.step(3);
        let after = seen(&pair.world);
        assert_eq!((after.hirelings, after.bodies, after.host_seat), (Vec::new(), Vec::new(), None), "{reason}");
        for peer in pair.peers {
            let sent: Vec<u8> = pair.world.flush(peer, false).iter().map(|packet| packet[0]).collect();
            assert!(!sent.iter().any(|id| ABOUT_A_JOINER.contains(id)), "{reason}: {sent:x?}");
        }
    }
}

fn an_overfull_stash() -> Stash {
    let mut stash = Stash::empty();
    if let Some(pair) = pairs().next() {
        let mut item = pair.admissions[0].save().items.player.items.iter().find(|r| r.item.stored.is_some()).unwrap().clone();
        item.item.mode = 0;
        let stored = item.item.stored.as_mut().unwrap();
        (stored.page, stored.x, stored.y) = (5, 0, 0);
        stash.pages[0].items = vec![item.clone(), item];
    }
    stash
}

#[test]
fn a_joiner_with_an_invalid_stash_changes_nothing() {
    refused("invalid stash grid placement", false, &an_overfull_stash(), |_| {}, &queue_load_into);
}

#[test]
fn a_joiner_without_a_baseline_changes_nothing() {
    refused("cannot be saved again", true, &Stash::empty(), |_| {}, &queue_load_into);
}

#[test]
fn a_joiner_whose_load_cannot_be_queued_changes_nothing() {
    refused("no such stat", false, &Stash::empty(), |_| {}, &|_, _, _| Err(io::Error::other("no such stat")));
}

#[test]
fn a_joiner_whose_golem_cannot_be_placed_leaves_no_item_behind() {
    refused("native pet placement failed", false, &Stash::empty(), |world| {
        let rows = Arc::make_mut(&mut world.area.st.combat.rules.as_mut().unwrap().skills);
        rows[SKILL_IRON_GOLEM as usize].flags &= !0x100;
    }, &queue_load_into);
}

#[test]
fn a_joiner_whose_hireling_cannot_be_placed_leaves_no_equipment_behind() {
    refused("native pet placement failed", false, &Stash::empty(), |world| {
        world.area.st.classes.clear();
        world.area.st.combat.rules.as_mut().unwrap().summon.classes = None;
    }, &queue_load_into);
}

#[test]
fn a_healthy_joiner_brings_everything_and_only_then_changes_the_game() {
    for mut pair in pairs() {
        at_stake(&mut pair);
        let late = joiner(&pair);
        let before = seen(&pair.world);
        let player = &late.player;
        pair.world.stage_admit(LATE, player.client.clone(), player, &late.load, late.admission.load_priming_at(), &queue_load_into).unwrap();
        let staged = seen(&pair.world);
        assert_eq!((staged.host_seat, &staged.summit), (None, &before.summit));
        pair.world.commit_admit(LATE).unwrap();
        let after = seen(&pair.world);
        assert_eq!((after.host_seat, after.summit.len()), (Some(player.client.guid), 0));
        assert_eq!((after.hirelings.len(), after.bodies.len(), after.seated.len()), (1, 1, 3));
        assert!(after.timers.len() >= 2, "the equipment repairs itself: {:?}", after.timers);
        assert!(pair.world.area.golem_save_item(2).is_some());
        assert_ne!(after.queues[..2], before.queues);

        pair.world.turn_away(LATE);
        assert_eq!(seen(&pair.world).seated.len(), 3, "a committed player is not turned away");
    }
}
