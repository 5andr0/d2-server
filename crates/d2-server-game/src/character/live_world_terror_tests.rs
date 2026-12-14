use super::*;
use crate::data_source::DataKind;

fn calendar() -> Calendar {
    Calendar::parse(br#"{"desecrated_zones":[{
        "start_time_utc":"1970-01-01 00:00:00", "seed":1,
        "zone_duration_minutes":2, "break_duration_minutes":1,
        "game_difficulties":{"rotw":{"nightmare":{
            "non_ladder_enabled":true,
            "defaults":{"bound_incl_min":10,"bound_incl_max":70,"boost_level":2}
        }}},
        "zones":[{"id":"test","levels":[{"level_id":0},{"level_id":19},{"level_id":2}]}]
    }]}"#).unwrap()
}

fn rotation() -> Rotation {
    Rotation::new(&DataRoot::native_d2r("."), true, Some(calendar())).unwrap().unwrap()
}

fn add(quests: &mut Quests, clients: &mut Vec<Client>, level: u16, completed: bool) {
    let index = clients.len();
    let mut record = [0; 48];
    if completed {
        quest::set(&mut record, real::EVE, qs::COMPLETED);
    }
    quests.add_player(index, index as u32 + 1, 0, u16::MAX, record);
    clients.push(Client { level, ..Client::default() });
}

fn native(index: usize) -> Option<ConnectionId> {
    Some(ConnectionId(index as u64 + 1))
}

fn receive(client: &mut Client) -> TerrorZone {
    let bytes = std::mem::take(&mut client.queue).chain().concat();
    let Event::TerrorZone(zone) = Event::decode(&bytes).unwrap() else { panic!("expected a zone event") };
    zone
}

fn clear() -> TerrorZone {
    TerrorZone { enabled: false, zone_id: 0, expires_at: 0, levels: vec![] }
}

fn active(terror_level: u8, expires_at: u64) -> TerrorZone {
    TerrorZone {
        enabled: true,
        zone_id: 19,
        expires_at,
        levels: [19, 2].map(|level_id| TerrorLevel { level_id, terror_level }).to_vec(),
    }
}

#[test]
fn creator_gate_is_final_and_uses_the_games_bank_and_ladder() {
    for (difficulty, ladder, completed) in [(0, false, true), (1, true, true), (1, false, false)] {
        let mut rotation = rotation();
        let mut quests = Quests::new(1, true, difficulty);
        let mut clients = Vec::new();
        add(&mut quests, &mut clients, 30, completed);
        quest::set(quests.rec_mut(0), real::EVE, qs::REWARD_AWAITS);
        rotation.refresh(42, ladder, &quests, &mut clients, native, Some(0)).unwrap();
        assert_eq!(receive(&mut clients[0]), clear());
        add(&mut quests, &mut clients, 60, true);
        rotation.refresh(180, ladder, &quests, &mut clients, native, Some(1)).unwrap();
        assert_eq!(receive(&mut clients[1]), clear());
        assert!(!clients[0].queue.has_dispatch_head());
    }
}

#[test]
fn opt_out_stays_locked_even_after_an_eligible_join_and_a_rotation() {
    let mut rotation = rotation();
    let mut quests = Quests::new(1, true, 1);
    let mut clients = Vec::new();
    rotation.configure(false, None);
    for (index, now) in [(0, 40), (1, 180)] {
        add(&mut quests, &mut clients, 50, true);
        rotation.configure(true, native(index));
        assert!(rotation.refresh(now, false, &quests, &mut clients, native, Some(index)).unwrap().is_none());
        assert_eq!(receive(&mut clients[index]), clear());
    }
    assert!(rotation.refresh(360, false, &quests, &mut clients, native, None).unwrap().is_none());
    assert!(clients.iter().all(|client| !client.queue.has_dispatch_head()));
}

#[test]
fn the_creators_upload_decides_eligibility_even_if_a_guest_finishes_first() {
    let mut rotation = rotation();
    let mut quests = Quests::new(1, true, 1);
    let mut clients = Vec::new();
    rotation.configure(true, native(1));
    for (index, eligible) in [(0, true), (1, false), (2, true)] {
        rotation.configure(true, native(index));
        add(&mut quests, &mut clients, 50, eligible);
        assert!(rotation.refresh(42, false, &quests, &mut clients, native, Some(index)).unwrap().is_none());
        assert_eq!(receive(&mut clients[index]), clear());
    }
    quest::set(quests.rec_mut(1), real::EVE, qs::COMPLETED);
    assert!(rotation.refresh(180, false, &quests, &mut clients, native, None).unwrap().is_none());
    assert!(clients.iter().all(|client| !client.queue.has_dispatch_head()));
}

#[test]
fn creator_can_load_second_and_late_join_replays_the_frozen_slot() {
    let mut rotation = rotation();
    rotation.configure(true, None);
    let mut quests = Quests::new(1, true, 1);
    let mut clients = Vec::new();
    add(&mut quests, &mut clients, 50, true);
    rotation.refresh(40, false, &quests, &mut clients, native, Some(0)).unwrap();
    assert_eq!(receive(&mut clients[0]), clear());
    rotation.configure(true, Some(ConnectionId(2)));
    add(&mut quests, &mut clients, 30, false);
    quest::set(quests.rec_mut(1), real::EVE, qs::FINISHED_PREVIOUS);
    let selection = rotation.refresh(41, false, &quests, &mut clients, native, Some(1)).unwrap().unwrap();
    assert_eq!(selection.level, 30);
    assert_eq!(selection.zone.unwrap().levels, [19, 2]);
    for client in &mut clients {
        assert_eq!(receive(client), active(32, 120));
    }
    clients[1].level = 31;
    add(&mut quests, &mut clients, 90, false);
    assert!(rotation.refresh(119, false, &quests, &mut clients, native, Some(2)).unwrap().is_none());
    assert_eq!(receive(&mut clients[2]), active(32, 120));
    let change = rotation.refresh(120, false, &quests, &mut clients, native, None).unwrap().unwrap();
    assert!(change.zone.is_none());
    for client in &mut clients {
        assert_eq!(receive(client), clear());
    }
    rotation.refresh(180, false, &quests, &mut clients, native, None).unwrap();
    for client in &mut clients {
        assert_eq!(receive(client), active(33, 300));
    }
}

#[test]
fn disconnect_waits_for_rotation_and_prefers_oldest_eligible_native_seat() {
    let mut rotation = rotation();
    let mut quests = Quests::new(1, true, 1);
    let mut clients = Vec::new();
    add(&mut quests, &mut clients, 30, true);
    rotation.refresh(0, false, &quests, &mut clients, native, Some(0)).unwrap();
    assert_eq!(receive(&mut clients[0]), active(32, 120));
    let remaining = |i| if i == 0 || i == 2 { None } else { native(i) };
    for (i, level, completed) in [(1, 25, false), (2, 70, true), (3, 40, true), (4, 60, true)] {
        add(&mut quests, &mut clients, level, completed);
        assert!(rotation.refresh(90, false, &quests, &mut clients, remaining, Some(i)).unwrap().is_none());
        if i != 2 {
            assert_eq!(receive(&mut clients[i]), active(32, 120));
        }
    }
    // Jump over a break without replaying expired slots.
    let change = rotation.refresh(181, false, &quests, &mut clients, remaining, None).unwrap().unwrap();
    assert_eq!(change.level, 40);
    for i in [1, 3, 4] {
        assert_eq!(receive(&mut clients[i]), active(42, 300));
    }
    for i in [0, 2] {
        assert!(!clients[i].queue.has_dispatch_head());
    }
    let last = |i| if i == 1 { native(i) } else { None };
    rotation.refresh(360, false, &quests, &mut clients, last, None).unwrap();
    assert_eq!(receive(&mut clients[1]), clear());
    quest::set(quests.rec_mut(1), real::EVE, qs::COMPLETED);
    assert!(rotation.refresh(361, false, &quests, &mut clients, last, None).unwrap().is_none());
    rotation.refresh(540, false, &quests, &mut clients, last, None).unwrap();
    assert_eq!(receive(&mut clients[1]), active(27, 660));
}

#[test]
fn successor_uses_login_order_when_guests_upload_in_reverse() {
    let mut rotation = rotation();
    let mut quests = Quests::new(1, true, 1);
    let mut clients = Vec::new();
    rotation.configure(true, native(0));
    // Guest 2 is ineligible. Socket 3 logs in after socket 4 but uploads first.
    for (registration, level, completed) in [(1, 30, true), (2, 25, false), (4, 60, true), (3, 40, true)] {
        let index = clients.len();
        add(&mut quests, &mut clients, level, completed);
        clients[index].registration = registration;
        rotation.refresh(42, false, &quests, &mut clients, native, Some(index)).unwrap();
        assert_eq!(receive(&mut clients[index]), active(32, 120));
    }

    let guests = |i| native(i).filter(|_| i != 0);
    assert!(rotation.refresh(119, false, &quests, &mut clients, guests, None).unwrap().is_none());
    rotation.refresh(120, false, &quests, &mut clients, guests, None).unwrap();
    for guest in &mut clients[1..] {
        assert_eq!(receive(guest), clear());
    }
    let change = rotation.refresh(180, false, &quests, &mut clients, guests, None).unwrap().unwrap();
    assert_eq!(change.level, 40);
    for guest in &mut clients[1..] {
        assert_eq!(receive(guest), active(42, 300));
    }

    // An earlier guest becoming eligible cannot displace the current reference.
    quest::set(quests.rec_mut(1), real::EVE, qs::COMPLETED);
    clients[3].level = 41;
    let change = rotation.refresh(360, false, &quests, &mut clients, guests, None).unwrap().unwrap();
    assert_eq!(change.level, 41);
    for guest in &mut clients[1..] {
        assert_eq!(receive(guest), active(43, 480));
    }
    assert!(!clients[0].queue.has_dispatch_head());
}

#[test]
fn no_classic_rotation_and_missing_loose_calendar_disables_native_zones() {
    for (kind, expansion) in [(DataKind::Legacy, true), (DataKind::D2r, true), (DataKind::D2rNative, false)] {
        assert!(Rotation::new(&DataRoot::new(kind, "."), expansion, Some(calendar())).unwrap().is_none());
    }
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::native_d2r(dir.path());
    std::fs::create_dir_all(root.dir.join("data/global")).unwrap();
    std::fs::write(root.dir.join("data/global/dataversionbuild.txt"), b"95032").unwrap();
    let mut source = root.open(true).unwrap();
    let calendar = load(&root, &mut source).unwrap();
    assert!(calendar.is_none());
    let mut rotation = Rotation::new(&root, true, calendar).unwrap().unwrap();
    let mut quests = Quests::new(1, true, 1);
    let mut clients = Vec::new();
    add(&mut quests, &mut clients, 30, true);
    rotation.refresh(0, false, &quests, &mut clients, native, Some(0)).unwrap();
    assert_eq!(receive(&mut clients[0]), clear());
    std::fs::write(root.dir.join(".build.info"), b"").unwrap();
    let error = load(&root, &mut source).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(error.to_string().contains("desecratedzones.json"));
}

#[test]
fn event_refuses_wide_ids_levels_and_oversized_groups() {
    let mut zone = calendar().active(0, "rotw", 1, false).unwrap();
    for (levels, max) in [(vec![65536], 70), (vec![2], 256), (vec![2; 129], 70)] {
        zone.levels = levels;
        zone.rules.max = max;
        assert!(Selection { zone: Some(zone.clone()), level: 254 }.encode().is_err());
    }
}
