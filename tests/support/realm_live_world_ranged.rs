//! These missiles have no assignment packet. A stationary hostile player
//! reports the hit class to both clients and the damage in its own vitals.

use super::*;
use crate::realm_live_world::{pvp, tcpip, tcpip_worlds::{until, walk}};
use d2_gs::{item_commands::{STAT_QUANTITY, parse_item_stat}, skill_casts::CastPacket};
use d2_items::items::ItemAction;
use std::ops::RangeInclusive;

const THROWER: CharacterFixture = CharacterFixture { name: "TwinArms", class_id: 4, strength: None, ranks: &[] };
const ARCHER: CharacterFixture = CharacterFixture { name: "BowShot", class_id: 0, strength: None, ranks: &[] };
const TARGET: CharacterFixture = CharacterFixture { name: "StandStill", class_id: 3, strength: None, ranks: &[] };
const LEFT_ARM: u8 = 5;
const ATTACK: u16 = 0;
const THROW: u16 = 2;
const LEFT_HAND_THROW: u16 = 4;
const LIFE: u32 = 400;

fn pair(hero: CharacterFixture, items: &[Item], play: impl FnOnce(&mut Seat, &mut Seat)) {
    let tables = item_tables(Path::new(&tcpip::data()));
    let save = |who, strength, dexterity, gear: &[Item]| {
        let stats = [
            (0, strength), (1, 15), (2, dexterity), (3, 25),
            (6, LIFE << 8), (7, LIFE << 8), (8, 15 << 8), (9, 15 << 8),
            (10, 800 << 8), (11, 800 << 8), (12, pvp::LEVEL),
        ];
        let mut bytes = live_save(who, &stats, gear, &tables);
        bytes[0x2b] = pvp::LEVEL as u8;
        finalize_character_save(&mut bytes);
        bytes
    };
    let owner_save = save(hero, 200, 600, items);
    let target_save = save(TARGET, 25, 20, &[]);
    let (host, address) = tcpip::open_host(&[]);
    let mut owner = tcpip::open_seat(address, true, hero.name, hero.class_id, &owner_save, tcpip::EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut owner]);
    let mut target = tcpip::open_seat(address, false, TARGET.name, TARGET.class_id, &target_save, tcpip::EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut owner, &mut target]);
    play(&mut owner, &mut target);
    tcpip::open_leave(&mut target);
    tcpip::open_leave(&mut owner);
    stop(host, hero.name);
}

fn take_positions(owner: &mut Seat, target: &mut Seat) {
    let (shooter, victim) = (owner.guid.unwrap(), target.guid.unwrap());
    let seats = &mut [owner, target];
    until(seats, "mutual roster", 100, |s| s[0].joined.contains_key(&victim) && s[1].joined.contains_key(&shooter));
    seats[0].send(&pvp::screen(4, 1, victim));
    until(seats, "hostility in town", 100, |s| {
        s[1].relations.iter().any(|f| pvp::event(f) == Some((8, shooter, 3)))
    });

    // Both stops are on the same straight, open stretch beyond the town boundary.
    let route: Vec<_> = MOOR_ROUTE[..=MOOR_FROM + 3].iter().copied().map(cell).collect();
    walk(seats, 0, &route);
    walk(seats, 1, &route[..route.len() - 1]);
    for _ in 0..25 {
        exchange(seats);
    }
    let [a, b] = [0, 1].map(|i| seats[i].position().unwrap());
    assert!(!in_town(a) && !in_town(b) && (5..=12).contains(&distance(a, b)), "positions {a:?}, {b:?}");
}

fn stack(owner: &Seat, code: &[u8; 4], mode: ItemMode) -> u32 {
    owner.owned.iter().find_map(|(&id, item)| (*item == (*code, mode)).then_some(id))
        .unwrap_or_else(|| panic!("missing {code:?} in {mode:?}: {:?}", owner.owned))
}

fn quantity_update(frame: &[u8]) -> Option<(u32, u32)> {
    let stat = parse_item_stat(frame)?;
    (stat.stat == STAT_QUANTITY && stat.layer == 0).then_some((stat.item.0, stat.value))
}

fn refill(owner: &mut Seat, target: &mut Seat, quiver: u32) {
    let spare = stack(owner, b"aqv ", ItemMode::Stored);
    let start = owner.item_messages.len();
    owner.send(&ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: spare }).encode());
    until(&mut [owner, target], "arrows on cursor", 100, |s| {
        s[0].item_messages[start..].iter().any(|f| matches!(ServerMessage::decode(f),
            Ok(ServerMessage::ItemOwned(i)) if i.item_id == spare && i.action == ItemAction::RemoveFromContainer.raw()))
    });
    owner.send(&ClientMessage::DropItem(c2s::DropItem { item_id: spare }).encode());
    until(&mut [owner, target], "dropped arrows", 100, |s| s[0].ground.contains_key(&spare));
    let mark = owner.item_frames.len();
    owner.send(&ClientMessage::PickupItem(c2s::PickupItem { unit_type: UNIT_ITEM, unit_id: spare, to_cursor: 0 }).encode());
    until(&mut [owner, target], "automatic quiver refill", 100, |s| {
        s[0].item_frames[mark..].iter().any(|f| quantity_update(f).is_some())
    });
    assert_eq!(owner.item_frames[mark..].iter().filter_map(|f| quantity_update(f)).collect::<Vec<_>>(), [(quiver, 10)]);
}

#[derive(Debug, PartialEq)]
enum Shot {
    Cast(CastPacket),
    Quantity(u32, u32),
    Hit { class: u8, life_percent: u8 },
}

fn shot_messages(seat: &mut Seat, shooter: u32, victim: u32) -> Vec<Shot> {
    seat.log.take().unwrap().iter().filter_map(|frame| {
        if let Some((item, value)) = quantity_update(frame) {
            return Some(Shot::Quantity(item, value));
        }
        let packet = match ServerMessage::decode(frame) {
            Ok(ServerMessage::Cast(packet)) => packet,
            Ok(ServerMessage::Missile(m)) if m.unit_type == 0 && m.unit_id as u32 == shooter => {
                panic!("unexpected missile assignment {m:?}");
            }
            _ => return None,
        };
        match packet {
            CastPacket::OnUnit { unit_type: 0, unit_id, .. } | CastPacket::AtPoint { unit_type: 0, unit_id, .. }
                if unit_id == shooter => Some(Shot::Cast(packet)),
            // Damage below one eighth of maximum life skips hit recovery.
            CastPacket::PlayerHit { unit_type: 0, unit_id, hit_class: 0x13, hit_type, life, .. }
                if unit_id == victim => Some(Shot::Hit { class: hit_type, life_percent: life }),
            _ => None,
        }
    }).collect()
}

fn shoot(owner: &mut Seat, target: &mut Seat, skill: u16, item: u32, quantity: u32, class: u8, damage: RangeInclusive<u32>) {
    let (shooter, victim) = (owner.guid.unwrap(), target.guid.unwrap());
    let selection = owner.set_skills.len();
    let mark = owner.item_frames.len();
    owner.send(&ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0x8000, source: u32::MAX }).encode());
    until(&mut [owner, target], "left skill selection", 100, |s| {
        s[0].set_skills[selection..].contains(&(0, shooter, true, skill, u32::MAX))
    });
    assert!(!owner.item_frames[mark..].iter().any(|f| quantity_update(f).is_some()));

    let cast = CastPacket::OnUnit {
        queued: false, unit_type: 0, unit_id: shooter, skill, level: 1, target_type: 0, target_id: victim, item_effect: 0,
    };
    let life = target.lives.last().expect("target vitals").0;
    // Even an unarmoured opponent can be missed. Account for every press
    // separately, waiting out the animation and flight before another attempt.
    for spent in 1..=4 {
        owner.log = Some(Vec::new());
        target.log = Some(Vec::new());
        owner.send(&ClientMessage::Cast(CastCommand {
            hand: CastHand::Left, repeat: CastRepeat::Press, stand: false,
            target: CastTarget::Unit { unit_type: pvp::UNIT_PLAYER, unit_id: victim },
        }).encode());
        for _ in 0..60 {
            exchange(&mut [owner, target]);
        }
        // Check order within each stream. Only the owner sees the spend,
        // only the target sees the cast, and both see the same first hit.
        let mut private = vec![Shot::Quantity(item, quantity - spent)];
        let mut observed = vec![Shot::Cast(cast)];
        let remaining = target.lives.last().unwrap().0;
        if remaining < life {
            let life_percent = (remaining * 100 / LIFE) as u8;
            private.push(Shot::Hit { class, life_percent });
            observed.push(Shot::Hit { class, life_percent });
        }
        assert_eq!(shot_messages(owner, shooter, victim), private, "skill {skill}, owner");
        assert_eq!(shot_messages(target, shooter, victim), observed, "skill {skill}, target");
        if remaining < life {
            let loss = life - remaining;
            assert!(damage.contains(&loss), "skill {skill} cost the target {loss} life, expected {damage:?}");
            return;
        }
    }
    panic!("skill {skill}: four releases without damage");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn targeted_throws_spend_and_damage_with_opposite_arms() {
    // Equip the knife first in the physical left arm. Both throws get
    // +600% damage (75% each of strength and dexterity), then 17% in PvP.
    // Even rounded to whole life, 4-9 and 12-15 cannot overlap.
    let items = [
        carried(b"tkf ", 0, 0, 0, Some(LEFT_ARM), Some(4), Some(17)),
        carried(b"bal ", 0, 0, 0, Some(RIGHT_ARM), Some(10), Some(29)),
    ];
    pair(THROWER, &items, |owner, target| {
        let knife = stack(owner, b"tkf ", ItemMode::Equip);
        let axe = stack(owner, b"bal ", ItemMode::Equip);
        take_positions(owner, target);
        shoot(owner, target, THROW, knife, 17, 6, 4..=11);
        shoot(owner, target, LEFT_HAND_THROW, axe, 29, 2, 14..=18);
    });
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn ordinary_attack_spends_the_refilled_quiver_and_hits() {
    let items = [
        carried(b"sbw ", 0, 0, 0, Some(RIGHT_ARM), Some(0), None),
        carried(b"aqv ", 0, 0, 0, Some(LEFT_ARM), None, Some(1)),
        carried(b"aqv ", 1, 0, 0, None, None, Some(9)),
    ];
    pair(ARCHER, &items, |owner, target| {
        let quiver = stack(owner, b"aqv ", ItemMode::Equip);
        refill(owner, target, quiver);
        take_positions(owner, target);
        // The short bow deals 1-4 with +600% from dexterity alone.
        shoot(owner, target, ATTACK, quiver, 10, 10, 1..=5);
    });
}
