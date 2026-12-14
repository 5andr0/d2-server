//! Monster assignment stats from direct lists and installed monster properties.

use d2_gs::monsters::{self, AssignBits, AssignStop, MonsterClassId, MonsterPacket, SentStat};

use super::{Area, EXPANSION, Fixture, Game, LiveGame, client, installed, mode_observers};
use crate::monster::msg::{self, UmodBlock};
use crate::monster::states::{StatList, StatSend};

struct Widths([u8; 16]);

impl monsters::AssignTables for Widths {
    fn comp_info(&self, _: MonsterClassId, component: usize) -> Option<u32> {
        self.0.get(component).copied().map(u32::from)
    }

    fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
        match stat {
            67 => Some((3, 4)),
            93 | 105 => Some((0, 9)),
            181 => Some((0, 7)),
            _ => None,
        }
    }
}

fn reveal(area: &mut Area, game: &Game, id: usize) -> AssignBits {
    let packets = area.init_unit_packets(game, 0, id);
    let (MonsterPacket::Assign(assign), len) = monsters::decode(&packets[0]).unwrap().unwrap() else { panic!("expected assignment") };
    assert_eq!(len, packets[0].len());
    let class = &area.st.rules_for(&area.st.units[id]).class;
    assert_eq!(i32::from(assign.class.0), class.id);
    let bits = assign.decode_bits(Some(&Widths(class.components.counts)));
    assert_eq!(bits.stop, AssignStop::Complete);
    bits
}

fn speed(value: u32) -> [SentStat; 2] {
    [93, 105].map(|stat| SentStat { stat, param: 0, value })
}

#[test]
fn class_704_assignment_speed_pair_after_modifiers() {
    let mut list = StatList::new(0x40, 0, 4, 1);
    list.set_stat(105, 30, 0);
    list.set_stat(93, 30, 0);
    let mut costs = vec![StatSend::default(); 106];
    for stat in [93, 105] {
        costs[stat] = StatSend { send_other: true, signed: true, bits: 9, ..Default::default() };
    }
    let block = UmodBlock { monster_type: 8, umods: vec![5, 6, 7, 8, 9], ..Default::default() };
    let packet = msg::add_monster_full(1, 704, 100, 101, 128, 1, &[0; 16], &[0; 16], Some(&block), None, Some((&list, &costs)));
    let (MonsterPacket::Assign(assign), len) = monsters::decode(&packet).unwrap().unwrap() else { panic!("expected assignment") };
    assert_eq!((packet.len(), len, assign.class.0, assign.bits.len()), (29, 29, 704, 16));
    let bits = assign.decode_bits(Some(&Widths([0; 16])));
    assert_eq!(bits.stop, AssignStop::Complete);
    assert_eq!(bits.stats, speed(30));
    assert_eq!(bits.padding_bits, 5);
    let mut tail = d2_bits::bits::BitReader::new(&assign.bits);
    tail.pos = 77;
    assert_eq!(tail.read(1).unwrap(), 1);
    for (offset, word) in [(78, 93), (87, 30), (96, 105), (105, 30), (114, 511)] {
        assert_eq!(tail.pos, offset);
        assert_eq!(tail.read(9).unwrap(), word);
    }
    assert_eq!(tail.read(5).unwrap(), 0);
}

#[test]
fn assignment_uses_first_active_direct_list_and_caps_before_filtering() {
    let (game, mut area) = mode_observers();
    let costs = &mut area.st.rules.states.stats;
    costs[0] = StatSend { send_other: true, bits: 0, ..Default::default() };
    costs[1] = StatSend { bits: 8, ..Default::default() };
    costs[67] = StatSend { send_other: true, signed: true, bits: 4, param_bits: 3, ..Default::default() };
    costs[93] = StatSend { send_other: true, bits: 9, ..Default::default() };
    costs[105] = costs[93];
    let unit = &mut area.st.units[2];
    unit.set(93, 120);
    unit.item_stats.insert(93 << 16, 20);
    for (state, flags, value) in [(0, 0x40, 1), (0, 0x41, 30), (1, 0x40, 2), (0, 0x2040, 3), (0, 0x80, 4)] {
        let mut list = StatList::new(flags, 0, 4, unit.guid);
        list.state = state;
        list.set_stat(93, value, 0);
        if flags == 0x41 {
            for stat in 0..14 {
                list.set_stat(stat, 1, 0);
            }
            list.set_stat(67, -10, 11);
            list.set_stat(105, 30, 0);
        }
        unit.states.attach(list);
    }
    assert_eq!(reveal(&mut area, &game, 2).stats, [
        SentStat { stat: 67, param: 3, value: 6 },
        SentStat { stat: 93, param: 0, value: 30 },
    ]);
}

#[test]
fn assignment_distinguishes_absent_empty_and_filtered_lists() {
    let (game, mut area) = mode_observers();
    assert_eq!(reveal(&mut area, &game, 2).padding_bits, 0);
    area.st.rules.states.stats[93] = StatSend { send_other: true, bits: 9, ..Default::default() };
    let states = &mut area.st.units[2].states;
    let mut older = StatList::new(0x40, 0, 4, 1);
    older.set_stat(93, 30, 0);
    states.attach(older);
    states.attach(StatList::new(0x40, 0, 4, 1));
    for stat in [None, Some(68), Some(400)] {
        if let Some(stat) = stat {
            area.st.units[2].states.lists.last_mut().unwrap().set_stat(stat, 1, 0);
        }
        let bits = reveal(&mut area, &game, 2);
        assert!(bits.stats.is_empty());
        assert_eq!(bits.padding_bits, 8);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_monprop_assignment_by_class_and_difficulty() {
    let data = installed();
    let players = [(104, 100)];
    let game = Game { clients: vec![client(0, players[0])], ..Game::default() };
    let monsters = [
        (704, (100, 100)), (242, (110, 100)), (295, (100, 110)), (186, (110, 110)),
        (271, (90, 90)), (338, (100, 90)), (359, (110, 90)), (561, (120, 90)),
    ];
    for difficulty in 0..=2 {
        let mut area = data.area(Fixture::new(LiveGame { difficulty, ..EXPANSION }, &monsters, &players));
        for id in [1, 2] {
            let bits = reveal(&mut area, &game, id);
            if difficulty == 0 {
                assert!(area.st.units[id].states.monster_properties().is_none());
                assert!(bits.stats.is_empty());
            } else {
                assert_eq!(bits.stats, speed(15 * u32::from(difficulty)));
            }
        }
        let fade = if difficulty == 0 { 1 } else { 2 };
        assert_eq!(reveal(&mut area, &game, 3).stats, [SentStat { stat: 181, param: 0, value: fade }]);

        // Crushing blow contributes to the monster but lacks Send Other.
        assert_eq!(area.st.units[4].stat(136), [0, 15, 25][usize::from(difficulty)]);
        assert!(reveal(&mut area, &game, 4).stats.is_empty());

        for id in 5..=8 {
            area.st.combat.merc.mercs.insert(id as super::UnitId);
            let hireling = &mut area.st.units[id];
            for (stat, value) in [(68, -10), (93, 40), (105, 30)] {
                let base = hireling.stat(stat);
                hireling.item_stats.insert(stat << 16, value);
                assert_eq!(hireling.stat(stat), base + value);
            }
            assert!(hireling.states.monster_properties().is_none());
            let bits = reveal(&mut area, &game, id);
            assert!(bits.unique.is_some() && bits.stats.is_empty());
        }
    }
}
