//! Transformed melee startup with the installed human and monster animations.

use super::super::skill_druid::DruidEvent;
use super::inventory_moves::{LOOT_SEED, carry, equipped, install_arms, loot_data};
use super::*;
use crate::item::affix::ModList;
use crate::item::generate::flag::DISABLED;
use crate::item::ground::Loot;

const WOLF: i32 = 223;
const BEAR: i32 = 228;
const FERAL_RAGE: i32 = 232;
const MAUL: i32 = 233;
const IAS: u32 = 93;

/// Item code, body slot, increased attack speed and item flags.
type Slot = (&'static [u8; 4], u8, i32, u32);

fn shifted(form: i32, equipment: &[Slot]) -> (Area, Game) {
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    loot.inventory(0).class_id = Some(5);
    loot.inventory(0).expansion = true;
    for &(code, loc, ias, flags) in equipment {
        carry(&mut loot, code, |item| {
            equipped(loc)(item);
            item.flags |= flags;
            if ias != 0 {
                item.mods = vec![ModList { state: 0, flags: 0x40, stats: vec![(IAS << 16, ias)] }];
            }
        });
    }
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = 5;
    client.room = Some(1);
    let vitals = client.unit.as_mut().unwrap();
    vitals.mana = 50_000;
    vitals.max_mana = 50_000;
    let game = Game { clients: vec![client], ..Default::default() };
    let mut area = area_with_zombie();
    area.st.units[0].class = 5;
    area.st.units[0].class_id = 5;
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.level_id = 2;
    area.st.combat.skill_levels.insert(0, [(form, 1), (FERAL_RAGE, 1), (MAUL, 1)].into_iter().collect());
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);
    assert!(area.with_ctx(|ctx| ctx.druid_do(0, form, 1)));
    (area, game)
}

fn form_rates(area: &Area) -> Vec<(i32, i32)> {
    area.st.combat.druid.log.iter().filter_map(|event| match event {
        DruidEvent::FormSpeed { unit: 0, attack_frames, speed, .. } => Some((*attack_frames, *speed)),
        _ => None,
    }).collect()
}

fn check_clock(area: &Area, form: i32, skill_id: i32, prior: i32, duration: i32, rate: i32) {
    let rules = &shared().rules;
    let mode = if skill_id == skill::ATTACK { pmode::ATTACK1 } else { rules.skills[skill_id as usize].anim as u32 };
    let state = if form == WOLF { 139 } else { 140 };
    let (_, record) = &rules.druid.form(state).unwrap().modes[mode as usize];
    let total = (record.frames as i32) << 8;
    let player = &area.st.units[0];
    assert_eq!(area.st.combat.current_skill[&0], skill_id);
    assert_eq!((player.mode, player.anim.record.name, player.anim.frame_count), (mode, record.name, total));

    // Both passes truncate the duration division before applying the player's percentage.
    let first = (prior & !255) / duration;
    let installed = total / duration;
    let speed = installed * rate / 100;
    let passes = form_rates(area);
    assert_eq!(passes, [(first, first * rate / 100), (installed, speed)]);
    assert_eq!(player.anim.speed, speed);

    let marker = record.flags.iter().position(|&f| (1..=4).contains(&f)).expect("attack action") as i32;
    let deadline = |fixed: i32| area.st.frame as i32 + ((fixed + speed - 1) / speed).max(1);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE), deadline(marker << 8));
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM), deadline(total));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn wolf_and_bear_use_the_installed_count_for_attack_and_skill_timers() {
    // A long sword supplies +10 attack rate. Moving 40 IAS from gloves to the blade
    // preserves the player's +30 but changes the human duration.
    let human = shared().anim.record("DZA11HS").unwrap();
    for (form, attack, base) in [(WOLF, FERAL_RAGE, 120), (BEAR, MAUL, 100)] {
        for skill_id in [skill::ATTACK, attack] {
            for prior in [0x07FF, 0x1900] {
                for weapon_ias in [0, 40] {
                    let (mut area, game) = shifted(form, &[(b"lsd ", 4, weapon_ias, 0), (b"lgl ", 10, 40 - weapon_ias, 0)]);
                    assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), base + 10);
                    assert_eq!(area.st.units[0].stat(IAS), 40);
                    area.st.units[0].anim.frame_count = prior;
                    area.select_skill(0, skill_id, true);
                    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
                    let duration = (human.frames as i32 * 256) / (human.speed * (110 + weapon_ias) / 100);
                    check_clock(&area, form, skill_id, prior, duration, base + 10 + 30);
                }
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn point_attack_uses_the_usable_arm_and_its_base_class() {
    let human = shared().anim.record("DZA11HS").unwrap();
    let duration = |pct| human.frames as i32 * 256 / (human.speed * pct / 100);
    let sword = profile(shared(), b"2hs");
    assert_eq!((sword.wclass.as_str(), sword.wclass2.as_str()), ("1HS", "2HS"));
    let cases: &[(&[Slot], i32, i32)] = &[
        (&[], 19, 120),
        (&[(b"lsd ", 4, 40, DISABLED)], 19, 120),
        (&[(b"lsd ", 5, 20, 0)], duration(130), 120 + 10 + 17),
        (&[(b"buc ", 4, 0, 0), (b"lsd ", 5, 20, 0)], duration(130), 120 + 10 + 17),
        (&[(b"2hs ", 4, 0, 0)], duration(100 - sword.wsm), 120 - sword.wsm),
    ];
    for &(equipment, frames, rate) in cases {
        let (mut area, game) = shifted(WOLF, equipment);
        if equipment.first().is_some_and(|e| e.0 == b"2hs ") {
            assert!(area.st.combat.arms[&0].attack.name.starts_with(b"DZA12HS"));
        }
        area.st.units[0].anim.frame_count = 0x13FF;
        // A point order selects the form animation but cannot start accumulated
        // damage without a target. Check its rates and the canceled timers.
        area.player_skill_at(&game, 0, 110, 100);
        assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
        assert!(!area.st.combat.current_skill.contains_key(&0));
        for event in [EVENT_MODE_CHANGE, EVENT_END_ANIM] {
            assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, event), 0);
        }
        let point_rates = form_rates(&area);

        // With a real target the same two rates must lead to the action and end timers.
        let (mut area, game) = shifted(WOLF, equipment);
        area.st.units[0].anim.frame_count = 0x13FF;
        area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
        check_clock(&area, WOLF, skill::ATTACK, 0x13FF, frames, rate);
        assert_eq!(point_rates, form_rates(&area));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn standalone_attack_distinguishes_missing_record_from_unarmed() {
    let human = shared().anim.record("DZA11HS").unwrap();
    let duration = human.frames as i32 * 256 / (human.speed * 110 / 100);
    for (code, frames) in [(b"lsd", duration), (b"2hs", 45)] {
        let (mut area, game) = shifted(BEAR, &[]);
        area.st.loot = None;
        area.st.combat.player_anim = None;
        // Standalone arms carry only the displayed record. A 2HS composite cannot
        // supply the sword's 1HS record when the animation table is unavailable.
        let weapon = item(shared(), code, WEAPON_GUID, &[]);
        let rate = 100 - weapon.profile.wsm;
        area.st.combat.arms.insert(0, ctables::arms(&shared().anim, 5, Some(weapon), None));
        area.st.units[0].anim.frame_count = 0x1100;
        area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
        check_clock(&area, BEAR, skill::ATTACK, 0x1100, frames, rate);
    }
}
