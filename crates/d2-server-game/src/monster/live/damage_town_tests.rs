use super::*;
use crate::monster::live_tests::kill_award_area;

fn overlapping_acts(town: bool) -> Area {
    let mut area = kill_award_area();
    area.st.map.rooms[0].town = !town;
    area.st.map.add_room(RoomGrid::new(90, 90, 24, 24, town));
    area.st.map.room_acts = vec![0, 1];
    area.st.map_rooms = true;
    area
}

#[test]
fn damage_and_hit_reaction_follow_the_victims_room_across_acts() {
    for (town, allowed) in [(true, false), (false, false), (true, true)] {
        let mut area = overlapping_acts(town);
        if allowed {
            area.st.rules.class.flags[flag::IN_TOWN >> 3] |= 1 << (flag::IN_TOWN & 7);
        }
        area.with_ctx(|ctx| {
            assert_eq!(ctx.u(0).room, Some(1));
            assert_eq!(ctx.in_town_at(ctx.u(0).pos), !town);
            let hp = ctx.u(0).stat(stat::HITPOINTS);
            let mut damage = Damage { result_flags: 3, hit_class: 0x81, dmg_total: 256, ..Default::default() };
            ctx.apply_damage_to_unit(2, 0, &mut damage, false);
            assert_eq!(damage.result_flags, 1);
            ctx.get_hit_calculation(2, 0, &mut damage);
            let victim = ctx.u(0);
            if town && !allowed {
                assert_eq!((victim.stat(stat::HITPOINTS), victim.last_attacker, victim.last_hit_class), (hp, None, 0));
            } else {
                assert_eq!((victim.stat(stat::HITPOINTS), victim.last_attacker, victim.last_hit_class), (hp - 256, Some(2), 0x81));
            }
        });
    }
}

#[test]
fn registered_roomless_victim_rejects_damage_but_has_no_town_reaction_guard() {
    let mut area = overlapping_acts(false);
    area.with_ctx(|ctx| {
        ctx.um(0).sync_player_room(None);
        assert_eq!(ctx.u(0).client, Some(0));
        assert!(ctx.in_town_at(ctx.u(0).pos));
        assert!(!ctx.unit_in_town(0));
        let hp = ctx.u(0).stat(stat::HITPOINTS);
        let mut damage = Damage { result_flags: 3, dmg_total: 256, ..Default::default() };
        ctx.apply_damage_to_unit(2, 0, &mut damage, false);
        assert_eq!(damage.result_flags, 0);
        assert_eq!((ctx.u(0).stat(stat::HITPOINTS), ctx.u(0).last_attacker), (hp, None));

        // A separate successful hit still records its class without a room.
        let mut hit = Damage { result_flags: 1, hit_class: 0x81, ..Default::default() };
        ctx.get_hit_calculation(2, 0, &mut hit);
        assert_eq!(ctx.u(0).last_hit_class, 0x81);
    });
}
