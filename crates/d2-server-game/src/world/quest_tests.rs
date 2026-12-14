//! Two TCP clients join. One talks to Flavie in town and clears Blood Moor rooms designated as the
//! Den of Evil. The other stays in town to observe shared quest updates.
//!
//! Quest data precedes vitals. Flavie greets nearby eligible players with 0x8A and sound 0x12.
//! Interaction returns the two dialogue rows newest first, then flags and the NPC GUID. Level entry
//! broadcasts progress. Once all rooms count, each kill leaving at most five monsters updates both
//! players.
//!
//! The final kill awards completion to participants and marks the observer unable to complete the
//! quest. The completion timer runs every twentieth frame and fires only after its eight-tick
//! deadline, showing state 5 to the walker and 0xC to the observer.

use std::collections::BTreeSet;

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::{
    generated::{MOOR_LEVEL, MOOR_LOGICAL_ROOM, TOWN_LEVEL, World, WorldSource},
    host::{QuestCommand, QuestHost, QuestNpc, WorldHost},
    tests::{GAME, WALKER_INTRO, installed, logon, packets, path_to, plan, run_to, serve, start, waypoints, world_client},
};
use crate::{
    monster::live::quest_hooks::NpcCommand,
    quest::{Request, act1::LEVEL_DEN},
    seed::Seed,
};

const FLAVIE: i32 = 0x10A;
const FLAVIE_GUID: u32 = 90_001;
/// The walker's unit seed (`world_client(1, ..)`).
const WALKER_SEED: (u32, u32) = (0x0BAD_F00D, 667);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Q {
    IntroFlags(Vec<u8>),
    /// 0x28: type, unit id, the Den word of the record.
    Info(u8, u32, u16),
    GameRecord,
    Wants(u32),
    Sound(u32, u16),
    Text(u32, Vec<(u8, u16)>),
    State(u8, u8, u8, u16),
    Event(u8),
    Vitals,
}

fn quest_events(stream: &[u8]) -> Vec<Q> {
    let mut out = Vec::new();
    for packet in packets(stream) {
        match packet[0] {
            0x18 | 0x95 | 0x96 => out.push(Q::Vitals),
            0x2C if packet.len() == 8 && packet[1] == 1 => {
                out.push(Q::Sound(u32::from_le_bytes(packet[2..6].try_into().unwrap()), u16::from_le_bytes([packet[6], packet[7]])))
            }
            _ => match ServerMessage::decode(&packet) {
                Ok(ServerMessage::QuestIntroFlags(m)) => out.push(Q::IntroFlags(m.flags)),
                Ok(ServerMessage::QuestInfo(m)) => out.push(Q::Info(m.unit_type, m.unit_id, u16::from_le_bytes([m.data[2], m.data[3]]))),
                Ok(ServerMessage::GameQuestInfo(_)) => out.push(Q::GameRecord),
                Ok(ServerMessage::NpcWantsInteract(m)) if m.unit_type == 1 => out.push(Q::Wants(m.unit_id)),
                Ok(ServerMessage::NpcInfo(m)) => {
                    // The codec keeps all eight slots; `count` says how many are used.
                    assert!(usize::from(m.count) <= m.entries.len(), "0x27 count");
                    out.push(Q::Text(m.unit_id, m.entries.iter().take(usize::from(m.count)).map(|e| (e.menu, e.string_id)).collect()))
                }
                Ok(ServerMessage::QuestItemState(m)) => out.push(Q::State(m.quest, m.flags, m.state, m.value)),
                Ok(ServerMessage::UniqueEvent(m)) => out.push(Q::Event(m.event)),
                _ => {}
            },
        }
    }
    out
}

fn interact(guid: u32) -> Vec<u8> {
    ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode()
}

fn cancel(guid: u32) -> Vec<u8> {
    ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: 1, unit_id: guid }).encode()
}

fn chebyshev(a: [i32; 2], b: [i32; 2]) -> i32 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}

/// Quest state record bits.
const COMPLETED_BIT: u16 = 1 << 0;
const REWARD_AWAITS_BIT: u16 = 1 << 1;
const STEP4_BIT: u16 = 1 << 4;
const JUST_COMPLETED_BIT: u16 = 1 << 13;
const CANNOT_COMPLETE_BIT: u16 = 1 << 14;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn flavie_greets_and_the_den_clear_completes_for_the_walker_while_the_town_client_observes() {
    let planner = plan();
    let tree = planner.bfs(planner.start);
    let refused = planner.town_count + MOOR_LOGICAL_ROOM;
    let first_moor_depth = tree
        .iter()
        .filter(|(at, _)| planner.level(**at) == Some(MOOR_LEVEL))
        .map(|(_, &(_, depth))| depth)
        .min()
        .expect("the Blood Moor is reachable from the town start");
    // The stand-in Den: the room of a Blood Moor cell 80 cells past the border (where the
    // walker stops and the kills run) and its Blood Moor near rooms.
    let room_of = |at: [i32; 2]| planner.map.room_at(at[0], at[1]).unwrap();
    let goal = *tree
        .iter()
        .filter(|(at, _)| {
            planner.level(**at) == Some(MOOR_LEVEL) && !planner.near[room_of(**at)].contains(&refused) && room_of(**at) != refused
        })
        .min_by_key(|&(at, &(_, depth))| ((depth as i64 - i64::from(first_moor_depth) - 80).abs(), *at))
        .unwrap()
        .0;
    let den_room = room_of(goal);
    let outward = path_to(&tree, goal);
    // The route's other rooms stay Blood Moor, so the walker enters the stand-in Den from it.
    let route_rooms: BTreeSet<usize> = outward.iter().map(|&cell| room_of(cell)).filter(|&room| room != den_room).collect();
    let mut den_rooms = vec![den_room];
    den_rooms.extend(planner.near[den_room].iter().copied().filter(|&room| {
        room != den_room && room != refused && planner.level_of[room] == MOOR_LEVEL && !route_rooms.contains(&room)
    }));
    let points = waypoints(&outward);

    // Flavie: an open town cell 3..=4 from the start, clear of the route's first cells.
    let flavie_at = *tree
        .keys()
        .filter(|&&at| {
            (3..=4).contains(&chebyshev(at, planner.start))
                && planner.level(at) == Some(TOWN_LEVEL)
                && outward.iter().take(24).all(|&cell| chebyshev(cell, at) >= 3)
        })
        .min_by_key(|&&at| (chebyshev(at, planner.start), at))
        .expect("a cell for Flavie beside the start");
    // The observer: an open town cell 20..=40 from Flavie (beyond her 15-tile scan).
    let observer_at = *tree
        .keys()
        .filter(|&&at| (20..=40).contains(&chebyshev(at, flavie_at)) && planner.level(at) == Some(TOWN_LEVEL))
        .min_by_key(|&&at| (chebyshev(at, flavie_at), at))
        .expect("a town cell for the observer");

    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let world = World::new(&source, stage, start(), GAME).unwrap();
    let walker = world_client(1, b"Walker", planner.start, points.len(), WALKER_INTRO);
    let observer = world_client(2, b"Idle", observer_at, 0, 0);
    assert_eq!(walker.player.seed, WALKER_SEED);
    let quests = QuestHost {
        seed_draw: 0x2468_ACE1,
        expansion: false,
        // Flavie sees the walker on her first scan. After two creation draws, this seed gives a
        // nonzero third draw modulo 3 and triggers a greeting.
        npc: Some(QuestNpc { class: FLAVIE, guid: FLAVIE_GUID, at: flavie_at, seed: (0x1357_9BDF, 0x0F0F_0F10) }),
        den_rooms: den_rooms.clone(),
        commands: vec![vec![(30, QuestCommand::Interact(FLAVIE_GUID)), (32, QuestCommand::Cancel(FLAVIE_GUID))], Vec::new()],
        killer: Some(0),
    };
    let frames = 600 + 3 * outward.len() as u32;
    let config = WorldHost { clients: vec![walker, observer], frames, quests: Some(quests) };
    let mut script = logon(b"Walker");
    script.extend(interact(FLAVIE_GUID));
    script.extend(cancel(FLAVIE_GUID));
    for point in &points {
        script.extend(run_to(point[0] as u16, point[1] as u16));
    }
    let (streams, report) = serve(config, vec![script, logon(b"Idle")], world);
    let quest = &report.quest;
    let walker_q = quest_events(&streams[0]);
    let idle_q = quest_events(&streams[1]);
    let summary = format!(
        "{} frames, den rooms {den_rooms:?}, entered {:?}, commands {:?}, attached {}, kills {}, region {:?}, timers {}, requests {:?}, unported {:?}",
        report.frames,
        quest.entered,
        quest.commands,
        quest.attached.len(),
        quest.kills.len(),
        quest.den_region,
        quest.timer_frames.len(),
        quest.requests,
        quest.unported,
    );
    eprintln!("{summary}");
    let show = |events: &[Q]| events.iter().filter(|q| !matches!(q, Q::Vitals)).cloned().collect::<Vec<_>>();
    eprintln!("walker quest packets: {:?}", show(&walker_q));
    eprintln!("idle quest packets: {:?}", show(&idle_q));

    // The join: 0x5E, 0x28 type 6, 0x29, then the load's vitals.
    let intro = vec![1u8; 37];
    for (client, events) in [(0, &walker_q), (1, &idle_q)] {
        assert_eq!(events[..4], [Q::IntroFlags(intro.clone()), Q::Info(6, 0, 0), Q::GameRecord, Q::Vitals], "client {client} join packets");
    }

    // The greeting: 0x8A and the 0x12 sound for the walker, before the 0x13; none for the
    // observer.
    let text_at = walker_q.iter().position(|q| matches!(q, Q::Text(..))).unwrap_or_else(|| panic!("walker 0x27\n{summary}"));
    assert!(walker_q[..text_at].contains(&Q::Wants(FLAVIE_GUID)), "0x8A before the 0x27\n{summary}");
    assert!(walker_q.contains(&Q::Sound(FLAVIE_GUID, 0x12)), "Flavie's greeting sound\n{summary}");
    assert!(!idle_q.iter().any(|q| matches!(q, Q::Wants(_))), "the observer is out of Flavie's reach");

    // The interaction: 0x27 (two A1Q7 rows of the drawn tables, newest first), 0x29, 0x28 type 1.
    assert_eq!(quest.commands[0], (30, 0, QuestCommand::Interact(FLAVIE_GUID), Some(NpcCommand::Began)), "{summary}");
    let mut seed = Seed::from_words(WALKER_SEED.0, WALKER_SEED.1);
    let first = 0x3B + seed.draw_below(2) as u16;
    let second = 0x3B + seed.draw_below(2) as u16;
    assert_eq!(walker_q[text_at], Q::Text(FLAVIE_GUID, vec![(0, second), (0, first)]), "Flavie's gossip");
    assert_eq!(walker_q[text_at + 1], Q::GameRecord);
    assert_eq!(walker_q[text_at + 2], Q::Info(1, FLAVIE_GUID, 0));

    // The level changes: town -> Blood Moor, then the stand-in Den.
    let walker_entries: Vec<(i32, i32)> = quest.entered.iter().filter(|e| e.1 == 0).map(|e| (e.2, e.3)).collect();
    assert_eq!(walker_entries.first(), Some(&(TOWN_LEVEL, MOOR_LEVEL)), "{summary}");
    assert!(walker_entries.contains(&(MOOR_LEVEL, LEVEL_DEN)), "{summary}");

    // The stand-in Den's counters: every room counted, every spawn killed by the script.
    let region = quest.den_region;
    assert_eq!(region.level_rooms, den_rooms.len() as i32, "{summary}");
    assert_eq!(region.rooms_count, den_rooms.len() as i32, "{summary}");
    assert!(region.spawn >= 2, "the Den rooms hold a countdown's worth of monsters\n{summary}");
    assert_eq!(region.kill, region.spawn, "{summary}");
    assert_eq!(quest.kills.len() as u32, region.spawn, "{summary}");
    let attached: BTreeSet<u32> = quest.attached.iter().copied().collect();
    assert_eq!(attached.len() as u32, region.spawn);

    // Both players: the Den entry, the countdown (each kill leaving 1..=5 alive, left = spawn -
    // kill), the observer's CannotComplete, the completion event and the timer's state.
    let walker_den: Vec<Q> = walker_q.iter().filter(|q| matches!(q, Q::State(1, ..) | Q::Event(_))).cloned().collect();
    let idle_den: Vec<Q> = idle_q.iter().filter(|q| matches!(q, Q::State(1, ..) | Q::Event(_))).cloned().collect();
    let first_left = (region.spawn - 1).min(5) as u16;
    let countdown: Vec<Q> = (1..=first_left).rev().map(|left| Q::State(1, 0x20, 4, left)).collect();
    let mut want_walker = vec![Q::State(1, 0, 2, 0)];
    want_walker.extend(countdown.iter().cloned());
    want_walker.extend([Q::Event(0), Q::State(1, 0, 5, 0)]);
    let mut want_idle = vec![Q::State(1, 0, 2, 0)];
    want_idle.extend(countdown.iter().cloned());
    want_idle.extend([Q::State(1, 0, 0xC, 0), Q::Event(0), Q::State(1, 0, 0xC, 0)]);
    assert_eq!(walker_den, want_walker, "walker Den packets\n{summary}");
    assert_eq!(idle_den, want_idle, "observer Den packets\n{summary}");

    // The completion frame's packets in order.
    let walker_done = walker_q.iter().position(|q| *q == Q::Event(0)).unwrap();
    let walker_record = JUST_COMPLETED_BIT | REWARD_AWAITS_BIT | STEP4_BIT;
    assert_eq!(walker_q[walker_done - 1], Q::Info(6, 0, walker_record), "walker 0x28 before the 0x89");
    let idle_done = idle_q.iter().position(|q| *q == Q::Event(0)).unwrap();
    let idle_record = CANNOT_COMPLETE_BIT | STEP4_BIT;
    assert_eq!(
        idle_q[idle_done - 3..=idle_done],
        [Q::State(1, 0, 0xC, 0), Q::Info(6, 0, idle_record), Q::Info(6, 0, idle_record), Q::Event(0)],
        "observer CannotComplete, then the event"
    );
    assert_eq!(quest.records[0][1], walker_record);
    assert_eq!(quest.records[1][1], idle_record);
    assert_eq!(quest.records[0][1] & COMPLETED_BIT, 0, "the reward waits for Akara");
    assert!(quest.requests.contains(&Request::Sound { client: 0, sound: 0x23, only_self: true }), "Quest01PlayCompletionSound for the walker");
    // The timer fired after at least nine quest ticks past the last kill.
    let last_kill = quest.kills.last().unwrap().0;
    assert!(quest.timer_frames.iter().filter(|&&frame| frame > last_kill).count() >= 9, "{summary}");
}
