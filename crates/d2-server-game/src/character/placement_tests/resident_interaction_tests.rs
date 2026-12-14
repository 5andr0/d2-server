use super::*;

const RESIDENT_GUID: u32 = 0x1122_3344;
const PRIMARY: Peer = Peer {
    identity: PRIMARY_CHARACTER,
    connection: ConnectionId(41),
};
const SIBLING: Peer = Peer {
    identity: SECONDARY_CHARACTER,
    connection: ConnectionId(42),
};
const REPLACEMENT: Peer = Peer {
    connection: ConnectionId(43),
    ..PRIMARY
};
const READY: &[Peer] = &[PRIMARY, SIBLING];

const ASSIGN: [u8; 14] = [
    0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 128, 14, 1,
];
const REMOVE: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];
const STATE_ON: [u8; 7] = [0xa7, 1, 0x44, 0x33, 0x22, 0x11, 42];
const PROMPT: [u8; 6] = [0x8a, 1, 0x44, 0x33, 0x22, 0x11];

#[test]
fn prepared_pair_resident_interaction_uses_accepted_frame_and_spare_owner_budget() {
    let dir = authored_partition_archives([4, 1]);
    let paths = ["primary.d2s", "secondary.d2s"].map(|name| dir.path().join(name));
    fs::write(&paths[0], save()).unwrap();
    fs::write(&paths[1], saved_character(PEER_NAME)).unwrap();

    let mut feature_off_egress = None;
    for (radius, due_budget) in [
        (None, MAX_PAIRED_FRAME_REPLIES),
        (Some(1), MAX_PAIRED_FRAME_REPLIES),
        (Some(u16::MAX), MAX_PAIRED_FRAME_REPLIES),
        (Some(1), 2),
    ] {
        let mut app = resident_pair(dir.path(), [&paths[0], &paths[1]], radius);
        let one =
            |peer| -> Vec<ConnectionId> { if radius.is_some() { vec![peer] } else { vec![] } };
        let request = |peer| interaction(peer, true, 1, RESIDENT_GUID);

        // A written-ready stamp still cannot authorize the first publication.
        accept(&mut app, 10, READY, &[request(PRIMARY), request(SIBLING)]);
        let output = observe(&mut app, 10, READY, MAX_PAIRED_FRAME_REPLIES);
        assert!(output.contains(&(PRIMARY.connection, ASSIGN.to_vec())));
        assert!(output.contains(&(SIBLING.connection, ASSIGN.to_vec())));
        assert!(npc_recipients(&output).is_empty());

        // The reader's pre-04 stamp is decisive even when the owner is now ready
        // and the observation pass previously published the resident to it.
        accept(
            &mut app,
            11,
            READY,
            &[interaction(PRIMARY, false, 1, RESIDENT_GUID)],
        );
        assert!(npc_recipients(&observe(&mut app, 11, READY, MAX_PAIRED_FRAME_REPLIES)).is_empty());
        accept(
            &mut app,
            12,
            READY,
            &[
                interaction(PRIMARY, true, 0x0001_0001, RESIDENT_GUID),
                interaction(PRIMARY, true, 1, RESIDENT_GUID ^ 0x0100_0000),
            ],
        );
        assert!(npc_recipients(&observe(&mut app, 12, READY, MAX_PAIRED_FRAME_REPLIES)).is_empty());

        // The in-view owner walks from distance one to two, then back. Both
        // requests are staged before the move, as in the paired host.
        for (frame, x, expected) in [
            (
                13,
                90,
                if radius == Some(u16::MAX) {
                    one(PRIMARY.connection)
                } else {
                    vec![]
                },
            ),
            (14, 89, one(PRIMARY.connection)),
        ] {
            accept(&mut app, frame, READY, &[request(PRIMARY)]);
            step_owner(&mut app, PRIMARY, frame, x);
            let output = observe(&mut app, frame, READY, MAX_PAIRED_FRAME_REPLIES);
            assert_eq!(
                npc_recipients(&output),
                expected,
                "radius={radius:?}, frame={frame}"
            );
        }

        // At the large radius the sibling is still close enough when leaving
        // view. Its publication is withdrawn, then reassigned on reentry.
        for (frame, x, packet) in [(15, 95, REMOVE.as_slice()), (16, 94, ASSIGN.as_slice())] {
            accept(&mut app, frame, READY, &[request(SIBLING)]);
            step_owner(&mut app, SIBLING, frame, x);
            let output = observe(&mut app, frame, READY, MAX_PAIRED_FRAME_REPLIES);
            assert!(output.contains(&(SIBLING.connection, packet.to_vec())));
            assert!(npc_recipients(&output).is_empty());
        }

        // Co-due established egress uses the first two primary slots. A
        // retransmission in the same frame can earn at most one spare reply.
        accept(
            &mut app,
            17,
            READY,
            &[request(PRIMARY), request(PRIMARY), request(SIBLING)],
        );
        let output = observe(&mut app, 17, READY, due_budget);
        let resident_egress = output
            .iter()
            .filter(|(_, wire)| matches!(wire[0], 0xa7 | 0x8a))
            .cloned()
            .collect::<Vec<_>>();
        let established = output
            .iter()
            .filter(|(_, wire)| wire[0] != 0x27)
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            resident_egress,
            [
                (PRIMARY.connection, STATE_ON.to_vec()),
                (PRIMARY.connection, PROMPT.to_vec()),
                (SIBLING.connection, STATE_ON.to_vec()),
            ]
        );
        if let Some(baseline) = &feature_off_egress {
            assert_eq!(&established, baseline);
        } else {
            feature_off_egress = Some(established.clone());
        }
        assert_eq!(&output[..established.len()], established.as_slice());
        let mut expected = if due_budget == 2 {
            vec![]
        } else {
            one(PRIMARY.connection)
        };
        if radius == Some(u16::MAX) {
            expected.push(SIBLING.connection);
        }
        assert_eq!(npc_recipients(&output), expected);
        assert!(npc_recipients(&observe(&mut app, 17, READY, MAX_PAIRED_FRAME_REPLIES)).is_empty());

        accept(&mut app, 18, READY, &[]);
        assert!(npc_recipients(&observe(&mut app, 18, READY, MAX_PAIRED_FRAME_REPLIES)).is_empty());
        accept(&mut app, 19, READY, &[request(PRIMARY)]);
        assert_eq!(
            npc_recipients(&observe(&mut app, 19, READY, MAX_PAIRED_FRAME_REPLIES)),
            one(PRIMARY.connection)
        );

        // Retiring a staged requester cannot transfer its request to the
        // replacement connection, even when the sibling keeps the lease live.
        accept(&mut app, 20, READY, &[request(PRIMARY)]);
        app.save(PRIMARY).unwrap();
        app.fixed_peer_unlinked(PRIMARY);
        admit(&mut app, REPLACEMENT);
        let ready = &[REPLACEMENT, SIBLING];
        let output = observe(&mut app, 20, ready, MAX_PAIRED_FRAME_REPLIES);
        assert_eq!(
            output
                .iter()
                .filter(|(to, wire)| *to == REPLACEMENT.connection && wire[0] == 0xac)
                .count(),
            1
        );
        assert!(npc_recipients(&output).is_empty());
        accept(
            &mut app,
            21,
            ready,
            &[request(REPLACEMENT), request(PRIMARY)],
        );
        assert_eq!(
            npc_recipients(&observe(&mut app, 21, ready, MAX_PAIRED_FRAME_REPLIES)),
            one(REPLACEMENT.connection)
        );
        accept(
            &mut app,
            22,
            ready,
            &[request(REPLACEMENT), request(SIBLING)],
        );
        let output = observe(&mut app, 22, ready, MAX_PAIRED_FRAME_REPLIES);
        assert!(output.contains(&(REPLACEMENT.connection, REMOVE.to_vec())));
        assert!(output.contains(&(SIBLING.connection, REMOVE.to_vec())));
        assert!(npc_recipients(&output).is_empty());
    }
}

fn resident_pair(data: &Path, saves: [&Path; 2], radius: Option<u16>) -> PairedCharacterAdmission {
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.crop = [0..4, 0..1];
    room.entry = [89, 117];
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let (_, mut app) = PairedCharacterAdmission::open_with_prepared_resident(
        saves,
        HASH,
        TOKEN,
        &mut archives,
        room,
        [94, 117],
        Some(&partition),
        PreparedResidentSpec {
            position: [88, 117],
            unit_id: NonZeroU32::new(RESIDENT_GUID).unwrap(),
            class_id: 0x1234,
            lifetime: NonZeroU64::new(12).unwrap(),
            timed_state: Some(PreparedResidentStateSpec {
                state: 42,
                activate_after: NonZeroU64::new(7).unwrap(),
                duration: NonZeroU64::new(8).unwrap(),
            }),
            state_stat: None,
            prompt: Some(PreparedResidentPromptSpec {
                after: NonZeroU64::new(7).unwrap(),
                radius: 1,
            }),
        },
    )
    .unwrap();
    if let Some(radius) = radius {
        app.configure_prepared_resident_interaction(radius).unwrap();
    }
    for &peer in READY {
        admit(&mut app, peer);
    }
    app
}

fn admit(app: &mut PairedCharacterAdmission, peer: Peer) {
    assert!(matches!(
        app.load(peer).unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.owner_ready_for_load_complete(peer));
}

fn interaction(peer: Peer, load_complete_written: bool, unit_type: u32, unit_id: u32) -> PeerInput {
    PeerInput::sent(peer, ClientMessage::Interact(c2s::Interact { unit_type, unit_id }), load_complete_written)
}

fn accept(app: &mut PairedCharacterAdmission, frame: u32, ready: &[Peer], inputs: &[PeerInput]) {
    app.frame_started(frame, &mut ready.iter().copied());
    assert!(app.advance(frame, inputs).unwrap().is_empty());
}

fn step_owner(app: &mut PairedCharacterAdmission, peer: Peer, frame: u32, x: u16) {
    let point = Position { x, y: 117 };
    assert!(
        app.admit_ready_owner_command(peer, frame, &walk_to([x, 117]))
            .is_ok()
    );
    app.advance_bound_ready_owner(peer, frame, &[ReadyOwnerWalk::Point(point)]);
    let seat = usize::from(peer == SIBLING);
    assert_eq!(paired_positions(app)[seat].unwrap().2, [x, 117]);
}

fn observe(
    app: &mut PairedCharacterAdmission,
    frame: u32,
    ready: &[Peer],
    primary_budget: usize,
) -> Vec<(ConnectionId, Vec<u8>)> {
    app.observe_ready_peers_with_budget(frame, &mut ready.iter().copied(), &|connection| {
        if connection == PRIMARY.connection {
            primary_budget
        } else {
            MAX_PAIRED_FRAME_REPLIES
        }
    })
    .into_iter()
    .map(|reply| (reply.to, reply.message.encode()))
    .collect()
}

fn npc_recipients(output: &[(ConnectionId, Vec<u8>)]) -> Vec<ConnectionId> {
    let mut expected = [0; 40];
    expected[..6].copy_from_slice(&[0x27, 1, 0x44, 0x33, 0x22, 0x11]);
    let mut recipients = Vec::new();
    for (to, wire) in output {
        assert_ne!(wire[0], 0x62);
        if wire[0] == 0x27 {
            assert_eq!(wire.as_slice(), expected);
            recipients.push(*to);
        }
    }
    recipients
}

#[test]
fn prepared_pair_resident_duplicate_advance_preserves_pending_interaction() {
    let dir = authored_partition_archives([4, 1]);
    let paths = ["primary.d2s", "secondary.d2s"].map(|name| dir.path().join(name));
    fs::write(&paths[0], save()).unwrap();
    fs::write(&paths[1], saved_character(PEER_NAME)).unwrap();
    let mut app = resident_pair(dir.path(), [&paths[0], &paths[1]], Some(1));

    accept(&mut app, 10, READY, &[]);
    let output = observe(&mut app, 10, READY, MAX_PAIRED_FRAME_REPLIES);
    assert!(output.contains(&(PRIMARY.connection, ASSIGN.to_vec())));

    let input = [interaction(PRIMARY, true, 1, RESIDENT_GUID)];
    accept(&mut app, 11, READY, &input);
    assert!(app.advance(11, &[]).unwrap().is_empty());
    assert_eq!(
        npc_recipients(&observe(&mut app, 11, READY, MAX_PAIRED_FRAME_REPLIES)),
        [PRIMARY.connection]
    );

    assert!(app.advance(11, &input).unwrap().is_empty());
    assert!(npc_recipients(&observe(&mut app, 11, READY, MAX_PAIRED_FRAME_REPLIES)).is_empty());
    accept(&mut app, 12, READY, &[]);
    assert!(npc_recipients(&observe(&mut app, 12, READY, MAX_PAIRED_FRAME_REPLIES)).is_empty());
}
