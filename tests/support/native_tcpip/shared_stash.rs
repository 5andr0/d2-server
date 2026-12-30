//! Paired native saves on an opt-in open game.

use super::*;
use d2_gs::{
    d2gs::{GameLogon, Session, WorldEvent},
    stash::{self, Action, Inbox, Request, Snapshot, Tab, Update},
    stash_commands::{StashCommand, UPDATEUI_OPENSTASH},
    ui_commands::ServerUiPacket,
    world_objects::OBJECT_STASH,
};
use d2_save::stash::Stash;

const PROFILE: d2r::Profile = d2r::Profile::new(95032, d2r::STASH_CAPABILITIES);
const DEPOSIT: Action = Action::Gold { tab: Tab::Shared(0), amount: 17 };

fn run_hosted(case: impl Fn(SocketAddr, &dyn SaveTables, d2r::Profile)) {
    assert_eq!(PROFILE.capabilities, 0x3df);
    for path in native_paths() {
        let (ordinary, native) = native_tables(&path);
        if ordinary.build != PROFILE.build {
            continue;
        }
        let (host, address) = Host::start(&path, &["--game-name", "Paired", "--shared-stash"]);
        case(address, native.save_tables(), ordinary);
        host.finished();
    }
}

struct Player<'a> {
    name: &'static str,
    tables: &'a dyn SaveTables,
    session: Session,
    inbox: Inbox,
    object: Option<u32>,
    loaded: bool,
}

impl<'a> Player<'a> {
    fn join(address: SocketAddr, tables: &'a dyn SaveTables, name: &'static str, gold: u32) -> Self {
        let logon = GameLogon {
            game_hash: 0, game_token: OPEN_GAME_ID, character_class: CLASS, locale: 0, character_name: name,
        };
        let save = character(tables, name, CLASS).encode_native(tables).unwrap();
        let mut stash = Stash::empty();
        stash.pages[0].gold = gold;
        let bytes = if gold == 0 { Vec::new() } else { stash.encode_native(tables).unwrap() };
        let session = Session::connect_open_stash_d2r(address, &logon, &save, &bytes, 0, LOAD_TIMEOUT, PROFILE).unwrap();
        assert_eq!(session.d2r_profile(), Some(PROFILE));
        let mut player = Self { name, tables, session, inbox: Inbox::new(0), object: None, loaded: false };
        player.snapshot(1, false, 123, gold);
        player.session.set_read_timeout(SOCKET_TIMEOUT).unwrap();
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while !player.loaded {
            assert!(Instant::now() < deadline, "{name}: missing load completion");
            assert!(player.read().is_some_and(|(_, update)| update.is_none()));
        }
        player
    }

    fn read(&mut self) -> Option<(WorldEvent, Option<Update>)> {
        let mut frame = Vec::new();
        let event = self.session.next_world_frame(&mut frame).unwrap()?;
        assert_ne!(frame[0], 0xb3, "{}: unpaired save part", self.name);
        match &event {
            WorldEvent::Object(assign) if assign.class == OBJECT_STASH => self.object = Some(assign.guid),
            WorldEvent::LoadComplete => self.loaded = true,
            _ => {}
        }
        let update = match frame[0] {
            stash::CHUNK | stash::CONTROL => self.inbox.push(&frame).unwrap(),
            _ => None,
        };
        Some((event, update))
    }

    fn update(&mut self, timeout: Duration) -> Update {
        let deadline = Instant::now() + timeout;
        loop {
            assert!(Instant::now() < deadline, "{}: missing stash update", self.name);
            if let (_, Some(update)) = self.read().expect("connection closed before stash update") {
                return update;
            }
        }
    }

    fn snapshot(&mut self, generation: u64, final_save: bool, carried: u64, gold: u32) {
        let timeout = if generation == 1 { LOAD_TIMEOUT } else { SOCKET_TIMEOUT };
        let Update::Snapshot(Snapshot { generation: actual, final_save: done, character, stash }) = self.update(timeout)
            else { panic!("{}: expected a paired save", self.name) };
        assert_eq!((actual, done), (generation, final_save));
        let save = D2rSave::parse_native(&character, self.tables).unwrap();
        assert_eq!(save.version(), 105);
        assert_eq!(save.name(), self.name);
        let stat = save.stats.stats.iter().find(|stat| stat.id == 14).unwrap();
        assert_eq!(stat.value, Some(carried));
        let mut expected = Stash::empty();
        expected.pages[0].gold = gold;
        assert_eq!(stash, expected.encode_native(self.tables).unwrap());
    }

    fn deposit(&mut self, nonce: u32, generation: u64, current: u64, accepted: bool) {
        self.session.send_shared_stash(&Request { nonce, generation, action: DEPOSIT }).unwrap();
        assert_eq!(self.update(SOCKET_TIMEOUT), Update::Result { nonce, generation: current, accepted });
    }

    fn leave(mut self, generation: u64, carried: u64, gold: u32) {
        self.session.send_message(&ClientMessage::EndGame(c2s::EndGame {})).unwrap();
        self.snapshot(generation, true, carried, gold);
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while self.read().is_some() {
            assert!(Instant::now() < deadline, "{}: still connected after final save", self.name);
        }
        assert_eq!(self.session.dropped_frames(), 0);
    }
}

#[test]
#[ignore = "requires D2R build 95032 in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn strict_profile_and_independent_guest_and_owner_saves() {
    run_hosted(|address, tables, ordinary| {
        let mut socket = Client::socket(address);
        let mut block = [0; d2r::PROFILE_LEN];
        socket.read_exact(&mut block).unwrap();
        assert_eq!(block, PROFILE.hello().unwrap());
        socket.write_all(&ordinary.select(&ordinary.hello().unwrap()).unwrap()).unwrap();
        socket.read_exact(&mut block).unwrap();
        assert_eq!(ordinary.accepted(&block).unwrap_err().kind(), io::ErrorKind::ConnectionRefused);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0, "ordinary profile received a greeting");

        let mut owner = Player::join(address, tables, NAME, 0);
        let mut guest = Player::join(address, tables, "Visitor", 41);
        guest.deposit(1, 1, 1, false); // No stash interaction.
        guest.leave(2, 123, 41);
        // The departing guest also checkpoints every survivor. That update
        // belongs to the owner and leaves the stream open for the final pair.
        owner.snapshot(2, false, 123, 0);
        owner.leave(3, 123, 0);
    });
}

#[test]
#[ignore = "requires D2R build 95032 in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn deposit_at_assigned_stash_and_reject_stale_generation() {
    run_hosted(|address, tables, _| {
        let mut owner = Player::join(address, tables, NAME, 0);
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while owner.object.is_none() {
            assert!(Instant::now() < deadline, "missing town stash assignment");
            assert!(owner.read().is_some_and(|(_, update)| update.is_none()));
        }
        // Let normal object interaction walk to the assigned stash and confirm arrival.
        owner.session.send_stash(&StashCommand::Open { object: owner.object.unwrap() }).unwrap();
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        loop {
            assert!(Instant::now() < deadline, "stash did not open");
            let (event, update) = owner.read().expect("connection closed approaching stash");
            assert!(update.is_none());
            if matches!(event, WorldEvent::Ui(ServerUiPacket::TradeUi(UPDATEUI_OPENSTASH))) {
                break;
            }
        }
        owner.deposit(1, 1, 1, true);
        owner.snapshot(2, false, 106, 17);
        owner.deposit(2, 1, 2, false);
        owner.leave(3, 106, 17);
    });
}
