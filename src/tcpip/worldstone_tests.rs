//! The portal callback runs in the host frame. Observe the two compressed streams separately.

use super::*;
use crate::quest::{ObjectOperate, Request, a5q6, int, qs, real};
use d2_gs::{
    d2gs::{GameLogon, Session as Client},
    d2gs_messages::ClientMessage,
    movement::ServerMotion,
    open_game::{ReturnAssembler, return_parts},
};
use d2_save::{
    save_header::{SAVED_ACT_BANK_OFFSET, SaveHeader, checksum},
    save_sections::{CharStat, read_quests},
};
use std::{sync::atomic::AtomicBool, time::Duration};

struct Portal(AtomicBool);

impl SessionEvents for Portal {
    fn stage_frame(&self, world: &mut LiveWorld) {
        if self.0.swap(false, Ordering::AcqRel) {
            world.with_quest_fixture(|q| {
                // Both players loaded in Harrogath. Supply only the post-kill state and
                // the open portal, leaving travel, save requests and egress to the host.
                let actor = q.player_by_client(0).unwrap();
                let other = q.player_by_client(1).unwrap();
                q.qset(actor, real::EVE, qs::COMPLETED);
                q.qset(actor, real::EVE, qs::JUST_COMPLETED);
                q.request(Request::SetClientStatus { client: 0, status: 5 });
                q.qset(other, real::EVE, qs::STEP6);
                q.qset(other, real::EVE, qs::CANNOT_COMPLETE);
                let index = q.find(int::EVE).unwrap();
                q.list[index].sp.a5q6.last_portal_mode = 2;
                a5q6::tyrael_portal_to_end(q, &ObjectOperate { player: actor, ..Default::default() });
            });
        }
    }
}

/// Consume the next relevant message in stream order. In particular a cinematic or
/// termination in the middle of a download must fail it, even if later parts arrive.
fn next(client: &mut Client) -> ServerMessage {
    let mut frame = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for a host message");
        client.next_world_frame(&mut frame).unwrap().expect("early EOF");
        let message = ServerMessage::decode(&frame).unwrap();
        if matches!(message, ServerMessage::LoadComplete(_) | ServerMessage::SavePart(_)
            | ServerMessage::Cinematic(_) | ServerMessage::Motion(ServerMotion::Terminated)
            | ServerMessage::SystemError(_))
        {
            return message;
        }
    }
}

fn join(address: SocketAddr, tables: &PreparedCharacterTables, name: &str) -> Client {
    let stat = |id, value| CharStat { id, param: 0, value };
    let stats = [stat(6, 50 << 8), stat(7, 50 << 8), stat(12, 1)];
    let mut save = tables.empty_save_with_stats(name, 0, true, &stats).unwrap();
    save[SAVED_ACT_BANK_OFFSET] = 0x84;
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
    let logon = GameLogon {
        game_hash: 0,
        game_token: OPEN_GAME_ID,
        character_class: 0,
        locale: 0,
        character_name: name,
    };
    let mut client = Client::connect_open(address, &logon, &save, Duration::from_secs(120)).unwrap();
    assert!(matches!(next(&mut client), ServerMessage::LoadComplete(_)));
    client.set_read_timeout(Duration::from_secs(10)).unwrap();
    client
}

fn download(client: &mut Client) -> Vec<u8> {
    let mut assembler = ReturnAssembler::new();
    let mut parts = Vec::new();
    loop {
        let message = next(client);
        let ServerMessage::SavePart(part) = message else {
            panic!("expected a save part, got {message:?}");
        };
        let complete = assembler.push(&part).unwrap();
        parts.push(part);
        if let Some(bytes) = complete {
            assert_eq!(parts, return_parts(&bytes), "save chunk boundaries, sizes and first flags");
            return bytes;
        }
    }
}

fn check(tables: &PreparedCharacterTables, bytes: &[u8], name: &str, title: u8, raw: u16, loaded: u16) {
    let header = SaveHeader::parse(bytes).expect("complete save with valid length and checksum");
    assert_eq!(header.name, name.as_bytes());
    assert_eq!(header.saved_acts[0] & 0x7f, 4);
    assert_eq!(header.progression, title);
    let eve = usize::from(real::EVE);
    assert_eq!(read_quests(bytes).unwrap().map(|bank| bank[eve]), [raw, 0, 0]);

    let spec = UploadGameSpec {
        char_name: name, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false,
    };
    let mut admission = CharacterAdmission::from_network_save(bytes, &spec, tables).unwrap().unwrap();
    let id = NonZeroU32::new(1).unwrap();
    assert!(!matches!(admission.load_for_peer(id).unwrap(), ApplicationLoad::Refused(_)));
    assert_eq!(admission.live_player(id).unwrap().loaded_quest_record()[eve], loaded);
}

fn leave(client: &mut Client) -> Vec<u8> {
    client.send_message(&ClientMessage::EndGame(c2s::EndGame {})).unwrap();
    let save = download(client);
    assert!(matches!(next(client), ServerMessage::Motion(ServerMotion::Terminated)));
    save
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn worldstone_downloads_precede_cinematic_and_leave_saves_step10() {
    let root = DataRoot::legacy(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let data = Arc::new(Preloaded::load(&root).unwrap());
    let loading = Loading::loaded(data.clone());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let session = Session {
        seats: 2,
        game_seed: Some(3),
        hosted: Some(HostedGame {
            name: b"Worldstone".to_vec(), difficulty: 0, expansion: true, hardcore: false,
            edition: 3, terror_zones: true, terror_creator: None,
        }),
    };
    let portal = Portal(AtomicBool::new(false));
    let stop = StopHandle::until_owner_panics();
    thread::scope(|scope| {
        let host = scope.spawn(|| {
            serve_session(&loading, listener, session, &stop, &|_| Ok(()), None, &portal, None)
        });
        let mut actor = join(address, data.tables.classic(), "Hero");
        let mut other = join(address, data.tables.classic(), "Ally");
        portal.0.store(true, Ordering::Release);

        let hero = download(&mut actor);
        let ally = download(&mut other);
        assert!(matches!(next(&mut actor), ServerMessage::Cinematic(s2c::Cinematic { cinematic: 7 })));
        let departed = leave(&mut actor);
        // The survivor gets a checkpoint after the actor leaves. Any stray cinematic
        // on this connection would precede or interrupt one of these downloads.
        let checkpoint = download(&mut other);
        let last = leave(&mut other);
        assert_eq!(host.join().unwrap().unwrap(), SessionEnd::LastPlayerLeft);

        check(data.tables.classic(), &hero, "Hero", 5, 0x2001, 0x0001);
        check(data.tables.classic(), &departed, "Hero", 5, 0x2401, 0x0401);
        for bytes in [ally, checkpoint, last] {
            check(data.tables.classic(), &bytes, "Ally", 0, 0x4040, 0x0040);
        }
    });
}
