//! Idle client over TCP: the hosted act environment and a floor trap's object timers
//! produce frame-ordered output without any client command after JoinAct.
//!
//! At rate 4, cycle 3 starts this test at tick 670 with base 167. The eclipse moves
//! to cycle 4 on update 51 (tick 720). At tick 736 the base has drifted by more than
//! 16. Environment updates precede room creation, object timers and client output,
//! so clients in state 4 see 0x53 before any trap update in the same frame.
//!
//! The class 196 trap appears with 0x51. Its first proximity check runs 25 frames
//! after creation. The size-2 owner stands on the size-1 trap at distance zero, so
//! contact arms it with sound 13. The next check fires it (0x0E). It returns to
//! neutral 31 frames later (30 animation frames plus one), then rearms after 15
//! more frames. The counterattack deals no damage in town.

use d2_gs::skill_casts::CastPacket;

use super::*;

const CHARACTER: CharacterFixture = CharacterFixture {
    name: "IdleWorld",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};

const TRAP_CLASS: u16 = 196;
const TRAP_GUID: u32 = 7;

/// A synthetic objects.bin whose row 196 carries the installed floor trap fields.
fn trap_objects_bin() -> Vec<u8> {
    const RECORD: usize = 0x1c0;
    let rows = usize::from(TRAP_CLASS) + 1;
    let mut bin = vec![0; 4 + rows * RECORD];
    bin[..4].copy_from_slice(&(rows as u32).to_le_bytes());
    let record = &mut bin[4 + usize::from(TRAP_CLASS) * RECORD..][..RECORD];
    record[..6].copy_from_slice(b"a trap");
    record[0xD0..0xD4].copy_from_slice(&1u32.to_le_bytes()); // SizeX
    record[0xD4..0xD8].copy_from_slice(&1u32.to_le_bytes()); // SizeY
    for (index, count) in [1u32, 30, 1].into_iter().enumerate() {
        record[0xD8 + index * 4..][..4].copy_from_slice(&count.to_le_bytes()); // FrameCnt
    }
    record[0x13F..0x142].copy_from_slice(&[1, 1, 1]); // Mode
    record[0x173] = 1; // Restore
    record[0x1B1] = 24; // InitFn
    record[0x1B3] = 11; // OperateFn
    bin
}

fn trap_archives() -> tempfile::TempDir {
    let data = authored_room::authored_character_archives();
    let expansion = data.path().join("d2exp.mpq");
    fs::remove_file(&expansion).unwrap();
    authored_room::write_archive(
        expansion,
        &[(r"data\global\excel\objects.bin", &trap_objects_bin())],
    );
    data
}

fn command(data: &Path, save: &Path, object: [&str; 5]) -> Command {
    let mut command = Host::character_command(data, save, true, 1);
    command
        .args([
            "--prepared-room",
            "4",
            "0",
            "0",
            "1",
            "1",
            "19",
            "29",
            "99",
            "145",
            "128",
        ])
        .args([
            "--prepared-act",
            "2166572391",
            "4275878552",
            "3",
            "670",
            "1",
        ])
        .args(["--prepared-neighborhood", "single-room"])
        .arg("--prepared-object")
        .args(object);
    command
}

fn timer(index: i32, ticks: i32) -> ServerMessage {
    ServerMessage::ActTimer(s2c::ActTimer {
        index,
        ticks,
        eclipse: 1,
    })
}

fn trap_state(mode: u32) -> ServerMessage {
    ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: 2,
        unit_id: TRAP_GUID,
        message: 3,
        targetable: false,
        anim_mode: mode,
    })
}

fn trap_sound() -> ServerMessage {
    ServerMessage::PlaySound(s2c::PlaySound {
        unit_type: 2,
        unit_id: TRAP_GUID,
        sound: 13,
    })
}

#[test]
fn idle_owner_receives_frame_ordered_environment_and_floor_trap_output() {
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I, town 1.
        0x53, 3, 0, 0, 0, 0x9e, 2, 0, 0, 1, // Cycle 3, tick 670, eclipse on.
        0x07, 19, 0, 29, 0, 1, // Single complete room at tile (19, 29).
        0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1, // Owner at subtile (99, 145).
    ];
    let data = trap_archives();
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("IdleWorld.d2s");
    fs::write(&save, CHARACTER.realm_save(1)).unwrap();

    // The object must lie in the owner's prepared room.
    assert_host_startup_rejected(
        command(data.path(), &save, ["120", "145", "7", "196", "0"]),
        "outside the owner's prepared room",
    );

    let (host, address) = Host::spawn(command(data.path(), &save, ["99", "145", "7", "196", "0"]));
    let mut peer = ready_saved_character(address, true, false, CHARACTER);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_portal_flags(&mut peer, CHARACTER, 1, &[], 0);
    let mut placement = [0; PLACEMENT.len()];
    peer.read_exact(&mut placement).unwrap();
    assert_eq!(placement, PLACEMENT);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::LoadComplete(s2c::LoadComplete {})
    );

    // No command follows JoinAct. Each frame's output is one queue group, so the
    // transport frame count separates game frames.
    let mut groups: Vec<Vec<ServerMessage>> = Vec::new();
    let mut last_frame = peer.frames();
    while groups.iter().map(Vec::len).sum::<usize>() < 7 {
        let message = receive(&mut peer);
        if peer.frames() != last_frame {
            last_frame = peer.frames();
            groups.push(Vec::new());
        }
        groups
            .last_mut()
            .expect("first message opens a group")
            .push(message);
    }
    assert_eq!(
        groups,
        vec![
            // Created at the first frame after the load; released after LoadComplete.
            vec![ServerMessage::WorldObject(s2c::WorldObject {
                unit_type: 2,
                unit_id: TRAP_GUID,
                object: TRAP_CLASS,
                x: 99,
                y: 145,
                object_param: 0,
                interact_type: 0,
            })],
            // Creation + 25: the idle trap arms on contact.
            vec![trap_sound()],
            // Creation + 50: the environment's phase change and the armed trap firing
            // land in the same frame, the 0x53 first.
            vec![timer(4, 720), trap_state(1)],
            // Creation + 66: base drift above 16.
            vec![timer(4, 736)],
            // Creation + 81: back to Neutral.
            vec![trap_state(0)],
            // Creation + 96: armed again by the standing owner.
            vec![trap_sound()],
        ]
    );
    leave_character(&mut peer);
    host.finish();
}
