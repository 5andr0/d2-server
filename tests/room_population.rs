use d2_server::room_population::{
    ActiveRoom, LoadedAct,
    PopulationStep::{
        self, PopulateObjects, RestoreInactive, SpawnActors, SpawnPreparedEntrants, TryWandering,
    },
    populate_dirty_acts,
};

fn room(id: u8, initialized: bool, inactive_restore_processed: bool) -> ActiveRoom<u8> {
    ActiveRoom {
        id,
        initialized,
        inactive_restore_processed,
    }
}

fn act(id: u8, dirty: bool, rooms: Vec<ActiveRoom<u8>>) -> LoadedAct<u8, u8> {
    LoadedAct { id, dirty, rooms }
}

// Each event snapshots the act, room, effect, initialized bit and inactive-processed bit.
fn pass(acts: &mut [LoadedAct<u8, u8>]) -> Vec<(u8, u8, PopulationStep, bool, bool)> {
    let mut events = Vec::new();
    populate_dirty_acts(acts, |act, room, step| {
        events.push((
            *act,
            room.id,
            step,
            room.initialized,
            room.inactive_restore_processed,
        ));
    });
    events
}

fn room_states(act: &LoadedAct<u8, u8>) -> Vec<(u8, bool, bool)> {
    act.rooms
        .iter()
        .map(|room| (room.id, room.initialized, room.inactive_restore_processed))
        .collect()
}

#[test]
fn dirty_pass_follows_caller_order_and_commits_room_flags_after_effects() {
    // Deliberately unsorted IDs. The clean act sits between two dirty, populated acts.
    let mut acts = [
        act(9, true, vec![room(8, false, false), room(2, true, false)]),
        act(6, false, vec![room(3, false, true)]),
        act(4, true, vec![]),
        act(1, true, vec![room(7, true, true), room(5, false, true)]),
    ];

    assert_eq!(
        pass(&mut acts),
        [
            (9, 8, TryWandering, false, false),
            (9, 8, SpawnPreparedEntrants, false, false),
            (9, 8, RestoreInactive, false, false),
            (9, 8, PopulateObjects, false, false),
            (9, 8, SpawnActors, false, false),
            (9, 2, TryWandering, true, false),
            (9, 2, RestoreInactive, true, false),
            (1, 7, TryWandering, true, true),
            (1, 5, TryWandering, false, true),
            (1, 5, SpawnPreparedEntrants, false, true),
            (1, 5, RestoreInactive, false, true),
            (1, 5, PopulateObjects, false, true),
            (1, 5, SpawnActors, false, true),
        ]
    );

    let settled = [
        vec![(8, true, true), (2, true, true)],
        vec![(3, false, true)],
        vec![],
        vec![(7, true, true), (5, true, true)],
    ];
    assert!(acts.iter().all(|act| !act.dirty));
    assert_eq!(acts.each_ref().map(room_states), settled);

    assert!(pass(&mut acts).is_empty());
    assert!(acts.iter().all(|act| !act.dirty));
    assert_eq!(acts.each_ref().map(room_states), settled);

    // The caller schedules another pass and supplies one previously unseen room.
    acts[0].dirty = true;
    acts[0].rooms.push(room(1, false, false));
    assert_eq!(
        pass(&mut acts),
        [
            (9, 8, TryWandering, true, true),
            (9, 2, TryWandering, true, true),
            (9, 1, TryWandering, false, false),
            (9, 1, SpawnPreparedEntrants, false, false),
            (9, 1, RestoreInactive, false, false),
            (9, 1, PopulateObjects, false, false),
            (9, 1, SpawnActors, false, false),
        ]
    );
    assert!(acts.iter().all(|act| !act.dirty));
    let mut final_states = settled;
    final_states[0].push((1, true, true));
    assert_eq!(acts.each_ref().map(room_states), final_states);
}
