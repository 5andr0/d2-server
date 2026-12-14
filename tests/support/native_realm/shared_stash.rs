//! Direct native realm admission with a server-owned character and account stash.

use super::*;
use d2_gs::{
    d2gs::{Session, WorldEvent},
    stash::{self, Action, Inbox, Request, Snapshot, Tab, Update},
    stash_commands::{StashCommand, UPDATEUI_OPENSTASH},
    ui_commands::ServerUiPacket,
    world_objects::OBJECT_STASH,
};
use d2_save::stash::Stash;

const PRIVATE: d2r::Profile = d2r::Profile::new(95032, d2r::STASH_CAPABILITIES);

fn stale_pair_saves(client: &FixtureStore, since: usize) -> usize {
    client
        .history_since(since)
        .into_iter()
        .filter(|cmd| {
            cmd.args.first().map(Vec::as_slice) == Some(b"D2PAIR.SAVE1") && cmd.nil_reply
        })
        .count()
}

struct Owner {
    session: Session,
    inbox: Inbox,
}

impl Owner {
    fn read(&mut self, deadline: Instant) -> Option<(WorldEvent, Option<Update>)> {
        assert!(Instant::now() < deadline, "timed out waiting for realm stash traffic");
        let mut frame = Vec::new();
        let event = self.session.next_world_frame(&mut frame).unwrap()?;
        assert_ne!(frame[0], 0xb3, "realm sent a character save");
        let update = match frame[0] {
            stash::CHUNK | stash::CONTROL => self.inbox.push(&frame).unwrap(),
            _ => None,
        };
        Some((event, update))
    }

    fn expect(&mut self, expected: Update) {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        loop {
            let (_, update) = self.read(deadline).expect("realm closed before update");
            if let Some(update) = update {
                assert_eq!(update, expected);
                return;
            }
        }
    }

    fn bank(address: SocketAddr, initial: &[u8]) -> Self {
        let logon = GameLogon {
            game_hash: 0, game_token: GAME, character_class: WARLOCK, locale: 0, character_name: NAME,
        };
        let session = Session::connect_realm_stash_d2r(address, &logon, HOST_STARTUP_TIMEOUT, PRIVATE).unwrap();
        assert_eq!(session.d2r_profile(), Some(PRIVATE));
        let mut owner = Self { session, inbox: Inbox::realm() };
        let deadline = Instant::now() + HOST_STARTUP_TIMEOUT;
        let (mut object, mut loaded, mut received) = (None, false, false);
        while object.is_none() || !loaded || !received {
            let (event, update) = owner.read(deadline).expect("realm closed during load");
            match event {
                WorldEvent::Object(assign) if assign.class == OBJECT_STASH => object = Some(assign.guid),
                WorldEvent::LoadComplete => loaded = true,
                _ => {}
            }
            if let Some(update) = update {
                assert_eq!(update, snapshot(1, false, initial));
                received = true;
            }
        }
        owner.session.set_read_timeout(SOCKET_TIMEOUT).unwrap();
        owner.session.send_stash(&StashCommand::Open { object: object.unwrap() }).unwrap();
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        loop {
            let (event, update) = owner.read(deadline).expect("realm closed approaching stash");
            assert!(update.is_none());
            if matches!(event, WorldEvent::Ui(ServerUiPacket::TradeUi(UPDATEUI_OPENSTASH))) {
                return owner;
            }
        }
    }

    fn withdraw(&mut self) {
        self.session.send_shared_stash(&Request {
            nonce: 1, generation: 1, action: Action::Gold { tab: Tab::Shared(0), amount: -11 },
        }).unwrap();
    }

    fn closed(mut self) {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while let Some((_, update)) = self.read(deadline) {
            assert!(update.is_none(), "unexpected realm update before EOF: {update:?}");
        }
        assert_eq!(self.session.dropped_frames(), 0);
    }
}

fn snapshot(generation: u64, final_save: bool, bytes: &[u8]) -> Update {
    Update::Snapshot(Snapshot { generation, final_save, character: Vec::new(), stash: bytes.to_vec() })
}

#[test]
#[ignore = "requires D2R build 95032 in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn withdraw_rejoin_and_refuse_stale_pair() {
    let mut ran = false;
    for path in fixture::native_paths() {
        let (ordinary, native) = fixture::native_tables(&path);
        if ordinary.build != PRIVATE.build {
            continue;
        }
        ran = true;
        let tables = native.save_tables();
        let initial = fixture::initialized_character(NAME, WARLOCK).encode_native(tables).unwrap();
        let mut stash = Stash::empty();
        stash.pages[0].gold = 37;
        let seeded = stash.encode_native(tables).unwrap();
        stash.pages[0].gold = 26;
        let withdrawn = stash.encode_native(tables).unwrap();

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u32 ^ std::process::id();
        let account = format!("bank{nonce:08x}");
        let character = format!("realmd:char:{account}:{NAME}");
        let cv = format!("realmd:charver:{account}/{NAME}");
        let shared = format!("realmd:stash:{account}:sc");
        let sv = format!("realmd:stashver:{account}:sc");
        let mut client = FixtureStore::start();
        let store = client.address();
        client.seed(&character, &initial);
        client.seed(&cv, b"7");
        client.seed(&shared, &seeded);
        client.seed(&sv, b"19");

        let start_owner = |client: &mut FixtureStore, seq, bytes: &[u8]| {
            let mark = client.history_len();
            let (host, address) = start_with_options(&path, store, client, &["--shared-stash"]);
            grant(client, seq, &account);
            (host, mark, Owner::bank(address, bytes))
        };
        let seq = nonce & 0xffff_fff0;
        let (mut host, mark, mut owner) = start_owner(&mut client, seq, &seeded);
        owner.withdraw();
        owner.expect(Update::Result { nonce: 1, generation: 1, accepted: true });
        owner.expect(snapshot(2, false, &withdrawn));
        // Success must wait for the store, even before the terminal checkpoint.
        assert_store_snapshot(&mut client, &shared, &withdrawn, &sv, Some(b"20"));
        assert_eq!(client.get(&cv).unwrap(), b"8");
        let check_character = |bytes: &[u8]| {
            let hero = D2rSave::parse_native(bytes, tables).unwrap();
            assert_eq!(hero.name(), NAME);
            assert_eq!(hero.stats.stats.iter().find(|s| s.id == 14).unwrap().value, Some(134));
            assert_eq!(hero.encode_native(tables).unwrap(), bytes);
        };
        check_character(&client.get(&character).unwrap());
        owner.session.send_message(&ClientMessage::EndGame(c2s::EndGame {})).unwrap();
        owner.expect(snapshot(3, true, &withdrawn));
        owner.closed();
        drop(host.child.stdin.take());
        host.finish();
        assert_eq!(stale_pair_saves(&client, mark), 0);

        let saved = client.get(&character).unwrap();
        check_character(&saved);
        let revision = client.get(&cv).unwrap();
        let stamp = client.get(&sv).unwrap();
        // Departure can commit a further character change, always with its stash.
        let number = |bytes: &[u8]| std::str::from_utf8(bytes).unwrap().parse::<u64>().unwrap();
        assert!(number(&revision) >= 8);
        assert_eq!(number(&stamp), number(&revision) + 12);
        assert_eq!(client.get(&shared).unwrap(), withdrawn);

        let (mut host, mark, mut owner) = start_owner(&mut client, seq + 2, &withdrawn);
        // Another writer advances only the account fence after admission.
        let newer = (number(&stamp) + 1).to_string();
        client.replace(&sv, newer.as_bytes());
        owner.withdraw();
        owner.closed();
        drop(host.child.stdin.take());
        host.finish();
        assert_eq!(stale_pair_saves(&client, mark), 1, "expected exactly one refused paired write");
        assert_store_snapshot(&mut client, &character, &saved, &cv, Some(&revision));
        assert_store_snapshot(&mut client, &shared, &withdrawn, &sv, Some(newer.as_bytes()));
    }
    assert!(ran, "no native D2R build 95032 supplied");
}
