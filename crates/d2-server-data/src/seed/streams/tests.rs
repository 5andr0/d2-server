//! Check which streams advance during game creation, unit allocation and map
//! generation. Expected words use independent wide-integer calculations.
//! Samples A and B provide deterministic clock inputs.

use super::*;

struct FixedClock {
    counter: u32,
    reads: Vec<(u32, u32)>,
    next: usize,
}

impl FixedClock {
    fn new(counter: u32, reads: &[(u32, u32)]) -> Self {
        Self {
            counter,
            reads: reads.to_vec(),
            next: 0,
        }
    }

    fn exhausted(&self) -> bool {
        self.next == self.reads.len()
    }
}

impl CreationClock for FixedClock {
    fn performance_counter_low(&mut self) -> u32 {
        self.counter
    }

    // Each mix samples seconds before milliseconds.
    fn time32(&mut self) -> u32 {
        self.reads[self.next].0
    }

    fn tick_count(&mut self) -> u32 {
        let tick = self.reads[self.next].1;
        self.next += 1;
        tick
    }
}

struct Expected {
    clock: Option<(u32, [(u32, u32); 2])>,
    forced: u32,
    after_roll_seed: (u32, u32),
    map: u32,
    monster: u32,
    object: u32,
    npc: u32,
    quest: u32,
    before_owner: (u32, u32),
    owner: (u32, u32),
    axe_unit: u32,
    axe_modifier: u32,
    after_axe: (u32, u32),
    act_one_start: u32,
}

const A: Expected = Expected {
    clock: Some((
        0x1234_5678,
        [(0x6500_0000, 0x0123_4567), (0x6500_0000, 0x0123_4568)],
    )),
    forced: FORCED_SEED_SENTINEL,
    after_roll_seed: (0x2313_861E, 0x128C_5861),
    map: 0x75DA_A7E7,
    monster: 0x3337_6D77,
    object: 0x95E5_770B,
    npc: 0x2269_789F,
    quest: 0x2E82_89E4,
    before_owner: (0x2E82_89E4, 0x0E5A_5CFB),
    owner: (0x54B6_B96F, 0x1366_205C),
    axe_unit: 0x6E2B_42C7,
    axe_modifier: 0x4C19_B126,
    after_axe: (0x4C19_B126, 0x2DF3_5D69),
    act_one_start: 0x325F_275D,
};

// Covers uptime wrap between the two mixes and a later second time read.
const B: Expected = Expected {
    clock: Some((
        0xFEDC_BA98,
        [(0x6553_F100, 0xFFFF_FFFF), (0x6553_F101, 0x0000_0000)],
    )),
    forced: FORCED_SEED_SENTINEL,
    after_roll_seed: (0xABAA_4696, 0x13F9_70FA),
    map: 0x36FE_37CC,
    monster: 0xA9BA_2268,
    object: 0x43A0_A208,
    npc: 0x4EBB_E859,
    quest: 0xF456_D410,
    before_owner: (0xF456_D410, 0x20D6_E010),
    owner: (0xA351_1060, 0x65E9_7923),
    axe_unit: 0x16C1_1303,
    axe_modifier: 0x53B5_8F25,
    after_axe: (0x53B5_8F25, 0x097D_9812),
    act_one_start: 0xF0CB_B296,
};

const FORCED_ONE: Expected = Expected {
    clock: None,
    forced: 1,
    after_roll_seed: (1, 666),
    map: 1,
    monster: 0x6AC6_935F,
    object: 0x2F2E_D81B,
    npc: 0x2806_87C4,
    quest: 0xB6AA_B839,
    before_owner: (0xB6AA_B839, 0x10B1_BFE6),
    owner: (0xBFC7_93C3, 0x4C30_5F9E),
    axe_unit: 0x2AB4_C4AD,
    axe_modifier: 0x9B88_0D20,
    after_axe: (0x9B88_0D20, 0x11CF_F966),
    act_one_start: 0x6AC6_935F,
};

fn clock_for(expected: &Expected) -> FixedClock {
    match expected.clock {
        Some((counter, reads)) => FixedClock::new(counter, &reads),
        // The forced branch reads no clock.
        None => FixedClock::new(0, &[]),
    }
}

#[test]
fn creation_owner_link_and_first_item_follow_stream_ownership() {
    for (name, expected) in [("A", &A), ("B", &B), ("forced 1", &FORCED_ONE)] {
        let mut clock = clock_for(expected);
        let mut rng = GameRng::create_traced(expected.forced, &mut clock);
        assert!(clock.exhausted(), "{name}: clock reads");
        assert_eq!(rng.forced(), expected.clock.is_none(), "{name}");
        assert_eq!(rng.map_seed(), expected.map, "{name}: map");
        assert_eq!(rng.object_seed(), expected.object, "{name}: object");
        assert_eq!(rng.monster_seed(), expected.monster, "{name}: monster");
        assert_eq!(rng.monster_region().words(), (expected.monster, 666));
        assert_eq!(rng.object_control().words(), (expected.object, 666));
        assert_eq!(rng.npc_control().words(), (expected.npc, 666));
        assert_eq!(rng.quest_control().words(), (expected.quest, 666));
        assert_eq!(rng.game().words(), expected.before_owner, "{name}");

        // Creation consumes five parent draws on the clock branch and four when forced.
        let consumers: Vec<_> = rng.trace().iter().map(|draw| draw.consumer).collect();
        let forks = [
            Consumer::MonsterRegionFork,
            Consumer::ObjectControlFork,
            Consumer::NpcControlFork,
            Consumer::QuestControlFork,
        ];
        if expected.clock.is_some() {
            assert_eq!(consumers[0], Consumer::RollSeed, "{name}");
            assert_eq!(rng.trace()[0].after, expected.after_roll_seed, "{name}");
            assert_eq!(&consumers[1..], &forks, "{name}");
        } else {
            assert_eq!(consumers, forks, "{name}");
            assert_eq!(rng.trace()[0].before, expected.after_roll_seed, "{name}");
        }
        for pair in rng.trace().windows(2) {
            assert_eq!(pair[0].after, pair[1].before, "{name}: contiguous game draws");
        }

        // Players receive their GUID at creation and their seed when linked.
        let player = rng.create_unit(UnitType::Player);
        assert_eq!((player.guid, player.seed.as_ref()), (1, None));
        assert_eq!(rng.game().words(), expected.before_owner, "{name}");
        let owner = rng.link_player(player.guid);
        assert_eq!(owner.words(), (expected.owner.0, 666), "{name}: owner");
        assert_eq!(rng.game().words(), expected.owner, "{name}");

        // The first item takes the unit seed, then the modifier seed, then its GUID.
        let item = rng.create_unit(UnitType::Item);
        assert_eq!(item.guid, 1);
        assert_eq!(item.seed, Some(Seed::from_initial(expected.axe_unit)), "{name}");
        assert_eq!(
            item.item_seed,
            Some(Seed::from_initial(expected.axe_modifier)),
            "{name}"
        );
        assert_eq!(rng.game().words(), expected.after_axe, "{name}");
        assert_eq!(rng.guid_counter(UnitType::Player), 1);
        assert_eq!(rng.guid_counter(UnitType::Item), 1);

        let act = ActDrlgSeeds::allocate(0, rng.map_seed());
        assert_eq!(act.start_seed, expected.act_one_start, "{name}: act start");
        assert_eq!(act.game_low_seed, expected.map);
        // Rogue Encampment (level 1) starts at the act's start seed plus one.
        assert_eq!(
            act.level_seed(1),
            Seed::from_initial(expected.act_one_start.wrapping_add(1))
        );
    }
}

#[test]
fn a_second_link_continues_the_same_game_stream() {
    // One owner link and one item constructor, then a second link with no world work.
    for (expected, second) in [
        (&A, (0xF0C2_0FA7, 0x1FBD_AA41)),
        (&B, (0x9D57_8F8B, 0x22EA_1B08)),
    ] {
        let mut rng = GameRng::create(expected.forced, &mut clock_for(expected));
        let first = rng.create_unit(UnitType::Player);
        rng.link_player(first.guid);
        rng.create_unit(UnitType::Item);
        let next = rng.create_unit(UnitType::Player);
        assert_eq!(next.guid, 2);
        assert_eq!(rng.link_player(next.guid), Seed::from_initial(second.0));
        assert_eq!(rng.game().words(), second);
    }
}

#[test]
fn independent_generations_keep_separate_streams_and_counters() {
    let mut a = GameRng::create(A.forced, &mut clock_for(&A));
    let mut b = GameRng::create(B.forced, &mut clock_for(&B));
    let player_a = a.create_unit(UnitType::Player);
    a.link_player(player_a.guid);
    assert_eq!(b.game().words(), B.before_owner);
    let player_b = b.create_unit(UnitType::Player);
    assert_eq!(player_b.guid, 1);
    b.link_player(player_b.guid);
    assert_eq!(a.game().words(), A.owner);
    assert_eq!(b.game().words(), B.owner);

    // Replacing a generation starts again from cold creation with zero counters.
    let replacement = GameRng::create(A.forced, &mut clock_for(&A));
    assert_eq!(replacement.game().words(), A.before_owner);
    assert_eq!(replacement.guid_counter(UnitType::Player), 0);
    assert_eq!(b.game().words(), B.owner);
}

#[test]
fn forced_sentinel_selects_the_clock_branch_and_other_values_force() {
    let mut clock = FixedClock::new(0, &[]);
    let forced = GameRng::create(0, &mut clock);
    assert!(forced.forced());
    assert_eq!(forced.map_seed(), 0);
    // A forced zero starts at (0, 666): the first draw returns the high word.
    assert_eq!(forced.monster_seed(), 666);
}

#[test]
fn clock_mix_wraps_and_masks_to_thirty_one_bits() {
    // A first mix: sum 0x6623_9BDF then three LCG steps.
    assert_eq!(
        mix_random_seed(0x6500_0000, 0x0123_4567, 0x1234_5678),
        0x2C78_65B4
    );
    // B first mix: the 32-bit sum wraps.
    assert_eq!(
        mix_random_seed(0x6553_F100, 0xFFFF_FFFF, 0xFEDC_BA98),
        0x2FE3_BBCC
    );
    let mut counter = 7;
    let mut clock = FixedClock::new(0, &[(0x6500_0000, 0x0123_4567)]);
    let seed = unparented_unit_seed(&mut counter, &mut clock);
    assert_eq!(counter, 8);
    assert_eq!(
        seed,
        Seed::from_initial(mix_random_seed(0x6500_0000, 0x0123_4567, 14))
    );
}

#[test]
fn non_player_units_take_one_draw_and_items_two_before_their_guid() {
    let mut rng = GameRng::create(1, &mut FixedClock::new(0, &[]));
    let mut parent = rng.game().clone();
    for unit_type in [
        UnitType::Monster,
        UnitType::Object,
        UnitType::Missile,
        UnitType::Tile,
    ] {
        let unit = rng.create_unit(unit_type);
        assert_eq!(unit.seed, Some(parent.fork()), "{unit_type:?}");
        assert_eq!(unit.item_seed, None);
        assert_eq!(unit.guid, 1, "{unit_type:?}: per-type counter");
        assert_eq!(rng.game(), parent);
    }
    let item = rng.create_unit(UnitType::Item);
    assert_eq!(item.seed, Some(parent.fork()));
    assert_eq!(item.item_seed, Some(parent.fork()));
    assert_eq!(rng.game(), parent);
}

#[test]
fn guid_counter_skips_the_all_ones_value() {
    let mut rng = GameRng::create(1, &mut FixedClock::new(0, &[]));
    rng.guid_counters[UnitType::Monster as usize] = u32::MAX - 1;
    assert_eq!(rng.allocate_guid(UnitType::Monster), 1);
    assert_eq!(rng.allocate_guid(UnitType::Monster), 2);
}

#[test]
fn act_allocation_draws_by_act() {
    // (act, map, start, act stream after allocation, Act II tombs, Act III interlink)
    let cases = [
        (0, 0x75DA_A7E7, 0x325F_275D, (0x325F_275D, 0x3127_F349), None, None),
        (1, 0x75DA_A7E7, 0x325F_275D, (0x0E55_4123, 0x2E11_8492), Some((68, 69)), None),
        (2, 0x75DA_A7E7, 0x325F_275D, (0x6E73_8DDA, 0x1502_7861), None, Some(false)),
        (3, 0x75DA_A7E7, 0x325F_275D, (0x325F_275D, 0x3127_F349), None, None),
        (4, 0x75DA_A7E7, 0x325F_275D, (0x325F_275D, 0x3127_F349), None, None),
        // Act II repeats its staff/boss pair until they differ: three passes here.
        (1, 0x36FE_37CC, 0xF0CB_B296, (0x3E97_E86E, 0x563A_5133), Some((67, 68)), None),
        (1, 13, 0x6C15_5C9B, (0x597C_E273, 0x6A12_53B9), Some((69, 71)), None),
        (2, 1, 0x6AC6_935F, (0x2F2E_D81B, 0x2C89_0AFD), None, Some(true)),
    ];
    for (act, map, start, after, tombs, interlink) in cases {
        let seeds = ActDrlgSeeds::allocate(act, map);
        assert_eq!(seeds.start_seed, start, "act {act} map {map:#x}");
        assert_eq!(seeds.seed.words(), after, "act {act} map {map:#x}");
        assert_eq!(seeds.tombs, tombs, "act {act} map {map:#x}");
        assert_eq!(seeds.jungle_interlink, interlink, "act {act} map {map:#x}");
        assert_eq!(seeds.level_seed(u32::MAX), Seed::from_initial(start.wrapping_sub(1)));
    }
}

#[test]
fn child_draws_record_stream_identity_and_words() {
    let mut rng = GameRng::create_traced(1, &mut FixedClock::new(0, &[]));
    let before = rng.object_control().words();
    let value = rng.child_draw(StreamId::ObjectControl, "day-night");
    let record = *rng.trace().last().unwrap();
    assert_eq!(record.stream, StreamId::ObjectControl);
    assert_eq!(record.consumer, Consumer::Callback("day-night"));
    assert_eq!(record.before, before);
    assert_eq!(record.after, rng.object_control().words());
    assert_eq!(record.value, value);
    // The game stream is untouched by a child draw.
    assert_eq!(rng.game().words(), FORCED_ONE.before_owner);
}

#[test]
fn object_timers_draw_the_object_control_fork_not_the_game_stream() {
    use crate::object_timers::{
        ObjectEffect, ObjectRow, ObjectUnit, RANDOM_CYCLE_CLASS, slot, update_day_night,
    };
    let mut rng = GameRng::create(1, &mut FixedClock::new(0, &[]));
    // The object-control stream starts at `(object_seed, 666)`.
    assert_eq!(rng.object_control().words(), (0x2F2E_D81B, 666));
    let game = rng.game().words();
    let mut unit = ObjectUnit {
        class_id: RANDOM_CYCLE_CLASS,
        mode: 0,
        shrine_id: 0,
        activating_player_guid: 0,
    };
    let out: Vec<ObjectEffect<u32>> =
        update_day_night(&mut unit, &ObjectRow::default(), 0, 0, rng.object_control());
    // 0xFB7D7F61 % 250 + 25.
    assert_eq!(out[0], ObjectEffect::SetEvent { kind: slot::DAY_NIGHT, frame: 100 });
    assert_eq!(rng.object_control().low(), 0xFB7D_7F61);
    assert_eq!(rng.game().words(), game);
}
