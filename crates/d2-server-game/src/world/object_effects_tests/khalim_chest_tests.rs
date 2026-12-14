use super::{Quests, Seed, WorldSource, build_world_area_game, installed, operate, qs, real, room_center};
use crate::item::drop_spot::open_area;
use crate::item::pickable::{Pickable, check_if_pickable};
use crate::quest::{ObjectOperate, QuestItem, Request, Seeds, Spawn, Target, a3q2, code, int, unit};
use crate::world::object_effects::QuestWorldSeeds;

const GOLD: u32 = code(b"gld ");
const HEART: u32 = code(b"qhr ");
const EYE: u32 = code(b"qey ");
const BRAIN: u32 = code(b"qbr ");

struct Floor {
    attempts: Vec<Spawn>,
    reject_first: usize,
}

impl Seeds for Floor {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        self.attempts.push(spawn.clone());
        (self.attempts.len() > self.reject_first).then_some(Target {
            unit_type: unit::ITEM,
            guid: self.attempts.len() as u32,
            ..Target::default()
        })
    }
}

#[test]
fn relic_chests_attempt_each_pile_and_missing_relic_once_even_after_failure() {
    let object = Target { guid: 70, unit_type: unit::OBJECT, ..Target::default() };
    let chest = object.unit();
    let op = ObjectOperate { object, has_mode1: true, frame_count1: 4 << 8, ..ObjectOperate::default() };
    for (relic, other, counter) in [(HEART, EYE, 0), (EYE, BRAIN, 1), (BRAIN, HEART, 2)] {
        // Reject all placements, accept only the last relic, then accept every drop.
        for (seed, piles, reject_first, successes) in [(3, 5, 7, 0), (5, 9, 10, 1), (1, 6, 0, 2)] {
            let mut q = Quests::new(seed, false, 0);
            for p in 0..6 {
                q.add_player(p, p as u32 + 1, 4, p as u16, [0; 48]);
            }
            // The opener has another part. A completed player elsewhere still counts.
            for (p, item) in [(0, other), (1, relic), (2, code(b"qf2 "))] {
                q.players[p].items.push(QuestItem { guid: 20 + p as u32, code: item, quest: 0x11 });
            }
            q.players[0].level = Some(75);
            q.players[3].level = Some(1);
            q.qset(3, real::KHALIM, qs::COMPLETED);
            q.players[4].left = true;
            q.players[5].is_body = true;
            let mut floor = Floor { attempts: Vec::new(), reject_first };
            let mut expected_seed = q.seed.clone();
            expected_seed.draw();
            a3q2::open_relic_chest(&mut q, &op, relic, &mut floor);
            assert!(matches!(q.requests.as_slice(), [
                Request::SetMode { unit, mode: 1 },
                Request::SetEvent { event: 1, delay: 4, .. },
                Request::Untargetable { .. },
                Request::ChestDrop { client: 0, .. },
            ] if *unit == chest));
            q.requests.clear();
            for mode in [1, 2] {
                let repeat = ObjectOperate { object: Target { mode, ..object }, ..op };
                a3q2::open_relic_chest(&mut q, &repeat, relic, &mut floor);
            }
            assert!(q.requests.is_empty());
            assert_eq!(q.seed, expected_seed);
            let drop_item = |code| Spawn::ItemDrop { at: chest, code, level: -1, quality: 2 };
            let mut expected = vec![drop_item(GOLD); piles];
            expected.extend([drop_item(relic), drop_item(relic)]);
            assert_eq!(floor.attempts, expected);
            let data = &q.quest(int::KHALIM).sp.a3q2;
            assert_eq!(data.eye_count, 2);
            let mut counters = [(0, false); 3];
            if successes > 0 {
                counters[counter] = (successes, true);
                assert!(q.unit(unit::ITEM, (piles + 2) as u32).is_some());
            }
            assert_eq!([
                (data.brain_count, data.brain_dropped),
                (data.flail_count, data.flail_dropped),
                (data.heart_count, data.heart_dropped),
            ], counters);
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn relic_chests_keep_the_blocked_room_fallback_and_separate_pickup_rules() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let [x, y] = room_center(&world, room);
    let mut q = area.st.quests.take().unwrap();
    let completed = q.add_player(1, 2, 4, u16::MAX, [0; 48]);
    q.qset(completed, real::KHALIM, qs::COMPLETED);
    for (function, relic) in [
        (operate::KHALIM_HEART_CHEST, HEART),
        (operate::KHALIM_EYE_CHEST, EYE),
        (operate::KHALIM_BRAIN_CHEST, BRAIN),
    ] {
        let class = (0..1000).find(|&id| world.population.object_shape(id).is_ok_and(|s| s.operate == function)).unwrap();
        let guid = world.create_object(area.map_mut(), class, [x, y], room, 0).unwrap();
        let object = Target { guid, class, unit_type: unit::OBJECT, room: Some(room as u32), x, y, mode: 0 };
        let op = ObjectOperate { object, ..ObjectOperate::default() };
        // A wall blocks the search, but a valid starting room still accepts ordinary drops.
        // Without any room at the chest, both kinds of placement fail outright.
        for valid_room in [false, true] {
            let origin = if valid_room { (x - 5, y - 5) } else { (x + 100, y + 100) };
            *area.map_mut() = open_area(room, origin, 12);
            area.map_mut().rooms[room].cells.fill(1);
            let before = area.st.loot.as_ref().unwrap().items.len();
            let piles = (q.seed.clone().draw() % 5 + 5) as usize;
            q.requests.clear();
            let mut seeds = QuestWorldSeeds::new(&mut world, &mut area, &mut game);
            match function {
                operate::KHALIM_HEART_CHEST => a3q2::open_heart_chest(&mut q, &op, &mut seeds),
                operate::KHALIM_EYE_CHEST => a3q2::open_eye_chest(&mut q, &op, &mut seeds),
                operate::KHALIM_BRAIN_CHEST => a3q2::open_brain_chest(&mut q, &op, &mut seeds),
                _ => unreachable!(),
            };
            assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
            let loot = area.st.loot.as_ref().unwrap();
            let drops = &loot.items[before..];
            if !valid_room {
                assert!(drops.is_empty());
                continue;
            }
            assert_eq!(drops.len(), piles + 2);
            assert!(drops.iter().all(|g| g.item.pos == (x + 2, y + 3)));
            assert!(drops[..piles].iter().all(|g| g.item.code == GOLD));
            let first = &drops[piles].item;
            let second = &drops[piles + 1].item;
            assert_eq!((first.code, second.code), (relic, relic));
            assert_ne!(first.guid, second.guid);
            let tables = &loot.data.tables;
            assert_eq!(check_if_pickable(tables, first, &[], &q.players[0].record, &[]), Pickable::Yes);
            assert_eq!(check_if_pickable(tables, first, &[], &q.players[completed].record, &[]), Pickable::No);
            assert_eq!(check_if_pickable(tables, second, std::slice::from_ref(first), &q.players[0].record, &[]), Pickable::No);
        }
    }
}
