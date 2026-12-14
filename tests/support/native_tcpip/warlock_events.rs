//! A live demon roster is visible on join. A successful Consume belongs only to its cast.

use super::*;
use d2_gs::{
    d2r::{Event as NativeEvent, WarlockMinion, WarlockState},
    movement::PlayerMessage,
    skill_casts::CastPacket,
};

const CONSUME: u16 = 381;
const GOATMAN: u16 = 742;

fn warlock(tables: &dyn SaveTables) -> Vec<u8> {
    let mut save = character(tables, WARLOCK_NAME, WARLOCK);
    // Level 30 with enough mana for both casts and the prerequisite ranks in
    // Summon Goatman, Demonic Mastery and Blood Oath.
    save.head.header.level = 30;
    for (id, value) in [(8, 100 << 8), (9, 100 << 8), (12, 30), (13, 5_000_000)] {
        save.stats.stats.iter_mut().find(|s| s.id == id).unwrap().value = Some(value);
    }
    for skill in [374, 378, CONSUME] {
        save.skills.ranks[usize::from(skill - SUMMON_GOATMAN)] = 1;
    }
    save.encode_native(tables).unwrap()
}

fn cast(client: &mut Client, owner: u32, skill: u16, target: CastTarget) {
    client.send(ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0, source: u32::MAX }));
    client.expect("right skill selected", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::SetSkill(s) if s.unit_type == 0 && s.unit_id == owner
            && s.hand == 0 && s.skill == skill && s.owner_id == u32::MAX)
    });
    client.send(ClientMessage::Cast(CastCommand {
        hand: CastHand::Right, repeat: CastRepeat::Press, stand: false, target,
    }));
}

fn warlock_event(event: &NativeEvent) -> bool {
    matches!(event, NativeEvent::WarlockState(_) | NativeEvent::WarlockSkillSuccess { .. })
}

fn expect_next(client: &mut Client, expected: &NativeEvent) {
    let event = client.expect_native(&format!("{expected:?}"), SOCKET_TIMEOUT, warlock_event);
    assert_eq!(&event, expected, "{}", client.label);
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_warlock_summon_and_consume_do_not_replay() {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let tables = native.save_tables();
        let (host, address) = Host::start(&path, &[]);
        let mut caster = Client::connect_with_profile(WARLOCK_NAME, address, Some(profile));
        caster.send(ClientMessage::NewGame(native_game("Demons", WARLOCK_NAME, WARLOCK, true)));
        caster.upload(&warlock(tables));
        caster.expect_ready(EXPANSION_CLIENT_UPDATE);
        caster.join_act();
        let owner_id = caster.expect_player(WARLOCK_NAME);
        let empty = NativeEvent::WarlockState(WarlockState { owner_id, minions: vec![] });
        expect_next(&mut caster, &empty);
        let join_observer = |name: &'static str| {
            let mut observer = Client::connect_with_profile(name, address, Some(profile));
            observer.join_with_upload(name, CLASS, &character(tables, name, CLASS).encode_native(tables).unwrap());
            observer.expect_ready(EXPANSION_CLIENT_UPDATE);
            observer.join_act();
            assert_eq!(observer.expect_player(WARLOCK_NAME), owner_id);
            expect_next(&mut observer, &empty);
            observer
        };
        let mut viewer = join_observer("Watcher");
        let placed = caster.expect("Warlock placement", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::Reassign(p) if p.unit_type == 0 && p.unit_id == owner_id)
        });
        let ServerMessage::Reassign(pos) = placed else { unreachable!() };
        cast(&mut caster, owner_id, SUMMON_GOATMAN, CastTarget::Point { x: pos.x + 3, y: pos.y });

        // Only observers receive the return to neutral. Discard placement stops
        // before waiting for this cast to finish, so the unit click can start.
        viewer.expect("Summon Goatman cast", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::Cast(CastPacket::AtPoint { unit_type: 0, unit_id, skill, .. })
                if *unit_id == owner_id && *skill == u32::from(SUMMON_GOATMAN))
        });
        let neutral = |m: &ServerMessage| matches!(m, ServerMessage::Cast(CastPacket::PlayerHit {
            unit_type: 0, unit_id, hit_class, ..
        }) if *unit_id == owner_id && PlayerMessage::of(*hit_class) == PlayerMessage::Neutral);
        viewer.pending.retain(|m| !neutral(m));
        viewer.expect("summon animation finished", SOCKET_TIMEOUT, neutral);

        // Obtain the target independently of the native events.
        let added = caster.expect("Goatman pet added", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::PetUpdate(p) if p.add == 1 && p.owner_id == owner_id && p.monstats == GOATMAN)
        });
        let ServerMessage::PetUpdate(pet) = added else { unreachable!() };
        let target_id = pet.pet_id;
        assert_ne!(target_id, u32::MAX, "Consume needs a live target");
        let summoned = NativeEvent::WarlockState(WarlockState {
            owner_id,
            minions: vec![WarlockMinion {
                unit_id: target_id, class_id: GOATMAN, skill_id: SUMMON_GOATMAN, skill_level: 1, bound: false,
            }],
        });
        for client in [&mut caster, &mut viewer] {
            expect_next(client, &summoned);
        }
        cast(&mut caster, owner_id, CONSUME, CastTarget::Unit { unit_type: 1, unit_id: target_id });
        viewer.expect("Consume cast on the summoned Goatman", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::Cast(CastPacket::OnUnit {
                unit_type: 0, unit_id, skill: CONSUME, target_type: 1, target_id: target, ..
            }) if *unit_id == owner_id && *target == target_id)
        });
        let success = NativeEvent::WarlockSkillSuccess { owner_id, skill_id: CONSUME, serial: 1, target_id };
        for client in [&mut caster, &mut viewer] {
            expect_next(client, &success);
            expect_next(client, &empty);
        }

        // A late join gets just the current empty roster. Drain each connection
        // through its leave save and EOF to catch duplicate events without sleeps.
        let mut late = join_observer("Late");
        for client in [&mut late, &mut viewer, &mut caster] {
            client.leave();
            client.expect_save("native leave save", SOCKET_TIMEOUT);
            client.expect_closed("departure");
            let extra = client.native_events.iter().find(|e| warlock_event(e));
            assert!(extra.is_none(), "{}: unexpected Warlock event {extra:?}", client.label);
        }
        host.finished();
    }
}
