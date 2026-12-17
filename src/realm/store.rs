use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    ops::Range,
    time::{Duration, Instant},
};

use super::wire::valid_identity;

mod pair;
mod soj;
#[cfg(test)]
#[allow(dead_code)]
pub(super) mod test_store;
pub(super) use pair::{LoadedStash, PairSaveOutcome};
pub(super) use soj::{SojCursor, SojSale, SojScope};

/// Connecting and handing a request to the socket.
const TIMEOUT: Duration = Duration::from_secs(2);
/// Waiting for the replies of a request already written. Abandoning a written exchange drops
/// the connection after the store may have run it: a popped request or pushed event is then lost
/// or repeated, and the error ends the game. A host under load sees multi-second stalls in a
/// forwarded loopback port, so the wait is bounded by the realm's liveness horizon instead, the
/// heartbeat record's 90 s expiry, after which the realm no longer offers this server.
const REPLY_HORIZON: Duration = Duration::from_secs(90);
const MAX_REPLY_LINE: usize = 128;
const MAX_REALM_PACKET: usize = 1024;
const HEARTBEAT_LENGTH: std::ops::RangeInclusive<usize> = 15..=111;
const CHARACTER_LENGTH: &Range<usize> = &(0x30..0x4000);
const NATIVE_CHARACTER_LENGTH: &Range<usize> =
    &(CHARACTER_LENGTH.start..d2_gs::open_game::D2R_UPLOAD_LIMIT as usize);
const EVENT_LIST: &[u8] = b"realmd:gsev";

// Keep revisions as strings across the script to preserve every signed 64-bit integer.
// Validate set types before the first write because a script error does not roll back.
// The exact script body is matched by d2-gateway's native store dispatch.
const SAVE_CHARACTER: &[u8] = br#"
local revision = redis.call('GET', KEYS[2]) or '0'
if revision ~= ARGV[1] or redis.call('GET', KEYS[1]) ~= ARGV[5] then
    return false
end
for index = 3, 4 do
    local kind = redis.call('TYPE', KEYS[index]).ok
    if kind ~= 'none' and kind ~= 'set' then
        return redis.error_reply('invalid character save index type')
    end
end
if redis.acl_check_cmd and not (
    redis.acl_check_cmd('INCR', KEYS[2]) and
    redis.acl_check_cmd('SET', KEYS[1], ARGV[4]) and
    redis.acl_check_cmd('SADD', KEYS[3], ARGV[2]) and
    redis.acl_check_cmd('SADD', KEYS[4], ARGV[3])
) then
    return redis.error_reply('insufficient character save permissions')
end
redis.call('INCR', KEYS[2])
redis.call('SET', KEYS[1], ARGV[4])
redis.call('SADD', KEYS[3], ARGV[2])
redis.call('SADD', KEYS[4], ARGV[3])
return redis.call('GET', KEYS[2])
"#;

pub(super) struct LoadedCharacter {
    pub(super) version: u64,
    pub(super) bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SaveOutcome {
    Stored(u64),
    Stale,
}

pub(super) struct Store {
    address: SocketAddr,
    character_length: &'static Range<usize>,
    connection: Option<BufReader<Connection>>,
    #[cfg(test)]
    soj_test_namespace: Option<String>,
}

impl Store {
    pub(super) fn new(address: SocketAddr) -> Self {
        Self {
            address,
            character_length: CHARACTER_LENGTH,
            connection: None,
            #[cfg(test)]
            soj_test_namespace: None,
        }
    }

    /// Only the native listener accepts larger save images. Admission checks their contents.
    pub(super) fn new_native(address: SocketAddr) -> Self {
        Self {
            character_length: NATIVE_CHARACTER_LENGTH,
            ..Self::new(address)
        }
    }

    pub(super) fn put_heartbeat(&mut self, gsid: u32, payload: &[u8]) -> io::Result<()> {
        if !HEARTBEAT_LENGTH.contains(&payload.len()) {
            return Err(invalid_input("invalid realm heartbeat length"));
        }
        let key = hex_key("realmd:gs:", gsid);
        let member = format!("{gsid:x}");
        // One round trip: the realm's exit and admission paths wait on these replies.
        self.pipeline(
            &[
                &[b"SET", key.as_bytes(), payload, b"PX", b"90000"],
                &[b"SADD", b"realmd:gs", member.as_bytes()],
            ],
            |reader| {
                let stored = read_ok(reader);
                let indexed = read_flag(reader);
                stored.and(indexed)
            },
        )
    }

    pub(super) fn pop_request(&mut self, gsid: u32) -> io::Result<Option<Vec<u8>>> {
        let key = hex_key("realmd:gsq:", gsid);
        match self.command(&[b"LPOP", key.as_bytes()], |reader| {
            read_bulk(reader, MAX_REALM_PACKET)
        })? {
            BulkReply::Bytes(bytes) => Ok(Some(bytes)),
            BulkReply::Nil => Ok(None),
            BulkReply::Oversized => {
                // The store already popped the item. Drop the socket and skip its unread body.
                self.connection = None;
                Ok(None)
            }
        }
    }

    pub(super) fn put_reply(&mut self, seq: u32, packet: &[u8]) -> io::Result<()> {
        check_packet_length(packet)?;
        let key = hex_key("realmd:gsreply:", seq);
        self.command(&[b"SET", key.as_bytes(), packet, b"PX", b"30000"], read_ok)
    }

    /// Persist the server-verified `bnet-crypt-vm` entitlement bitmask for `account` so the
    /// realm gateway can enforce `ROTW_DLC` on character creation, upgrades, and game entry.
    pub(super) fn put_account_entitlements(
        &mut self,
        account: &[u8],
        entitlements: u32,
    ) -> io::Result<()> {
        if !valid_identity(account, b"a") {
            return Err(invalid_input("invalid realm account name"));
        }
        let mut key = Vec::with_capacity(b"realmd:entitlements:".len() + account.len());
        key.extend_from_slice(b"realmd:entitlements:");
        key.extend(account.iter().map(u8::to_ascii_lowercase));
        let value = entitlements.to_string();
        self.command(&[b"SET", &key, value.as_bytes()], read_ok)
    }

    pub(super) fn load_character(
        &mut self,
        account: &[u8],
        character: &[u8],
    ) -> io::Result<Option<LoadedCharacter>> {
        let [version, bytes] = character_keys(account, character)?;
        let length = self.character_length;
        // One command observes both keys together relative to a fenced store update.
        match self.command(&[b"MGET", &version, &bytes], |reader| {
            read_character(reader, length)
        })? {
            CharacterReply::Found(character) => Ok(Some(character)),
            CharacterReply::Unusable => Ok(None),
            CharacterReply::Oversized => {
                // The body is still on this connection. The refusal uses a fresh one.
                self.connection = None;
                Ok(None)
            }
        }
    }

    pub(super) fn save_character(
        &mut self,
        account: &[u8],
        character: &[u8],
        expected_revision: u64,
        original: &[u8],
        snapshot: &[u8],
    ) -> io::Result<SaveOutcome> {
        let request =
            self.save_request(account, character, expected_revision, original, snapshot)?;
        self.command(&request.args(), |reader| {
            read_save_outcome(reader, request.next_revision)
        })
    }

    /// Appends the events in order with one `RPUSH`, then trims and refreshes the list, all in
    /// one round trip.
    pub(super) fn push_events(&mut self, packets: &[&[u8]]) -> io::Result<()> {
        if packets.is_empty() {
            return Ok(());
        }
        for packet in packets {
            check_packet_length(packet)?;
        }
        let mut push: Vec<&[u8]> = vec![b"RPUSH", EVENT_LIST];
        push.extend_from_slice(packets);
        self.pipeline(
            &[
                &push,
                &[b"LTRIM", EVENT_LIST, b"-4096", b"-1"],
                &[b"EXPIRE", EVENT_LIST, b"3600"],
            ],
            |reader| {
                let pushed = read_count(reader).and_then(|count| {
                    if count < packets.len() as u64 {
                        return Err(invalid_response());
                    }
                    Ok(())
                });
                let trimmed = read_ok(reader);
                let expired = read_flag(reader);
                pushed.and(trimmed).and(expired)
            },
        )
    }

    /// [`Store::push_events`] and [`Store::put_heartbeat`] in one round trip, in that order.
    pub(super) fn push_events_and_heartbeat(
        &mut self,
        packets: &[&[u8]],
        gsid: u32,
        payload: &[u8],
    ) -> io::Result<()> {
        if packets.is_empty() {
            return self.put_heartbeat(gsid, payload);
        }
        if !HEARTBEAT_LENGTH.contains(&payload.len()) {
            return Err(invalid_input("invalid realm heartbeat length"));
        }
        for packet in packets {
            check_packet_length(packet)?;
        }
        let key = hex_key("realmd:gs:", gsid);
        let member = format!("{gsid:x}");
        let mut push: Vec<&[u8]> = vec![b"RPUSH", EVENT_LIST];
        push.extend_from_slice(packets);
        self.pipeline(
            &[
                &push,
                &[b"LTRIM", EVENT_LIST, b"-4096", b"-1"],
                &[b"EXPIRE", EVENT_LIST, b"3600"],
                &[b"SET", key.as_bytes(), payload, b"PX", b"90000"],
                &[b"SADD", b"realmd:gs", member.as_bytes()],
            ],
            |reader| {
                let pushed = read_count(reader).and_then(|count| {
                    if count < packets.len() as u64 {
                        return Err(invalid_response());
                    }
                    Ok(())
                });
                let trimmed = read_ok(reader);
                let expired = read_flag(reader);
                let stored = read_ok(reader);
                let indexed = read_flag(reader);
                pushed.and(trimmed).and(expired).and(stored).and(indexed)
            },
        )
    }

    pub(super) fn command<T>(
        &mut self,
        args: &[&[u8]],
        decode: impl FnOnce(&mut dyn BufRead) -> io::Result<T>,
    ) -> io::Result<T> {
        self.pipeline(&[args], decode)
    }

    /// Sends the commands in one write and decodes all of their replies, in order.
    fn pipeline<T>(
        &mut self,
        commands: &[&[&[u8]]],
        decode: impl FnOnce(&mut dyn BufRead) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut connection = match self.connection.take() {
            Some(connection) => connection,
            None => BufReader::new(Connection::connect(self.address)?),
        };
        connection.get_mut().deadline = Instant::now() + TIMEOUT;
        let request: Vec<u8> = commands.iter().flat_map(|args| encode(args)).collect();
        let result = connection.get_mut().write_all(&request).and_then(|()| {
            connection.get_mut().deadline = Instant::now() + REPLY_HORIZON;
            decode(&mut connection)
        });
        if result.is_ok() {
            self.connection = Some(connection);
        }
        result
    }
}

struct Connection {
    stream: TcpStream,
    deadline: Instant,
}

impl Connection {
    fn connect(address: SocketAddr) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            deadline: Instant::now() + TIMEOUT,
        })
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "realm store exchange timed out"))
    }
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(bytes)
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn encode(args: &[&[u8]]) -> Vec<u8> {
    let mut bytes = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        bytes.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
        bytes.extend_from_slice(arg);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes
}

fn hex_key(prefix: &str, id: u32) -> String {
    format!("{prefix}{id:x}")
}

fn character_keys(account: &[u8], character: &[u8]) -> io::Result<[Vec<u8>; 2]> {
    if !valid_identity(account, character) {
        return Err(invalid_input("invalid realm character identity"));
    }
    Ok([
        [b"realmd:charver:".as_slice(), account, b"/", character].concat(),
        [b"realmd:char:".as_slice(), account, b":", character].concat(),
    ])
}

struct CharacterSaveRequest<'a> {
    revision_key: Vec<u8>,
    blob_key: Vec<u8>,
    character_index: Vec<u8>,
    dirty_member: Vec<u8>,
    character: &'a [u8],
    revision: String,
    next_revision: u64,
    original: &'a [u8],
    snapshot: &'a [u8],
}

impl Store {
    fn save_request<'a>(
        &self,
        account: &[u8],
        character: &'a [u8],
        expected_revision: u64,
        original: &'a [u8],
        snapshot: &'a [u8],
    ) -> io::Result<CharacterSaveRequest<'a>> {
        let next_revision = expected_revision
            .checked_add(1)
            .filter(|&revision| revision <= i64::MAX as u64)
            .ok_or_else(|| invalid_input("realm character save revision is exhausted"))?;
        if !self.character_length.contains(&original.len())
            || !self.character_length.contains(&snapshot.len())
        {
            return Err(invalid_input("invalid realm character save length"));
        }
        let [revision_key, blob_key] = character_keys(account, character)?;
        Ok(CharacterSaveRequest {
            revision_key,
            blob_key,
            character_index: [b"realmd:chars:".as_slice(), account].concat(),
            dirty_member: [account, b"/", character].concat(),
            character,
            revision: expected_revision.to_string(),
            next_revision,
            original,
            snapshot,
        })
    }
}

impl CharacterSaveRequest<'_> {
    fn args(&self) -> [&[u8]; 12] {
        [
            b"EVAL",
            SAVE_CHARACTER,
            b"4",
            &self.blob_key,
            &self.revision_key,
            &self.character_index,
            b"realmd:dirty",
            self.revision.as_bytes(),
            self.character,
            &self.dirty_member,
            self.snapshot,
            self.original,
        ]
    }
}

fn check_packet_length(packet: &[u8]) -> io::Result<()> {
    if packet.is_empty() || packet.len() > MAX_REALM_PACKET {
        return Err(invalid_input("invalid realm packet length"));
    }
    Ok(())
}

fn read_line(reader: &mut dyn BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader
        .take((MAX_REPLY_LINE + 1) as u64)
        .read_until(b'\n', &mut line)?;
    if line.len() > MAX_REPLY_LINE || !line.ends_with(b"\r\n") {
        return Err(invalid_response());
    }
    line.truncate(line.len() - 2);
    if line.first() == Some(&b'-') {
        // Server errors can embed names, keys, or authentication details.
        return Err(io::Error::other("realm store rejected command"));
    }
    Ok(line)
}

fn read_ok(reader: &mut dyn BufRead) -> io::Result<()> {
    if read_line(reader)? != b"+OK" {
        return Err(invalid_response());
    }
    Ok(())
}

pub(super) fn read_count(reader: &mut dyn BufRead) -> io::Result<u64> {
    let line = read_line(reader)?;
    decimal(line.strip_prefix(b":").ok_or_else(invalid_response)?)
}

fn read_flag(reader: &mut dyn BufRead) -> io::Result<()> {
    if read_count(reader)? > 1 {
        return Err(invalid_response());
    }
    Ok(())
}

pub(super) enum BulkReply {
    Nil,
    Bytes(Vec<u8>),
    Oversized,
}

pub(super) fn read_bulk(reader: &mut dyn BufRead, max: usize) -> io::Result<BulkReply> {
    let line = read_line(reader)?;
    if line == b"$-1" {
        return Ok(BulkReply::Nil);
    }
    let len = decimal(line.strip_prefix(b"$").ok_or_else(invalid_response)?)?;
    let Ok(len) = usize::try_from(len) else {
        return Ok(BulkReply::Oversized);
    };
    if len > max {
        return Ok(BulkReply::Oversized);
    }
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes)?;
    let mut end = [0; 2];
    reader.read_exact(&mut end)?;
    if end != *b"\r\n" {
        return Err(invalid_response());
    }
    Ok(BulkReply::Bytes(bytes))
}

fn read_save_outcome(reader: &mut dyn BufRead, next_revision: u64) -> io::Result<SaveOutcome> {
    let expected = next_revision.to_string();
    match read_bulk(reader, expected.len())? {
        BulkReply::Nil => Ok(SaveOutcome::Stale),
        BulkReply::Bytes(revision) if revision == expected.as_bytes() => {
            Ok(SaveOutcome::Stored(next_revision))
        }
        _ => Err(invalid_response()),
    }
}

enum CharacterReply {
    Found(LoadedCharacter),
    Unusable,
    Oversized,
}

fn read_character(reader: &mut dyn BufRead, length: &Range<usize>) -> io::Result<CharacterReply> {
    if read_line(reader)? != b"*2" {
        return Err(invalid_response());
    }
    // The realm may cache a save without a fence stamp. MGET reports a missing or
    // non-string key as nil, and version zero is the existing unversioned representation.
    let version = match read_bulk(reader, 20)? {
        BulkReply::Nil => Some(0),
        // The save fence compares this signed integer as canonical decimal text.
        BulkReply::Bytes(bytes) => decimal(&bytes).ok().filter(|&revision| {
            revision <= i64::MAX as u64 && !matches!(bytes.as_slice(), [b'0', _, ..])
        }),
        BulkReply::Oversized => return Ok(CharacterReply::Oversized),
    };
    let bytes = match read_bulk(reader, length.end - 1)? {
        BulkReply::Bytes(bytes) => bytes,
        BulkReply::Nil => return Ok(CharacterReply::Unusable),
        BulkReply::Oversized => return Ok(CharacterReply::Oversized),
    };
    match version {
        Some(version) if length.contains(&bytes.len()) => {
            Ok(CharacterReply::Found(LoadedCharacter { version, bytes }))
        }
        _ => Ok(CharacterReply::Unusable),
    }
}

fn decimal(bytes: &[u8]) -> io::Result<u64> {
    if !bytes.iter().all(u8::is_ascii_digit) {
        return Err(invalid_response());
    }
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(invalid_response)
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn invalid_response() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid realm store RESP2 reply",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Cursor,
        net::TcpListener,
        sync::{Arc, atomic::AtomicBool},
        thread,
        time::UNIX_EPOCH,
    };

    use d2_save::save_header::{HEADER_LEN, MAGIC, VERSION, checksum};

    use crate::{
        admission::RealmSaveImage,
        multi_peer::{ConnectionId, Peer, PeerIdentity},
        realm::{
            CapturedSave, CheckpointPermit, CommitResult, CommittedSave, RealmIdentity, SaveFence,
        },
    };

    #[test]
    fn lost_save_reply_reloads_committed_bytes_without_rewriting() {
        const ACCOUNT: &str = "Fixture_7";
        const CHARACTER: &str = "Fixture-Hero";
        const REVISION: u64 = 17;
        const CAPTURED_SECOND: u32 = 123;
        const BINDING: [u8; 4] = [0x24, 0x80, 0, 0];

        let mut original = vec![0; HEADER_LEN];
        original[..4].copy_from_slice(&MAGIC);
        original[4..8].copy_from_slice(&VERSION.to_le_bytes());
        original[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        let sum = checksum(&original);
        original[12..16].copy_from_slice(&sum.to_le_bytes());
        let mut saved = original.clone();
        saved[0x30..0x34].copy_from_slice(&CAPTURED_SECOND.to_le_bytes());
        saved[0x34..0x38].copy_from_slice(&(-1_i32).to_le_bytes());
        saved[0x38..0x3c].copy_from_slice(&BINDING);
        let sum = checksum(&saved);
        saved[12..16].copy_from_slice(&sum.to_le_bytes());

        let save_request = encode(&[
            b"EVAL",
            SAVE_CHARACTER,
            b"4",
            b"realmd:char:Fixture_7:Fixture-Hero",
            b"realmd:charver:Fixture_7/Fixture-Hero",
            b"realmd:chars:Fixture_7",
            b"realmd:dirty",
            b"17",
            b"Fixture-Hero",
            b"Fixture_7/Fixture-Hero",
            &saved,
            &original,
        ]);
        let reload_request = encode(&[
            b"MGET",
            b"realmd:charver:Fixture_7/Fixture-Hero",
            b"realmd:char:Fixture_7:Fixture-Hero",
        ]);
        let mut reload_reply = format!("*2\r\n$2\r\n18\r\n${}\r\n", saved.len()).into_bytes();
        reload_reply.extend_from_slice(&saved);
        reload_reply.extend_from_slice(b"\r\n");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        thread::scope(|scope| {
            let peer = scope.spawn(|| {
                // The fixture treats the exact save as committed, then drops its reply.
                drop(expect_store_request(&listener, &save_request));
                let mut socket = expect_store_request(&listener, &reload_request);
                drop(listener);
                socket.write_all(&reload_reply).unwrap();
                assert_eq!(
                    socket.read(&mut [0]).unwrap(),
                    0,
                    "unexpected command after reload"
                );
            });

            let mut store = Store::new(address);
            let connection = Peer {
                identity: PeerIdentity(1),
                connection: ConnectionId(1),
            };
            let fence = SaveFence {
                identity: RealmIdentity {
                    account: ACCOUNT.into(),
                    character: CHARACTER.into(),
                },
                revision: REVISION,
            };
            let mut records = [0; 64];
            records[..4].copy_from_slice(&BINDING);
            let mut capture = CapturedSave {
                peer: connection,
                fence: fence.clone(),
                image: RealmSaveImage::from_fixture_records(records),
                at: UNIX_EPOCH + Duration::from_secs(u64::from(CAPTURED_SECOND)),
                checkpoint: Some(CheckpointPermit(Arc::new(AtomicBool::new(true)))),
            };
            let mut committed = CommittedSave {
                stash: None,
                peer: connection,
                fence,
                revision: REVISION,
                checksum: RealmSaveImage::loaded_checksum(&original),
                stored: original.clone(),
                cached: original.clone(),
            };
            assert!(matches!(
                committed.commit(&capture, |revision, expected, updated| {
                    store.save_character(
                        ACCOUNT.as_bytes(),
                        CHARACTER.as_bytes(),
                        revision,
                        expected,
                        updated,
                    )
                }),
                CommitResult::StoreError(_)
            ));
            assert!(store.connection.is_none());
            assert_eq!(committed.revision, REVISION);
            assert_eq!(committed.stored, original);
            // Both triggers compare against the submitted image, so neither retries
            // the same save after the reply is lost.
            assert_ne!(committed.cached, original);
            assert!(matches!(
                committed.commit(&capture, |_, _, _| panic!(
                    "cached checkpoint delivered again after lost reply"
                )),
                CommitResult::Skipped
            ));

            capture.checkpoint = None;
            assert!(matches!(
                committed.commit(&capture, |_, _, _| panic!(
                    "cached terminal save delivered again after lost reply"
                )),
                CommitResult::Skipped
            ));

            let loaded = store
                .load_character(ACCOUNT.as_bytes(), CHARACTER.as_bytes())
                .unwrap()
                .unwrap();
            assert_eq!(loaded.version, REVISION + 1);
            assert_eq!(loaded.bytes, saved);
            capture.peer.connection = ConnectionId(2);
            capture.fence.revision = loaded.version;
            capture.at += Duration::from_secs(1);
            let mut fresh = CommittedSave {
                stash: None,
                peer: capture.peer,
                fence: capture.fence.clone(),
                revision: loaded.version,
                checksum: RealmSaveImage::loaded_checksum(&loaded.bytes),
                stored: loaded.bytes.clone(),
                cached: loaded.bytes,
            };
            assert!(matches!(
                fresh.commit(&capture, |_, _, _| panic!(
                    "unchanged reloaded binding tried CAS"
                )),
                CommitResult::Skipped
            ));
            assert_eq!(fresh.revision, REVISION + 1);
            assert_eq!(fresh.stored, saved);
            drop(store);
            peer.join().unwrap();
        });
    }

    pub(super) fn expect_store_request(listener: &TcpListener, expected: &[u8]) -> TcpStream {
        let deadline = Instant::now() + TIMEOUT;
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("fixture store accept failed: {error}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
        let mut request = vec![0; expected.len()];
        socket.read_exact(&mut request).unwrap();
        assert_eq!(request.as_slice(), expected);
        socket
    }

    #[test]
    fn a_reply_slower_than_the_request_bound_completes_on_the_same_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut store = Store::new(listener.local_addr().unwrap());
        thread::scope(|scope| {
            let peer = scope.spawn(|| {
                let mut socket =
                    expect_store_request(&listener, &encode(&[b"LPOP", b"realmd:gsq:7"]));
                // A stalled forward: the popped request arrives after the request bound.
                thread::sleep(TIMEOUT + Duration::from_millis(500));
                socket.write_all(b"$3\r\nabc\r\n").unwrap();
                let next = encode(&[b"LPOP", b"realmd:gsq:7"]);
                let mut request = vec![0; next.len()];
                socket.read_exact(&mut request).unwrap();
                assert_eq!(request, next, "the next exchange reuses the connection");
                socket.write_all(b"$-1\r\n").unwrap();
            });
            assert_eq!(store.pop_request(7).unwrap(), Some(b"abc".to_vec()));
            assert_eq!(store.pop_request(7).unwrap(), None);
            peer.join().unwrap();
        });
    }

    #[test]
    fn exit_events_and_the_final_heartbeat_share_one_round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut store = Store::new(listener.local_addr().unwrap());
        let heartbeat = vec![0x5a; *HEARTBEAT_LENGTH.start()];
        let expected: Vec<u8> = [
            encode(&[b"RPUSH", EVENT_LIST, b"leave", b"close"]),
            encode(&[b"LTRIM", EVENT_LIST, b"-4096", b"-1"]),
            encode(&[b"EXPIRE", EVENT_LIST, b"3600"]),
            encode(&[b"SET", b"realmd:gs:7", &heartbeat, b"PX", b"90000"]),
            encode(&[b"SADD", b"realmd:gs", b"7"]),
        ]
        .concat();
        thread::scope(|scope| {
            let peer = scope.spawn(|| {
                let mut socket = expect_store_request(&listener, &expected);
                socket.write_all(b":2\r\n+OK\r\n:1\r\n+OK\r\n:0\r\n").unwrap();
            });
            store
                .push_events_and_heartbeat(&[b"leave", b"close"], 7, &heartbeat)
                .unwrap();
            peer.join().unwrap();
        });
    }

    #[test]
    fn fenced_save_script_preflights_each_write_before_any_mutation() {
        let script = std::str::from_utf8(SAVE_CHARACTER).unwrap();
        let (before, mutations) = script.split_once("\nredis.call(").unwrap();
        assert!(before.contains("if redis.acl_check_cmd and not ("));
        assert!(
            before.contains("return redis.error_reply('insufficient character save permissions')")
        );

        let writes = std::iter::once(mutations.lines().next().unwrap()).chain(
            mutations
                .lines()
                .filter_map(|line| line.strip_prefix("redis.call(")),
        );
        let checks = writes.inspect(|args| {
            assert!(before.contains(&format!("redis.acl_check_cmd({args}")));
        });
        assert_eq!(checks.count(), 4);
    }

    #[test]
    fn fenced_save_command_keeps_both_binary_blobs_and_exact_key_spelling() {
        let original = b"\x00\r\n\xff".repeat(12);
        let snapshot = b"\xff\n\r\x00".repeat(12);
        let store = Store::new(SocketAddr::from(([127, 0, 0, 1], 0)));
        let request = store
            .save_request(
                b"Test_7",
                b"Test-Hero",
                9_007_199_254_740_992,
                &original,
                &snapshot,
            )
            .unwrap();
        let expected: [&[u8]; 12] = [
            b"EVAL",
            SAVE_CHARACTER,
            b"4",
            b"realmd:char:Test_7:Test-Hero",
            b"realmd:charver:Test_7/Test-Hero",
            b"realmd:chars:Test_7",
            b"realmd:dirty",
            b"9007199254740992",
            b"Test-Hero",
            b"Test_7/Test-Hero",
            &snapshot,
            &original,
        ];
        assert_eq!(request.args(), expected);
        assert_eq!(request.next_revision, 9_007_199_254_740_993);
        let suffix = [
            b"$48\r\n".as_slice(),
            &snapshot,
            b"\r\n$48\r\n",
            &original,
            b"\r\n",
        ]
        .concat();
        assert!(encode(&request.args()).ends_with(&suffix));
    }

    #[test]
    fn fenced_save_request_checks_versions_names_and_blob_bounds() {
        let store = Store::new(SocketAddr::from(([127, 0, 0, 1], 0)));
        let valid = [0; CHARACTER_LENGTH.start];
        let largest = vec![0; CHARACTER_LENGTH.end - 1];
        for (expected, next) in [(0, 1), (i64::MAX as u64 - 1, i64::MAX as u64)] {
            let request = store
                .save_request(b"acct", b"Hero", expected, &valid, &largest)
                .unwrap();
            assert_eq!(request.next_revision, next);
        }
        for invalid in [i64::MAX as u64, u64::MAX] {
            assert!(
                store
                    .save_request(b"acct", b"Hero", invalid, &valid, &valid)
                    .is_err()
            );
        }
        let oversized = vec![0; CHARACTER_LENGTH.end];
        assert!(
            store
                .save_request(b"acct", b"Hero", 0, &valid[..47], &valid)
                .is_err()
        );
        assert!(
            store
                .save_request(b"acct", b"Hero", 0, &valid, &oversized)
                .is_err()
        );
        assert!(
            store
                .save_request(b"acct/other", b"Hero", 0, &valid, &valid)
                .is_err()
        );
        assert!(
            store
                .save_request(b"acct", b"Hero:other", 0, &valid, &valid)
                .is_err()
        );
    }

    #[test]
    fn fenced_save_reply_distinguishes_exact_stored_revision_stale_and_error() {
        let next = 9_007_199_254_740_993;
        let mut stored = b"$16\r\n9007199254740993\r\n".as_slice();
        assert_eq!(
            read_save_outcome(&mut stored, next).unwrap(),
            SaveOutcome::Stored(next)
        );
        let mut stale = b"$-1\r\n".as_slice();
        assert_eq!(
            read_save_outcome(&mut stale, next).unwrap(),
            SaveOutcome::Stale
        );
        for mut invalid in [
            b"$16\r\n9007199254740992\r\n".as_slice(),
            b"$16\r\n9007199254740993\n\r",
            b"$16\r\n9007199254",
            b"$17\r\n90071992547409930\r\n",
            b":0\r\n",
        ] {
            assert!(read_save_outcome(&mut invalid, next).is_err());
        }
        let mut error = b"-ERR private account data\r\n".as_slice();
        assert_eq!(
            read_save_outcome(&mut error, next).unwrap_err().to_string(),
            "realm store rejected command"
        );
    }

    #[test]
    fn realm_keys_are_case_preserving_and_commands_are_binary_safe() {
        let [version, bytes] = character_keys(b"Test_7", b"Test-Hero").unwrap();
        assert_eq!(version, b"realmd:charver:Test_7/Test-Hero");
        assert_eq!(bytes, b"realmd:char:Test_7:Test-Hero");
        assert_eq!(hex_key("realmd:gs:", 0x0a7b), "realmd:gs:a7b");
        assert_eq!(hex_key("realmd:gsq:", 0xffff), "realmd:gsq:ffff");
        assert_eq!(hex_key("realmd:gsreply:", 0x9), "realmd:gsreply:9");
        assert_eq!(
            encode(&[b"SET", b"temporary-key", b"\x00\r\n\xff", b"PX", b"90000"]),
            b"*5\r\n$3\r\nSET\r\n$13\r\ntemporary-key\r\n$4\r\n\x00\r\n\xff\r\n$2\r\nPX\r\n$5\r\n90000\r\n"
        );
        for name in [
            b"".as_slice(),
            b"bad/name",
            b"bad:name",
            b"bad\0name",
            b"\xff",
        ] {
            assert!(character_keys(name, b"Test-Hero").is_err());
            assert!(character_keys(b"Test_7", name).is_err());
        }
        assert!(character_keys(&[b'a'; 31], &[b'B'; 15]).is_ok());
        assert!(character_keys(&[b'a'; 32], b"Test-Hero").is_err());
        assert!(character_keys(b"Test_7", &[b'B'; 16]).is_err());
    }

    #[test]
    fn version_and_bytes_are_read_as_one_bounded_pair() {
        let payload = b"\x00\r\n\xff".repeat(12);
        for (header, expected) in [
            (b"$2\r\n17\r\n".as_slice(), 17),
            (b"$-1\r\n", 0),
            (b"$1\r\n0\r\n", 0),
            (b"$19\r\n9223372036854775807\r\n", i64::MAX as u64),
        ] {
            let response = [b"*2\r\n", header, b"$48\r\n", &payload, b"\r\n"].concat();
            let mut reader = BufReader::with_capacity(2, Cursor::new(response));
            let CharacterReply::Found(loaded) =
                read_character(&mut reader, CHARACTER_LENGTH).unwrap()
            else {
                panic!("expected a usable character record");
            };
            assert_eq!(loaded.version, expected);
            assert_eq!(loaded.bytes, payload);
        }
    }

    #[test]
    fn unusable_record_values_are_distinct_from_invalid_resp() {
        for mut response in [
            b"*2\r\n$-1\r\n$-1\r\n".as_slice(),
            b"*2\r\n$-1\r\n$0\r\n\r\n",
            b"*2\r\n$1\r\n9\r\n$5\r\nshort\r\n",
        ] {
            assert!(matches!(
                read_character(&mut response, CHARACTER_LENGTH),
                Ok(CharacterReply::Unusable)
            ));
            assert!(response.is_empty());
        }
        let payload = vec![b's'; CHARACTER_LENGTH.start];
        let next = [b"*2\r\n$2\r\n17\r\n$48\r\n".as_slice(), &payload, b"\r\n"].concat();
        for version in [
            b"$2\r\n1x\r\n".as_slice(),
            b"$3\r\n017\r\n",
            b"$2\r\n00\r\n",
            b"$19\r\n9223372036854775808\r\n",
            b"$20\r\n18446744073709551616\r\n",
        ] {
            let response = [b"*2\r\n", version, b"$48\r\n", &payload, b"\r\n"].concat();
            let mut reader = Cursor::new([response.as_slice(), next.as_slice()].concat());
            assert!(matches!(
                read_character(&mut reader, CHARACTER_LENGTH),
                Ok(CharacterReply::Unusable)
            ));
            assert_eq!(reader.position(), response.len() as u64);
            let CharacterReply::Found(loaded) =
                read_character(&mut reader, CHARACTER_LENGTH).unwrap()
            else {
                panic!("expected the next character record to remain readable");
            };
            assert_eq!(loaded.version, 17);
            assert_eq!(loaded.bytes, payload);
        }
        for mut response in [
            b"*1\r\n$-1\r\n".as_slice(),
            b"*2\r\n$-1\r\n$wrong\r\n",
            b"*2\r\n$2\r\n1x\r\n$5\r\nshort",
        ] {
            assert!(read_character(&mut response, CHARACTER_LENGTH).is_err());
        }
    }

    #[test]
    fn oversized_character_values_leave_the_body_unread() {
        for header in [b"*2\r\n$21\r\n".as_slice(), b"*2\r\n$-1\r\n$16384\r\n"] {
            let response = [header, b"unread body"].concat();
            let mut reader = Cursor::new(response);
            assert!(matches!(
                read_character(&mut reader, CHARACTER_LENGTH),
                Ok(CharacterReply::Oversized)
            ));
            assert_eq!(reader.position(), header.len() as u64);
        }
    }

    #[test]
    fn malformed_or_oversized_resp2_frames_fail_with_redacted_errors() {
        let mut response = b"-ERR private account data\r\n".as_slice();
        assert_eq!(
            read_ok(&mut response).unwrap_err().to_string(),
            "realm store rejected command"
        );
        let oversized = vec![b'X'; MAX_REPLY_LINE * 2];
        let mut response = Cursor::new(oversized);
        assert!(read_ok(&mut response).is_err());
        assert_eq!(response.position(), (MAX_REPLY_LINE + 1) as u64);
        for mut response in [
            b"$3\r\npa".as_slice(),
            b"$3\r\nabc\n\r",
            b"$-2\r\n",
            b"$+1\r\n",
            b"$0\n\r\n",
        ] {
            assert!(read_bulk(&mut response, MAX_REALM_PACKET).is_err());
        }
        assert!(matches!(
            read_bulk(&mut b"$-1\r\n".as_slice(), MAX_REALM_PACKET),
            Ok(BulkReply::Nil)
        ));
        let mut oversized_request = Cursor::new(b"$1025\r\nunread body");
        assert!(matches!(
            read_bulk(&mut oversized_request, MAX_REALM_PACKET),
            Ok(BulkReply::Oversized)
        ));
        assert_eq!(oversized_request.position(), b"$1025\r\n".len() as u64);
        assert!(read_flag(&mut b":0\r\n".as_slice()).is_ok());
        assert!(read_flag(&mut b":1\r\n".as_slice()).is_ok());
        assert!(read_flag(&mut b":2\r\n".as_slice()).is_err());
    }
}
