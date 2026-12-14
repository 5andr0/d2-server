use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

use d2_gs::{d2gs_compression::{CLIENT_INFLATE_LIMIT, Inbound}, d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c, s2c_frame_len}};

use super::{
    ADMISSION_PING, CharacterFixture, Host, assert_prepared_foreign_player,
    assert_prepared_pair_ready, authored_four_room_character_archives, leave_character,
    prepared_four_room_pair_command, ready_saved_character, send_join_act,
};

const ASSIGN: [u8; 14] = [
    0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 128, 14, 1,
];

#[test]
fn paired_prepared_executable_sends_co_due_resident_state_and_prompt_while_idle() {
    const DUE_AFTER: &str = "64";
    // Stat 172 has two unsigned value bits, followed by the nine-bit terminator.
    const STATE_ON: [u8; 11] = [0xa8, 1, 0x44, 0x33, 0x22, 0x11, 11, 42, 0xac, 0xfc, 0x0f];
    const PROMPT: [u8; 6] = [0x8a, 1, 0x44, 0x33, 0x22, 0x11];
    const STATE_OFF: [u8; 7] = [0xa9, 1, 0x44, 0x33, 0x22, 0x11, 42];

    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let near_save = directory.path().join("near.d2s");
    let far_save = directory.path().join("far.d2s");
    let near_character = CharacterFixture {
        name: "IdleStateNear",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let far_character = CharacterFixture {
        name: "IdleStateFar",
        ranks: &[(7, 6)],
        ..near_character
    };
    let near_bytes = near_character.realm_save(1);
    let far_bytes = far_character.realm_save(1);
    fs::write(&near_save, &near_bytes).unwrap();
    fs::write(&far_save, &far_bytes).unwrap();

    for huffman in [false, true] {
        let groups_per_dispatch = usize::from(huffman);
        let mut command =
            prepared_four_room_pair_command(data.path(), [&near_save, &far_save], huffman, 2, 94);
        command
            .args([
                "--prepared-encounter",
                "resident",
                "88",
                "117",
                "287454020",
                "4660",
                "4096",
            ])
            .args(["--prepared-resident-state", "42", DUE_AFTER, "16"])
            .args(["--prepared-resident-state-stat", "172", "0", "2"])
            .args(["--prepared-resident-prompt", DUE_AFTER, "1"]);
        let (host, address) = Host::spawn(command);
        let mut near = ready_saved_character(address, huffman, false, near_character);
        let mut far = ready_saved_character(address, huffman, false, far_character);

        // Room 18 sees the resident in room 17. Start the lease with the
        // out-of-range observer, then publish the same resident to the near peer.
        let setup_started = Instant::now();
        send_join_act(&mut far);
        assert_prepared_pair_ready(
            &mut far,
            far_character,
            2,
            [94, 117],
            &[17, 18, 19],
            huffman,
        );
        expect_packet(&mut far, "far resident assignment", ASSIGN);
        send_join_act(&mut near);
        assert_prepared_pair_ready(&mut near, near_character, 1, [89, 117], &[17, 18], huffman);
        assert_prepared_foreign_player(&mut near, far_character, 2, [94, 117]);
        expect_packet(&mut near, "near resident assignment", ASSIGN);
        assert_prepared_foreign_player(&mut far, near_character, 1, [89, 117]);
        assert!(
            setup_started.elapsed() < Duration::from_secs(2),
            "both resident assignments must be observed before the 64-frame activation window"
        );

        // No socket sends input from the near JoinAct through both clears.
        let near_groups = near.frames();
        let far_groups = far.frames();
        expect_packet(&mut near, "near state on", STATE_ON);
        assert_eq!(
            near.frames() - near_groups,
            groups_per_dispatch,
            "near state group"
        );
        expect_packet(&mut near, "near prompt", PROMPT);
        assert_eq!(
            near.frames() - near_groups,
            groups_per_dispatch,
            "near prompt shares state group"
        );
        expect_packet(&mut far, "far state on", STATE_ON);
        assert_eq!(
            far.frames() - far_groups,
            groups_per_dispatch,
            "far state group"
        );

        for (peer, recipient) in [(&mut near, "near"), (&mut far, "far")] {
            let before_clear = peer.frames();
            expect_packet(peer, recipient, STATE_OFF);
            assert_eq!(
                peer.frames() - before_clear,
                groups_per_dispatch,
                "{recipient} clear group"
            );
        }
        // The literal clear and the next Pong fence out a far prompt and any
        // duplicate state packets without waiting for silence.
        let mut pong = [0; 33];
        pong[0] = 0x8f;
        for (peer, recipient) in [(&mut near, "near"), (&mut far, "far")] {
            peer.write_all(&ADMISSION_PING).unwrap();
            expect_packet(peer, recipient, pong);
        }

        leave_character(&mut far);
        expect_packet(&mut near, "far player withdrawal", [0x0a, 0, 2, 0, 0, 0]);
        leave_character(&mut near);
        assert_eq!(near.dropped_frames(), 0, "near discarded Huffman frames");
        assert_eq!(far.dropped_frames(), 0, "far discarded Huffman frames");
        host.finish();
        assert_eq!(fs::read(&near_save).unwrap(), near_bytes);
        assert_eq!(fs::read(&far_save).unwrap(), far_bytes);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

#[test]
fn paired_prepared_executable_opens_authored_resident_for_requesting_owner_only() {
    const GUID: u32 = 0x1122_3344;
    let interact = ClientMessage::Interact(c2s::Interact {
        unit_type: 1,
        unit_id: GUID,
    })
    .encode();
    assert_eq!(interact, [0x13, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
    let init = ClientMessage::NpcInit(c2s::NpcInit {
        unit_type: 1,
        unit_id: GUID,
    })
    .encode();
    assert_eq!(init, [0x2f, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
    let cancel = ClientMessage::NpcCancel(c2s::NpcCancel {
        unit_type: 1,
        unit_id: GUID,
    })
    .encode();
    assert_eq!(cancel, [0x30, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);

    let mut npc_info = [0; 40];
    npc_info[..6].copy_from_slice(&[0x27, 1, 0x44, 0x33, 0x22, 0x11]);
    assert_eq!(
        ServerMessage::decode(&npc_info).unwrap(),
        ServerMessage::NpcInfo(s2c::NpcInfo {
            unit_type: 1,
            unit_id: GUID,
            count: 0,
            padding: 0,
            entries: vec![s2c::NpcMenuEntry::default(); 8],
        })
    );

    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let paths = ["owner.d2s", "sibling.d2s"].map(|name| directory.path().join(name));
    let owner = CharacterFixture {
        name: "NpcOpenOwner",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let sibling = CharacterFixture {
        name: "NpcOpenSibling",
        ranks: &[(7, 6)],
        ..owner
    };
    let saves = [owner.realm_save(1), sibling.realm_save(1)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }

    for (huffman, opt_in) in [(false, false), (false, true), (true, true)] {
        let mut command =
            prepared_four_room_pair_command(data.path(), [&paths[0], &paths[1]], huffman, 2, 94);
        command.args([
            "--prepared-encounter",
            "resident",
            "88",
            "117",
            "287454020",
            "4660",
            "18446744073709551615",
        ]);
        // The latch is in room 20, outside both seated views.
        command.args([
            "--prepared-latch",
            "101",
            "117",
            "287454021",
            "4660",
            "64",
            "2",
        ]);
        if opt_in {
            // Both seats know the resident and are in range. Only the requester gets a reply.
            command.args(["--prepared-resident-interaction", "65535"]);
        }
        let (host, address) = Host::spawn(command);
        let mut requester = ready_saved_character(address, huffman, false, owner);
        let mut other = ready_saved_character(address, huffman, false, sibling);

        send_join_act(&mut other);
        assert_prepared_pair_ready(&mut other, sibling, 2, [94, 117], &[17, 18, 19], huffman);
        expect_packet(&mut other, "sibling resident assignment", ASSIGN);
        send_join_act(&mut requester);
        assert_prepared_pair_ready(&mut requester, owner, 1, [89, 117], &[17, 18], huffman);
        assert_prepared_foreign_player(&mut requester, sibling, 2, [94, 117]);
        expect_packet(&mut requester, "requester resident assignment", ASSIGN);
        assert_prepared_foreign_player(&mut other, owner, 1, [89, 117]);

        requester.write_all(&interact).unwrap();
        if opt_in {
            expect_wire_group(&mut requester, "initial NPC info", npc_info);
        }
        fence_interaction(&mut requester, "initial requester fence");
        fence_interaction(&mut other, "initial sibling fence");

        if opt_in {
            for (follow_up, context) in [(&init, "0x2f"), (&cancel, "0x30")] {
                requester.write_all(follow_up).unwrap();
                fence_interaction(&mut requester, context);
                fence_interaction(&mut other, context);
            }
            requester.write_all(&interact).unwrap();
            expect_wire_group(&mut requester, "fresh NPC info", npc_info);
            fence_interaction(&mut requester, "fresh requester fence");
            fence_interaction(&mut other, "fresh sibling fence");
        }

        leave_character(&mut other);
        expect_packet(&mut requester, "sibling withdrawal", [0x0a, 0, 2, 0, 0, 0]);
        leave_character(&mut requester);
        assert_eq!(requester.dropped_frames(), 0);
        assert_eq!(other.dropped_frames(), 0);
        host.finish();
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), paths.len());
    }
}

fn fence_interaction(peer: &mut Inbound<TcpStream>, context: &str) {
    let mut pong = [0; 33];
    pong[0] = 0x8f;
    // The first Pong may precede observations from its own frame. Sending the
    // second Ping after reading that Pong puts the next fence behind those observations.
    for _ in 0..2 {
        peer.write_all(&ADMISSION_PING).unwrap();
        expect_wire_group(peer, context, pong);
    }
}

#[track_caller]
fn expect_wire_group<const N: usize>(
    peer: &mut Inbound<TcpStream>,
    context: &str,
    expected: [u8; N],
) {
    if !peer.is_compressed() {
        expect_packet(peer, context, expected);
        return;
    }
    let before = peer.frames();
    let mut inflated = [0; CLIENT_INFLATE_LIMIT];
    // One Inbound::read returns only the current block's inflated bytes. A
    // full-size buffer exposes any extra packet or tail in the same block.
    let actual = peer
        .read(&mut inflated)
        .unwrap_or_else(|error| panic!("{context} (Huffman): {error}"));
    assert_eq!(peer.frames() - before, 1, "{context} (Huffman block)");
    assert_eq!(s2c_frame_len(&inflated[..actual]), FrameLen::Complete(N));
    assert_eq!(&inflated[..actual], &expected, "{context} (Huffman)");
}

#[track_caller]
fn expect_packet<const N: usize>(peer: &mut Inbound<TcpStream>, context: &str, expected: [u8; N]) {
    let mut actual = [0; N];
    let huffman = peer.is_compressed();
    peer.read_exact(&mut actual)
        .unwrap_or_else(|error| panic!("{context} (Huffman={huffman}): {error}"));
    assert_eq!(
        s2c_frame_len(&actual),
        FrameLen::Complete(N),
        "{context} (Huffman={huffman})"
    );
    assert_eq!(actual, expected, "{context} (Huffman={huffman})");
}
