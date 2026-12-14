//! Player weapon classes, attack speed and close-range Paladin and Barbarian skills.

use super::*;
use std::collections::BTreeMap;

use super::skill_bar::{BarbEvent, weapon_attack_frames};

/// Resolve weapon class and handedness using installed item rows.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_class_vectors() {
    let i = shared();
    let p = |code: &[u8; 3]| profile(i, code);
    let class = |c: i32, w: Option<&[u8; 3]>, o: Option<&[u8; 3]>| {
        let (w, o) = (w.map(p), o.map(p));
        ctables::resolve_weapon_class(c, w.as_ref(), o.as_ref())
    };
    let (barb, pal, ass) = (4, 3, 6);
    // Items.txt: hax wclass 1hs; dgr 1ht; 2hs (two-handed sword) wclass 1hs, 2handedwclass 2hs,
    // one-or-two-handed; lsd (long sword) 1hs; ktr ht1; buc a shield.
    assert_eq!(p(b"hax").wclass, "1HS");
    assert_eq!(p(b"dgr").wclass, "1HT");
    assert_eq!((p(b"2hs").wclass.as_str(), p(b"2hs").wclass2.as_str(), p(b"2hs").one_or_two_handed), ("1HS", "2HS", true));
    assert_eq!(class(barb, None, None), "HTH");
    assert_eq!(class(barb, Some(b"hax"), Some(b"hax")), "1SS");
    assert_eq!(class(barb, Some(b"hax"), Some(b"dgr")), "1JS");
    assert_eq!(class(barb, Some(b"dgr"), Some(b"dgr")), "1JT");
    assert_eq!(class(barb, Some(b"dgr"), Some(b"hax")), "1ST");
    assert_eq!(class(ass, Some(b"ktr"), Some(b"ktr")), "HT2");
    // A Barbarian's one-or-two-handed sword alone: handedness 2, the 2handedwclass.
    assert_eq!(class(barb, Some(b"2hs"), None), "2HS");
    // The same sword with a shield, a Barbarian: handedness 1 (wclass).
    assert_eq!(class(barb, Some(b"2hs"), Some(b"buc")), "1HS");
    // A Paladin: the sword is two-handed for him (handedness 2 alone and with a shield).
    assert_eq!(class(pal, Some(b"2hs"), None), "2HS");
    assert_eq!(class(pal, Some(b"lsd"), Some(b"buc")), "1HS");
    // The arms carry the resolved class's records.
    let arms = ctables::arms(&i.anim, barb, Some(item(i, b"hax", WEAPON_GUID, &[])), Some(item(i, b"dgr", QUIVER_GUID, &[])));
    assert_eq!(WEAPON_CLASSES[arms.weapon_anim_class as usize], "1JS");
    assert!(arms.attack.name.starts_with(b"BAA11JS"), "{:?}", String::from_utf8_lossy(&arms.attack.name));
}

/// Divide fixed-point animation length by adjusted animation speed. A zero divisor returns 0x2D.
#[test]
fn weapon_attack_speed_vectors() {
    // 16 frames at speed 256: 100 + 0 + 0 percent -> 256, (16 << 8) / 256 = 16.
    assert_eq!(weapon_attack_frames(16, 256, 0, 0), 16);
    // ias 20 and attackrate 30: 150 percent of 256 = 384, 4096 / 384 = 10.
    assert_eq!(weapon_attack_frames(16, 256, 20, 30), 10);
    // A negative rate that cancels the base: no speed, 0x2D.
    assert_eq!(weapon_attack_frames(16, 256, 0, -100), 0x2D);
    assert_eq!(weapon_attack_frames(0, 256, 0, 0), 0x2D);
}

const PALADIN_UNIT: UnitId = 0;
const BARB_UNIT: UnitId = 1;
const WATCHER_GUID: u32 = 3;
const IDLE_OBSERVER_GUID: u32 = 4;
const ZOMBIE_A: UnitId = 4;
const ZOMBIE_B: UnitId = 5;
const ZOMBIE_B_GUID: u32 = ZOMBIE_GUID + 1;

struct MeleeRun {
    watcher: Vec<Vec<u8>>,
    idle: Vec<Vec<u8>>,
    report: EncounterReport,
}

/// Find the player's 0xA5 skill message in the stream.
fn skill_packet_count(stream: &[Vec<u8>], guid: u32, skill: u16) -> usize {
    let mut wire = vec![0xA5, 0];
    wire.extend(guid.to_le_bytes());
    wire.extend(skill.to_le_bytes());
    stream.iter().filter(|p| p.as_slice() == wire.as_slice()).count()
}

/// The 0x11 overlay of monster `guid` on a stream.
fn overlay_sent(stream: &[Vec<u8>], guid: u32, overlay: u16) -> bool {
    stream.iter().any(|p| p.len() == 8 && p[0] == 0x11 && p[1] == 1 && p[2..6] == guid.to_le_bytes() && p[6..8] == overlay.to_le_bytes())
}

fn forced(run: &MeleeRun, unit: UnitId, target: UnitId, from: u32, to: u32) -> bool {
    run.report.barb.iter().any(|e| matches!(e, BarbEvent::ForceAttack { frame, unit: u, target: t } if *u == unit && *t == target && (from..to).contains(frame)))
}

fn hits(run: &MeleeRun, attacker: UnitId, victim: UnitId, from: u32, to: u32) -> usize {
    run.report.events.iter().filter(|e| matches!(e, Event::Hit { frame, attacker: a, victim: v, .. } if *a == attacker && *v == victim && (from..to).contains(frame))).count()
}

/// The generic melee skill of the Barbarian whose `srvoverlay` is set (Bash, Stun,
/// Concentrate, Berserk), with the overlay.
fn overlay_skill() -> Option<(u16, u16)> {
    let rules = &shared().rules;
    [126u16, 139, 144, 152].into_iter().find_map(|s| {
        let o = rules.skills[usize::from(s)].srvoverlay;
        (o > 0).then_some((s, o as u16))
    })
}

/// One run: the Paladin (class 3, a short sword, at (100, 100)) and the Barbarian (class 4, two
/// hand axes, at (96, 104)) partied; the partied watcher at (104, 96); the unpartied idle
/// observer at (100, 108); zombie1 A next to the Paladin, zombie1 B next to the Barbarian
/// (life 2000, zombie1's installed flag columns). Script:
/// - 90 the Paladin selects Charge, 93 charges zombie A (in reach);
/// - 150 the Barbarian selects Whirlwind, 153 whirls on zombie B (in reach);
/// - 200 Leap Attack, 203 on zombie B (in reach);
/// - 250 the overlay skill (Bash), 253 / 293 / 333 on zombie B.
fn run_melee_encounter(overlay: Option<(u16, u16)>) -> MeleeRun {
    let mut config = encounter(1, 1, 0, 2000, None);
    config.commands.clear();
    config.rules.states = pal_tests::installed_states().clone();
    pal_tests::apply_installed_zombie_flags(&mut config.rules.class);
    config.spawns[0].x = 102;
    config.spawns[0].y = 100;
    config.spawns.push(SpawnSpec { guid: ZOMBIE_B_GUID, x: 98, y: 104, seed: (0x2468_ACE0, 666), room: 1, class: None, creation_level: None });
    {
        let pal = &mut config.clients[0].client;
        pal.class = 3;
        pal.char_name = b"Paladin".to_vec();
        let unit = pal.unit.as_mut().unwrap();
        (unit.hitpoints, unit.max_life, unit.mana, unit.max_mana) = (300 << 8, 300 << 8, 200 << 8, 200 << 8);
        let barb = &mut config.clients[1].client;
        barb.char_name = b"Barb".to_vec();
        let unit = barb.unit.as_mut().unwrap();
        (unit.hitpoints, unit.max_life, unit.mana, unit.max_mana) = (300 << 8, 300 << 8, 500 << 8, 500 << 8);
    }
    let mut watcher = observer_client(1);
    watcher.client.client_no = 3;
    watcher.client.guid = WATCHER_GUID;
    watcher.client.char_name = b"Watcher".to_vec();
    watcher.client.unit.as_mut().unwrap().position = (104, 96);
    config.clients.push(watcher);
    config.players.push(PlayerSpec { client: 2, seed: (0x0BAD_CAFE, 666), ..observer_spec() });
    let mut idle = observer_client(0xFFFF);
    idle.client.client_no = 4;
    idle.client.guid = IDLE_OBSERVER_GUID;
    idle.client.char_name = b"Idle".to_vec();
    idle.client.unit.as_mut().unwrap().position = (100, 108);
    config.clients.push(idle);
    config.players.push(PlayerSpec { client: 3, seed: (0x0DDB_A11, 666), ..observer_spec() });

    let select = |script: &mut Vec<u8>, skill: u16| {
        script.push(0x3C);
        script.extend(skill.to_le_bytes());
        script.extend(0x8000u16.to_le_bytes());
        script.extend(u32::MAX.to_le_bytes());
    };
    let on_unit = |script: &mut Vec<u8>, guid: u32| {
        script.push(0x06);
        script.extend(1u32.to_le_bytes());
        script.extend(guid.to_le_bytes());
    };
    let mut pal_script = logon(3, b"Paladin");
    select(&mut pal_script, 107);
    on_unit(&mut pal_script, ZOMBIE_GUID);
    config.commands.push((90, Command::SelectSkill { client: 0 }));
    config.commands.push((93, Command::LeftSkillOnUnit { client: 0 }));
    let mut barb_script = logon(4, b"Barb");
    select(&mut barb_script, 151);
    on_unit(&mut barb_script, ZOMBIE_B_GUID);
    select(&mut barb_script, 143);
    on_unit(&mut barb_script, ZOMBIE_B_GUID);
    config.commands.extend([
        (150, Command::SelectSkill { client: 1 }),
        (153, Command::LeftSkillOnUnit { client: 1 }),
        (200, Command::SelectSkill { client: 1 }),
        (203, Command::LeftSkillOnUnit { client: 1 }),
    ]);
    let mut frames = 260;
    if let Some((skill, _)) = overlay {
        select(&mut barb_script, skill);
        config.commands.push((250, Command::SelectSkill { client: 1 }));
        for frame in [253, 293, 333] {
            on_unit(&mut barb_script, ZOMBIE_B_GUID);
            config.commands.push((frame, Command::LeftSkillOnUnit { client: 1 }));
        }
        frames = 380;
    }
    config.frames = frames;
    let levels: BTreeMap<i32, i32> = [107, 151, 143, 126, 139, 144, 152].into_iter().map(|s| (s, 1)).collect();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        serve_encounter_with(&listener, &config, move |area: &mut Area| {
            let i = shared();
            area.st.combat.rules = Some(i.rules.clone());
            let sword = item(i, b"ssd", WEAPON_GUID, &[]);
            let axes = (item(i, b"hax", WEAPON_GUID + 2, &[]), item(i, b"hax", QUIVER_GUID + 2, &[]));
            for (unit, arm) in [(PALADIN_UNIT, &sword), (BARB_UNIT, &axes.0), (BARB_UNIT, &axes.1)] {
                for (id, value) in weapon_damage_stats(&arm.profile) {
                    area.st.units[unit as usize].set(id, value);
                }
            }
            area.st.combat.arms.insert(PALADIN_UNIT, ctables::arms(&i.anim, 3, Some(sword), None));
            area.st.combat.arms.insert(BARB_UNIT, ctables::arms(&i.anim, 4, Some(axes.0), Some(axes.1)));
            area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
            area.st.combat.skill_levels.insert(PALADIN_UNIT, levels.clone());
            area.st.combat.skill_levels.insert(BARB_UNIT, levels);
            area.st.combat.level_id = 2;
        })
    });
    let read = |script: Vec<u8>| {
        let mut wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(240))).unwrap();
        wire.write_all(&script).unwrap();
        thread::spawn(move || {
            let mut received = Vec::new();
            wire.read_to_end(&mut received).unwrap();
            received
        })
    };
    // The server accepts in connection order.
    let pal = read(pal_script);
    thread::sleep(Duration::from_millis(50));
    let barb = read(barb_script);
    thread::sleep(Duration::from_millis(50));
    let watcher = read(logon(4, b"Watcher"));
    thread::sleep(Duration::from_millis(50));
    let idle = read(logon(4, b"Idle"));
    let report = server.join().unwrap().unwrap();
    let _ = (pal.join().unwrap(), barb.join().unwrap());
    MeleeRun { watcher: packets(&watcher.join().unwrap()), idle: packets(&idle.join().unwrap()), report }
}

/// At melee range Charge, Whirlwind and Leap Attack force a strike. Only Whirlwind sends 0xA5. Check
/// both observers for hit overlays, autonomous zombie movement and player position continuity.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn paladin_and_barbarian_on_live_zombies() {
    let overlay = overlay_skill();
    let run = run_melee_encounter(overlay);
    let mut fails = Vec::new();
    let mut check = |name: &str, ok: bool| {
        if !ok {
            fails.push(name.to_string());
        }
    };
    check("Charge in reach: ForceAttackTarget on zombie A", forced(&run, PALADIN_UNIT, ZOMBIE_A, 93, 150));
    // In-range Charge attacks without sending 0xA5.
    check("Charge in reach: no 0xA5", skill_packet_count(&run.watcher, ARCHER_GUID, 107) == 0 && skill_packet_count(&run.idle, ARCHER_GUID, 107) == 0);
    check("Charge in reach: the Attack strikes zombie A", hits(&run, PALADIN_UNIT, ZOMBIE_A, 93, 150) > 0);
    check("Whirlwind in reach: ForceAttackTarget on zombie B", forced(&run, BARB_UNIT, ZOMBIE_B, 153, 200));
    // Whirlwind sends 0xA5 before forcing the attack.
    check("Whirlwind in reach: 0xA5 on both observers", skill_packet_count(&run.watcher, OBSERVER_GUID, 151) > 0 && skill_packet_count(&run.idle, OBSERVER_GUID, 151) > 0);
    check("Whirlwind in reach: the Attack strikes zombie B", hits(&run, BARB_UNIT, ZOMBIE_B, 153, 200) > 0);
    check("Leap Attack in reach: ForceAttackTarget on zombie B", forced(&run, BARB_UNIT, ZOMBIE_B, 203, 250));
    // Without a landing cell, Leap Attack strikes an in-range target without 0xA5.
    check("Leap Attack in reach: no 0xA5", skill_packet_count(&run.idle, OBSERVER_GUID, 143) == 0);
    if let Some((skill, id)) = overlay {
        let struck = hits(&run, BARB_UNIT, ZOMBIE_B, 253, 380) > 0;
        check(&format!("skill {skill}: overlay {id} on both observers after a hit"), !struck || (overlay_sent(&run.watcher, ZOMBIE_B_GUID, id) && overlay_sent(&run.idle, ZOMBIE_B_GUID, id)));
        check(&format!("skill {skill}: a strike lands"), struck);
    }
    let zombie_moves = |guid: u32| run.idle.iter().filter(|p| p.len() > 6 && matches!(p[0], 0x67 | 0x68 | 0x6D | 0x4D) && p[1..5] == guid.to_le_bytes()).count();
    check("idle observer: the zombies act", zombie_moves(ZOMBIE_GUID) + zombie_moves(ZOMBIE_B_GUID) > 0);
    for client in [0usize, 1] {
        let track: Vec<(u32, (i32, i32))> = run.report.tracks.iter().filter(|t| t.1 == client).map(|t| (t.0, (t.2.0 as i32, t.2.1 as i32))).collect();
        let jump = track.windows(2).find(|w| (w[1].1.0 - w[0].1.0).abs() > 2 || (w[1].1.1 - w[0].1.1).abs() > 2);
        check(&format!("client {client}: no track jump {jump:?}"), jump.is_none());
    }
    if !fails.is_empty() {
        let barb: Vec<_> = run.report.barb.iter().filter(|e| !matches!(e, BarbEvent::Move { .. })).collect();
        let hits: Vec<_> = run.report.events.iter().filter(|e| matches!(e, Event::Hit { .. })).collect();
        panic!("{} failing verdicts\n{}\nbarb {barb:?}\nhits {hits:?}\noverlay {overlay:?}", fails.len(), fails.join("\n"));
    }
}
