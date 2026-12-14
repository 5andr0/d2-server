//! In-process loopback RESP2 realm store for unit and integration tests.
//!
//! Implements the exact RESP2 command subset and matched transaction bodies used by
//! `d2-server serve-realm` and standalone `d2-gateway`, plus `D2PAIR.*` for native
//! shared-stash tests and an in-memory command log for test assertions.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, UNIX_EPOCH},
};

use sha1::{Digest, Sha1};

// Exact script bodies sent by `d2-server serve-realm` and matched by `d2-gateway`.
pub(crate) const SAVE_CHARACTER_SCRIPT: &[u8] = br#"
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

const SALE_SCRIPT: &[u8] = br#"
local key = KEYS[#KEYS]
local id, weight, threshold = unpack(ARGV, #ARGV - 2)
local terms = weight .. ':' .. threshold .. ':'
local receipt = redis.call('HGET', key, id)
if receipt and not save_character then
    if string.sub(receipt, 1, #terms) ~= terms then
        return redis.error_reply('conflicting sale')
    end
    return string.sub(receipt, #terms + 1)
end

local limit = 4294967295
local function pair(value)
    if not value then return nil, nil end
    local a, b = string.match(value, '^(%d+):(%d+)$')
    if not a or tostring(tonumber(a)) ~= a or tostring(tonumber(b)) ~= b then
        return nil, nil
    end
    return tonumber(a), tonumber(b)
end
local sold, epoch, progress, target = 0, 0, 0, 0
local head = redis.call('HGET', key, 'head')
if head then
    sold, epoch = pair(head)
    progress, target = pair(redis.call('HGET', key, 'cycle'))
    if not sold or sold == 0 or sold > limit or not epoch or epoch > limit
        or not progress or not target or target > limit
        or (progress == 0 and target ~= 0) or (progress > 0 and progress >= target)
        or redis.call('HGET', key, tostring(sold)) ~= tostring(epoch) then
        return redis.error_reply('invalid sale ledger')
    end
elseif redis.call('HLEN', key) ~= 0 then
    return redis.error_reply('missing sale head')
end

-- Keep the existing id receipt readable by standalone submitters. A separate field
-- binds that receipt to the seller and both save images without retaining save blobs.
local binding = 'save:' .. id
local function fingerprint(value)
    return redis.sha1hex(ARGV[3] .. ':' .. ARGV[1] .. ':' .. redis.sha1hex(ARGV[5])
        .. ':' .. redis.sha1hex(ARGV[4]) .. ':' .. value)
end
if save_character then
    local revision = redis.call('GET', KEYS[2])
    if receipt then
        if revision ~= ARGV[6] or string.sub(receipt, 1, #terms) ~= terms
            or redis.call('HGET', key, binding) ~= fingerprint(receipt)
            or redis.call('GET', KEYS[1]) ~= ARGV[4] then
            return false
        end
        local n, e = pair(string.sub(receipt, #terms + 1))
        if not n or n == 0 or n > sold or e > epoch
            or redis.call('HGET', key, tostring(n)) ~= tostring(e) then
            return redis.error_reply('invalid sale receipt')
        end
        return revision
    end
    -- First writes share the ordinary save fence, including version zero for a
    -- cache entry without a revision key. The save must match byte for byte.
end
if redis.call('HGET', key, binding) then
    return redis.error_reply('missing sale receipt')
end

local proposal = tonumber(threshold)
progress = progress + tonumber(weight)
if target == 0 then target = proposal end
if progress >= target then
    epoch = epoch + 1
    progress = progress - target
    -- Excess weight starts the next cycle with this sale's proposal.
    target = proposal
    epoch = epoch + math.floor(progress / target)
    progress = progress % target
end
if progress == 0 then target = 0 end
sold = sold + 1
if sold > limit or epoch > limit then
    return redis.error_reply('sale counter exhausted')
end
if redis.call('HGET', key, tostring(sold)) then
    return redis.error_reply('sale sequence already exists')
end
local cursor = sold .. ':' .. epoch
local write = {'HSET', key, 'head', cursor, 'cycle', progress .. ':' .. target,
               id, terms .. cursor, tostring(sold), tostring(epoch)}
local result = cursor
if save_character then
    table.insert(write, binding)
    table.insert(write, fingerprint(terms .. cursor))
    if redis.acl_check_cmd and not redis.acl_check_cmd(unpack(write)) then
        return redis.error_reply('insufficient sale permissions')
    end
    result = save_character()
    if type(result) ~= 'string' then return result end
end
redis.call(unpack(write))
return result
"#;

pub(crate) static SAVE_WITH_SOJ_SCRIPT: LazyLock<Vec<u8>> = LazyLock::new(|| {
    [
        b"local function save_character()\n".as_slice(),
        SAVE_CHARACTER_SCRIPT,
        b"end\n",
        SALE_SCRIPT,
    ]
    .concat()
});

pub(crate) static SUBMIT_SOJ_SCRIPT: LazyLock<Vec<u8>> =
    LazyLock::new(|| [b"local save_character = nil\n".as_slice(), SALE_SCRIPT].concat());

const MAX_ARGS: usize = 4096 + 2;
// Native D2R saves reach up to 1 MiB - 1, and paired saves carry two originals + two snapshots.
const MAX_BULK: usize = 2 * 1024 * 1024;
const MAX_PAYLOAD: usize = 8 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(50);
const FRAME_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

const ARITY: &str = "wrong number of script keys or arguments";
const TYPE: &str = "wrong realm value type";

type Bytes = Vec<u8>;
type Db = BTreeMap<Bytes, Value>;
type Expiry = BTreeMap<Bytes, Instant>;
type StoreResult<T> = std::result::Result<T, &'static str>;
type Ledger = BTreeMap<Bytes, Bytes>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Blob(Bytes),
    Set(BTreeSet<Bytes>),
    List(VecDeque<Bytes>),
    Hash(BTreeMap<Bytes, Bytes>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Reply {
    Ok,
    Int(i64),
    Bulk(Bytes),
    Nil,
    Array(Vec<Reply>),
}

#[derive(Clone, Debug)]
pub(crate) struct ExecutedCommand {
    pub(crate) args: Vec<Bytes>,
    pub(crate) ok: bool,
    pub(crate) error: Option<&'static str>,
    pub(crate) nil_reply: bool,
}

pub(crate) struct TestStore {
    address: SocketAddr,
    shared: Arc<(Mutex<Engine>, Condvar)>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl TestStore {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test store");
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let shared = Arc::new((Mutex::new(Engine::default()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_shared = Arc::clone(&shared);
        let worker_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("test-store-listener".into())
            .spawn(move || accept(listener, worker_shared, worker_stop))
            .expect("spawn test store listener");
        Self {
            address,
            shared,
            stop,
            worker: Some(worker),
        }
    }

    pub(crate) fn address(&self) -> SocketAddr {
        self.address
    }

    pub(crate) fn history_len(&self) -> usize {
        self.shared.0.lock().unwrap().history.len()
    }

    pub(crate) fn history_since(&self, start: usize) -> Vec<ExecutedCommand> {
        self.shared.0.lock().unwrap().history[start..].to_vec()
    }

    pub(crate) fn wait_history(
        &self,
        start: usize,
        timeout: Duration,
        mut ready: impl FnMut(&[ExecutedCommand]) -> bool,
    ) -> Vec<ExecutedCommand> {
        let deadline = Instant::now() + timeout;
        let (lock, condvar) = &*self.shared;
        let mut engine = lock.lock().unwrap();
        loop {
            if ready(&engine.history[start..]) {
                return engine.history[start..].to_vec();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for store history event");
            let (guard, _) = condvar.wait_timeout(engine, remaining).unwrap();
            engine = guard;
        }
    }
}

impl Drop for TestStore {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let _ = worker.join();
        }
    }
}

fn accept(
    listener: TcpListener,
    shared: Arc<(Mutex<Engine>, Condvar)>,
    stop: Arc<AtomicBool>,
) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        workers.retain(|worker| !worker.is_finished());
        let (stream, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                thread::park_timeout(Duration::from_millis(5));
                continue;
            }
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let shared = Arc::clone(&shared);
        let stop = Arc::clone(&stop);
        if let Ok(worker) = thread::Builder::new()
            .name("test-store-client".into())
            .spawn(move || {
                let _ = session(stream, &shared, &stop);
            })
        {
            workers.push(worker);
        }
    }
    drop(listener);
    for worker in workers {
        let _ = worker.join();
    }
}

struct Connection<'a> {
    stream: TcpStream,
    stop: &'a AtomicBool,
    deadline: Option<Instant>,
}

impl Read for Connection<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Ok(0);
            }
            if self.deadline.is_some_and(|end| Instant::now() >= end) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match self.stream.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
}

impl Write for Connection<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let timeout = self
            .deadline
            .and_then(|end| end.checked_duration_since(Instant::now()))
            .filter(|t| !t.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        self.stream.set_write_timeout(Some(timeout))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn session(
    stream: TcpStream,
    shared: &(Mutex<Engine>, Condvar),
    stop: &AtomicBool,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(POLL))?;
    let mut reader = BufReader::new(Connection {
        stream,
        stop,
        deadline: Some(Instant::now() + FRAME_TIMEOUT),
    });
    while !stop.load(Ordering::Acquire) && !reader.fill_buf()?.is_empty() {
        reader.get_mut().deadline = Some(Instant::now() + FRAME_TIMEOUT);
        let args = match read_command(&mut reader) {
            Ok(args) => args,
            Err(e) => {
                if !stop.load(Ordering::Acquire)
                    && matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                    )
                {
                    reader.get_mut().deadline = Some(Instant::now() + WRITE_TIMEOUT);
                    reader.get_mut().write_all(b"-ERR invalid request\r\n")?;
                }
                return Err(e);
            }
        };
        let result = {
            let (lock, condvar) = shared;
            let mut engine = lock
                .lock()
                .map_err(|_| io::Error::other("store unavailable"))?;
            if stop.load(Ordering::Acquire) {
                break;
            }
            let result = engine.execute(&args);
            engine.history.push(ExecutedCommand {
                args,
                ok: result.is_ok(),
                error: result.as_ref().err().copied(),
                nil_reply: matches!(result, Ok(Reply::Nil)),
            });
            condvar.notify_all();
            result
        };
        reader.get_mut().deadline = Some(Instant::now() + WRITE_TIMEOUT);
        let mut writer = BufWriter::new(reader.get_mut());
        match result {
            Ok(reply) => write_reply(&mut writer, &reply)?,
            Err(message) => write!(writer, "-ERR {message}\r\n")?,
        }
        writer.flush()?;
        drop(writer);
        reader.get_mut().deadline = None;
    }
    Ok(())
}

fn invalid_resp() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid store request")
}

fn read_byte(reader: &mut impl Read) -> io::Result<u8> {
    let mut b = [0];
    reader.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_length(reader: &mut impl Read, marker: u8, limit: usize) -> io::Result<usize> {
    if read_byte(reader)? != marker {
        return Err(invalid_resp());
    }
    let mut value = 0usize;
    let mut first = true;
    loop {
        match read_byte(reader)? {
            b'\r' if !first && read_byte(reader)? == b'\n' => return Ok(value),
            digit @ b'0'..=b'9' if first || value != 0 => {
                value = value * 10 + usize::from(digit - b'0');
                if value > limit {
                    return Err(invalid_resp());
                }
                first = false;
            }
            _ => return Err(invalid_resp()),
        }
    }
}

fn read_command(reader: &mut impl Read) -> io::Result<Vec<Bytes>> {
    let count = read_length(reader, b'*', MAX_ARGS)?;
    if count == 0 {
        return Err(invalid_resp());
    }
    let mut remaining = MAX_PAYLOAD;
    let mut args = Vec::with_capacity(count);
    for _ in 0..count {
        let size = read_length(reader, b'$', remaining.min(MAX_BULK))?;
        remaining -= size;
        let mut data = vec![0; size];
        reader.read_exact(&mut data)?;
        let mut end = [0; 2];
        reader.read_exact(&mut end)?;
        if end != *b"\r\n" {
            return Err(invalid_resp());
        }
        args.push(data);
    }
    Ok(args)
}

fn write_reply(writer: &mut impl Write, value: &Reply) -> io::Result<()> {
    match value {
        Reply::Ok => writer.write_all(b"+OK\r\n"),
        Reply::Int(n) => write!(writer, ":{n}\r\n"),
        Reply::Bulk(bytes) => {
            write!(writer, "${}\r\n", bytes.len())?;
            writer.write_all(bytes)?;
            writer.write_all(b"\r\n")
        }
        Reply::Nil => writer.write_all(b"$-1\r\n"),
        Reply::Array(items) => {
            write!(writer, "*{}\r\n", items.len())?;
            for item in items {
                write_reply(writer, item)?;
            }
            Ok(())
        }
    }
}

#[derive(Default)]
struct Engine {
    db: Db,
    expiry: Expiry,
    deadlines: BTreeSet<(Instant, Bytes)>,
    history: Vec<ExecutedCommand>,
}

impl Engine {
    fn expire(&mut self, now: Instant) {
        while self
            .deadlines
            .first()
            .is_some_and(|(deadline, _)| *deadline <= now)
        {
            let (_, key) = self.deadlines.pop_first().unwrap();
            self.expiry.remove(&key);
            self.db.remove(&key);
        }
    }

    fn execute(&mut self, cmd: &[Bytes]) -> StoreResult<Reply> {
        let keys: BTreeSet<&Bytes> = declared_keys(cmd)?.into_iter().collect();
        if keys.iter().any(|key| !key.starts_with(b"realmd:")) {
            return Err("key outside realm namespace");
        }
        self.expire(Instant::now());
        // Stage only the declared keys so any rejected command rolls back atomically.
        let mut staged = Db::new();
        let mut staged_expiry = Expiry::new();
        for &key in &keys {
            if let Some(value) = self.db.get(key) {
                staged.insert(key.clone(), value.clone());
            }
            if let Some(&until) = self.expiry.get(key) {
                staged_expiry.insert(key.clone(), until);
            }
        }
        let reply = apply(&mut staged, &mut staged_expiry, cmd)?;
        if staged_expiry.keys().any(|key| persistent(key)) {
            return Err("persistent realm key cannot expire");
        }
        for key in keys {
            if let Some((k, value)) = staged.remove_entry(key) {
                self.db.insert(k, value);
            } else {
                self.db.remove(key);
            }
            if self.expiry.get(key) != staged_expiry.get(key) {
                if let Some(old) = self.expiry.remove(key) {
                    self.deadlines.remove(&(old, key.clone()));
                }
                if let Some(new) = staged_expiry.remove(key) {
                    self.expiry.insert(key.clone(), new);
                    self.deadlines.insert((new, key.clone()));
                }
            }
        }
        Ok(reply)
    }
}

fn persistent(key: &[u8]) -> bool {
    key == b"realmd:dirty"
        || key.starts_with(b"realmd:gateway:account:")
        || key.starts_with(b"realmd:chars:")
        || key.starts_with(b"realmd:charowner:")
        || key.starts_with(b"realmd:char:")
        || key.starts_with(b"realmd:charver:")
        || key.starts_with(b"realmd:stash:")
        || key.starts_with(b"realmd:stashver:")
        || key.starts_with(b"realmd:soj:")
}

fn number(bytes: &[u8]) -> StoreResult<i64> {
    const INVALID: &str = "invalid realm integer";
    if bytes.starts_with(b"+") || bytes.starts_with(b"-0") || (bytes.len() > 1 && bytes[0] == b'0')
    {
        return Err(INVALID);
    }
    std::str::from_utf8(bytes)
        .map_err(|_| INVALID)?
        .parse()
        .map_err(|_| INVALID)
}

fn eval_parts(parts: &[Bytes]) -> StoreResult<(&[Bytes], &[Bytes])> {
    let [count, body @ ..] = parts else {
        return Err("missing transaction length");
    };
    let n = usize::try_from(number(count)?).map_err(|_| "invalid key count")?;
    body.split_at_checked(n).ok_or("truncated transaction")
}

fn declared_keys(cmd: &[Bytes]) -> StoreResult<Vec<&Bytes>> {
    let [op, args @ ..] = cmd else {
        return Err("missing operation");
    };
    match op.as_slice() {
        b"EVAL" => Ok(eval_parts(args.get(1..).ok_or("missing script")?)?
            .0
            .iter()
            .collect()),
        b"MGET" | b"DEL" | b"EXISTS" => {
            if args.is_empty() {
                return Err("missing key");
            }
            Ok(args.iter().collect())
        }
        b"MSET" => {
            if args.is_empty() || args.len() % 2 != 0 {
                return Err(ARITY);
            }
            Ok(args.iter().step_by(2).collect())
        }
        b"D2PAIR.LOAD1" => {
            if args.len() != 4 {
                return Err(ARITY);
            }
            Ok(args.iter().collect())
        }
        b"D2PAIR.SAVE1" => {
            if args.len() != 14 {
                return Err(ARITY);
            }
            Ok(args[..6].iter().collect())
        }
        b"D2PAIR.SOJ1" => {
            if args.len() != 18 {
                return Err(ARITY);
            }
            let mut keys: Vec<&Bytes> = args[..6].iter().collect();
            keys.push(&args[14]);
            Ok(keys)
        }
        _ => Ok(vec![args.first().ok_or("missing key")?]),
    }
}

fn blob<'a>(db: &'a Db, key: &[u8]) -> StoreResult<Option<&'a [u8]>> {
    match db.get(key) {
        Some(Value::Blob(bytes)) => Ok(Some(bytes)),
        None => Ok(None),
        _ => Err(TYPE),
    }
}

fn members<'a>(db: &'a Db, key: &[u8]) -> StoreResult<Option<&'a BTreeSet<Bytes>>> {
    match db.get(key) {
        Some(Value::Set(set)) => Ok(Some(set)),
        None => Ok(None),
        _ => Err(TYPE),
    }
}

fn index_set(db: &mut Db, key: &[u8], member: &[u8], add: bool) -> StoreResult<bool> {
    if add {
        let Value::Set(set) = db
            .entry(key.to_vec())
            .or_insert_with(|| Value::Set(BTreeSet::new()))
        else {
            return Err(TYPE);
        };
        return Ok(set.insert(member.to_vec()));
    }
    let Some(value) = db.get_mut(key) else {
        return Ok(false);
    };
    let Value::Set(set) = value else {
        return Err(TYPE);
    };
    let removed = set.remove(member);
    if set.is_empty() {
        db.remove(key);
    }
    Ok(removed)
}

fn deadline(ms: i64) -> StoreResult<Instant> {
    if ms <= 0 {
        return Err("invalid expiry");
    }
    let now_ms = UNIX_EPOCH.elapsed().unwrap_or_default().as_millis();
    if now_ms + ms as u128 > i64::MAX as u128 {
        return Err("expiry overflow");
    }
    Instant::now()
        .checked_add(Duration::from_millis(ms as u64))
        .ok_or("expiry overflow")
}

fn remove_key(db: &mut Db, expiry: &mut Expiry, key: &[u8]) -> bool {
    expiry.remove(key);
    db.remove(key).is_some()
}

fn apply(db: &mut Db, expiry: &mut Expiry, cmd: &[Bytes]) -> StoreResult<Reply> {
    let Some((name, args)) = cmd.split_first() else {
        return Err("empty command");
    };
    match (name.as_slice(), args) {
        (b"EVAL", [script, parts @ ..]) => {
            let (keys, script_args) = eval_parts(parts)?;
            match script.as_slice() {
                s if s == SAVE_CHARACTER_SCRIPT => save_character(db, keys, script_args),
                s if s == SAVE_WITH_SOJ_SCRIPT.as_slice() => soj_sale(db, keys, script_args, true),
                s if s == SUBMIT_SOJ_SCRIPT.as_slice() => soj_sale(db, keys, script_args, false),
                _ => Err("unknown realm transaction"),
            }
        }
        (b"GET", [key]) => Ok(blob(db, key)?.map_or(Reply::Nil, |b| Reply::Bulk(b.to_vec()))),
        (b"MGET", keys) if !keys.is_empty() => {
            let read = |key: &Bytes| match db.get(key) {
                Some(Value::Blob(bytes)) => Reply::Bulk(bytes.clone()),
                _ => Reply::Nil,
            };
            Ok(Reply::Array(keys.iter().map(read).collect()))
        }
        (b"SET", [key, value]) => {
            db.insert(key.clone(), Value::Blob(value.clone()));
            expiry.remove(key);
            Ok(Reply::Ok)
        }
        (b"SET", [key, value, unit, ttl]) if unit.eq_ignore_ascii_case(b"PX") => {
            let until = deadline(number(ttl)?)?;
            db.insert(key.clone(), Value::Blob(value.clone()));
            expiry.insert(key.clone(), until);
            Ok(Reply::Ok)
        }
        (b"MSET", pairs) if !pairs.is_empty() && pairs.len() % 2 == 0 => {
            for pair in pairs.chunks_exact(2) {
                db.insert(pair[0].clone(), Value::Blob(pair[1].clone()));
                expiry.remove(&pair[0]);
            }
            Ok(Reply::Ok)
        }
        (b"INCR", [key]) => {
            let next = number(blob(db, key)?.unwrap_or(b"0"))?
                .checked_add(1)
                .ok_or("integer overflow")?;
            db.insert(key.clone(), Value::Blob(next.to_string().into_bytes()));
            Ok(Reply::Int(next))
        }
        (b"DEL", keys) if !keys.is_empty() => {
            let mut removed = 0i64;
            for key in keys {
                if remove_key(db, expiry, key) {
                    removed += 1;
                }
            }
            Ok(Reply::Int(removed))
        }
        (b"EXISTS", keys) if !keys.is_empty() => {
            let count = keys.iter().filter(|key| db.contains_key(*key)).count() as i64;
            Ok(Reply::Int(count))
        }
        (b"SADD" | b"SREM", [key, members @ ..]) if !members.is_empty() => {
            let add = name == b"SADD";
            let mut changed = 0i64;
            for member in members {
                if index_set(db, key, member, add)? {
                    changed += 1;
                }
            }
            if !db.contains_key(key) {
                expiry.remove(key);
            }
            Ok(Reply::Int(changed))
        }
        (b"SISMEMBER", [key, member]) => {
            let found = members(db, key)?.is_some_and(|set| set.contains(member));
            Ok(Reply::Int(i64::from(found)))
        }
        (b"SMEMBERS", [key]) => Ok(Reply::Array(
            members(db, key)?
                .into_iter()
                .flatten()
                .cloned()
                .map(Reply::Bulk)
                .collect(),
        )),
        (b"HGET", [key, _]) | (b"HMGET", [key, _, ..]) => {
            let hash = match db.get(key) {
                Some(Value::Hash(hash)) => Some(hash),
                None => None,
                _ => return Err(TYPE),
            };
            let field = |k: &Bytes| {
                hash.and_then(|h| h.get(k))
                    .cloned()
                    .map_or(Reply::Nil, Reply::Bulk)
            };
            if name == b"HGET" {
                Ok(field(&args[1]))
            } else {
                Ok(Reply::Array(args[1..].iter().map(field).collect()))
            }
        }
        (b"HLEN", [key]) => match db.get(key) {
            Some(Value::Hash(hash)) => Ok(Reply::Int(hash.len() as i64)),
            None => Ok(Reply::Int(0)),
            _ => Err(TYPE),
        },
        (b"HSET", [key, pairs @ ..]) if !pairs.is_empty() && pairs.len() % 2 == 0 => {
            let Value::Hash(hash) = db
                .entry(key.clone())
                .or_insert_with(|| Value::Hash(BTreeMap::new()))
            else {
                return Err(TYPE);
            };
            let mut added = 0i64;
            for pair in pairs.chunks_exact(2) {
                if hash.insert(pair[0].clone(), pair[1].clone()).is_none() {
                    added += 1;
                }
            }
            Ok(Reply::Int(added))
        }
        (b"RPUSH", [key, items @ ..]) if !items.is_empty() => {
            let Value::List(queue) = db
                .entry(key.clone())
                .or_insert_with(|| Value::List(VecDeque::new()))
            else {
                return Err(TYPE);
            };
            queue.extend(items.iter().cloned());
            Ok(Reply::Int(queue.len() as i64))
        }
        (b"LPOP", [key]) => {
            let Some(value) = db.get_mut(key) else {
                return Ok(Reply::Nil);
            };
            let Value::List(queue) = value else {
                return Err(TYPE);
            };
            let item = queue.pop_front();
            if queue.is_empty() {
                remove_key(db, expiry, key);
            }
            Ok(item.map_or(Reply::Nil, Reply::Bulk))
        }
        (b"LTRIM", [key, start, stop]) => trim_list(db, expiry, key, number(start)?, number(stop)?),
        (b"LRANGE", [key, start, stop]) => range_list(db, key, number(start)?, number(stop)?),
        (b"EXPIRE", [key, seconds]) => {
            let seconds = number(seconds)?;
            if !db.contains_key(key) {
                return Ok(Reply::Int(0));
            }
            if seconds <= 0 {
                remove_key(db, expiry, key);
            } else {
                let ms = seconds.checked_mul(1000).ok_or("expiry overflow")?;
                expiry.insert(key.clone(), deadline(ms)?);
            }
            Ok(Reply::Int(1))
        }
        (b"D2PAIR.LOAD1", [cv, character, sv, stash]) => pair_load(db, cv, character, sv, stash),
        (b"D2PAIR.SAVE1", fields) if fields.len() == 14 => pair_save(db, fields, None),
        (b"D2PAIR.SOJ1", fields) if fields.len() == 18 => {
            pair_save(db, &fields[..14], Some(&fields[14..]))
        }
        _ => Err("unsupported realm command or arguments"),
    }
}

fn slice_bounds(len: i64, start: i64, stop: i64) -> (usize, usize) {
    let offset = |n: i64| if n < 0 { len + n } else { n };
    let end = offset(stop).saturating_add(1).clamp(0, len);
    let begin = offset(start).clamp(0, end);
    (begin as usize, end as usize)
}

fn trim_list(
    db: &mut Db,
    expiry: &mut Expiry,
    key: &[u8],
    start: i64,
    stop: i64,
) -> StoreResult<Reply> {
    let Some(value) = db.get_mut(key) else {
        return Ok(Reply::Ok);
    };
    let Value::List(queue) = value else {
        return Err(TYPE);
    };
    let (begin, end) = slice_bounds(queue.len() as i64, start, stop);
    queue.truncate(end);
    queue.drain(..begin);
    if queue.is_empty() {
        remove_key(db, expiry, key);
    }
    Ok(Reply::Ok)
}

fn range_list(db: &Db, key: &[u8], start: i64, stop: i64) -> StoreResult<Reply> {
    let Some(value) = db.get(key) else {
        return Ok(Reply::Array(Vec::new()));
    };
    let Value::List(queue) = value else {
        return Err(TYPE);
    };
    let (begin, end) = slice_bounds(queue.len() as i64, start, stop);
    Ok(Reply::Array(
        queue
            .iter()
            .skip(begin)
            .take(end - begin)
            .cloned()
            .map(Reply::Bulk)
            .collect(),
    ))
}

fn next_revision(current: &[u8]) -> StoreResult<Bytes> {
    let next = number(current)?
        .checked_add(1)
        .ok_or("character revision overflow")?;
    Ok(next.to_string().into_bytes())
}

fn save_character(db: &mut Db, keys: &[Bytes], args: &[Bytes]) -> StoreResult<Reply> {
    let ([data, revision, roster, dirty], [expected, name, member, image, original]) = (keys, args)
    else {
        return Err(ARITY);
    };
    let current = blob(db, revision)?.unwrap_or(b"0");
    if current != expected.as_slice() || blob(db, data)? != Some(original.as_slice()) {
        return Ok(Reply::Nil);
    }
    for key in [roster, dirty] {
        members(db, key).map_err(|_| "invalid character save index type")?;
    }
    let next = next_revision(current)?;
    db.insert(revision.clone(), Value::Blob(next.clone()));
    db.insert(data.clone(), Value::Blob(image.clone()));
    index_set(db, roster, name, true)?;
    index_set(db, dirty, member, true)?;
    Ok(Reply::Bulk(next))
}

fn pair_load(
    db: &Db,
    cv: &Bytes,
    character: &Bytes,
    sv: &Bytes,
    stash: &Bytes,
) -> StoreResult<Reply> {
    let read = |key: &Bytes| match db.get(key) {
        Some(Value::Blob(bytes)) => Reply::Bulk(bytes.clone()),
        _ => Reply::Nil,
    };
    let char_blob = read(character);
    if char_blob == Reply::Nil {
        return Ok(Reply::Array(vec![
            Reply::Nil,
            Reply::Nil,
            Reply::Nil,
            Reply::Nil,
        ]));
    }
    Ok(Reply::Array(vec![
        read(cv),
        char_blob,
        read(sv),
        read(stash),
    ]))
}

fn pair_save(db: &mut Db, fields: &[Bytes], sale: Option<&[Bytes]>) -> StoreResult<Reply> {
    let [
        char_blob,
        char_rev,
        char_index,
        dirty,
        stash_blob,
        stash_rev,
        expected_char_rev,
        char_name,
        dirty_member,
        expected_stash_rev,
        snapshot,
        original,
        updated_stash,
        original_stash,
    ] = fields
    else {
        return Err(ARITY);
    };
    let current_char_rev = blob(db, char_rev)?.unwrap_or(b"0");
    if current_char_rev != expected_char_rev.as_slice()
        || blob(db, char_blob)? != Some(original.as_slice())
    {
        return Ok(Reply::Nil);
    }
    let current_stash_rev = blob(db, stash_rev)?.unwrap_or(b"0");
    if current_stash_rev != expected_stash_rev.as_slice() {
        return Ok(Reply::Nil);
    }
    let stash_matches = if expected_stash_rev == b"0" {
        original_stash.is_empty() && !db.contains_key(stash_blob)
    } else {
        blob(db, stash_blob)? == Some(original_stash.as_slice())
    };
    if !stash_matches {
        return Ok(Reply::Nil);
    }
    for key in [char_index, dirty] {
        members(db, key).map_err(|_| "invalid character save index type")?;
    }
    let next_char_rev = next_revision(current_char_rev)?;
    let next_stash_rev = next_revision(current_stash_rev)?;
    if let Some([soj_key, id, weight, threshold]) = sale {
        soj_sale(
            db,
            std::slice::from_ref(soj_key),
            &[id.clone(), weight.clone(), threshold.clone()],
            false,
        )?;
    }
    db.insert(char_rev.clone(), Value::Blob(next_char_rev.clone()));
    db.insert(char_blob.clone(), Value::Blob(snapshot.clone()));
    db.insert(stash_rev.clone(), Value::Blob(next_stash_rev.clone()));
    db.insert(stash_blob.clone(), Value::Blob(updated_stash.clone()));
    index_set(db, char_index, char_name, true)?;
    index_set(db, dirty, dirty_member, true)?;
    Ok(Reply::Array(vec![
        Reply::Bulk(next_char_rev),
        Reply::Bulk(next_stash_rev),
    ]))
}

fn counter(bytes: &[u8]) -> Option<u32> {
    u32::try_from(number(bytes).ok()?).ok()
}

fn pair_u32(bytes: &[u8]) -> Option<(u32, u32)> {
    let colon = bytes.iter().position(|&b| b == b':')?;
    Some((counter(&bytes[..colon])?, counter(&bytes[colon + 1..])?))
}

fn recorded(ledger: &Ledger, sold: u32, epoch: u32) -> bool {
    ledger.get(sold.to_string().as_bytes()).map(Vec::as_slice)
        == Some(epoch.to_string().as_bytes())
}

#[derive(Default)]
struct SojHead {
    sold: u32,
    epoch: u32,
    progress: u32,
    target: u32,
}

impl SojHead {
    fn read(ledger: &Ledger) -> StoreResult<Self> {
        if ledger.is_empty() {
            return Ok(Self::default());
        }
        let head = ledger.get(b"head".as_slice()).ok_or("missing sale head")?;
        let (sold, epoch) = pair_u32(head).ok_or("invalid sale ledger")?;
        let (progress, target) = ledger
            .get(b"cycle".as_slice())
            .and_then(|cycle| pair_u32(cycle))
            .ok_or("invalid sale ledger")?;
        if sold == 0
            || !recorded(ledger, sold, epoch)
            || (progress == 0 && target != 0)
            || (progress > 0 && progress >= target)
        {
            return Err("invalid sale ledger");
        }
        Ok(Self {
            sold,
            epoch,
            progress,
            target,
        })
    }

    fn advance(&mut self, weight: u32, proposal: u32) -> StoreResult<()> {
        self.sold = self.sold.checked_add(1).ok_or("sale counter exhausted")?;
        if self.target == 0 {
            self.target = proposal;
        }
        let remaining = self.target - self.progress;
        if weight < remaining {
            self.progress += weight;
        } else {
            let excess = weight - remaining;
            self.epoch = self
                .epoch
                .checked_add(1 + excess / proposal)
                .ok_or("sale counter exhausted")?;
            self.progress = excess % proposal;
            self.target = if self.progress == 0 { 0 } else { proposal };
        }
        Ok(())
    }
}

fn sale_fingerprint(args: &[Bytes], receipt: &[u8]) -> Bytes {
    let mut digest = Sha1::new();
    digest.update(&args[2]);
    digest.update(b":");
    digest.update(&args[0]);
    digest.update(format!(
        ":{:x}:{:x}:",
        Sha1::digest(&args[4]),
        Sha1::digest(&args[3])
    ));
    digest.update(receipt);
    format!("{:x}", digest.finalize()).into_bytes()
}

fn soj_sale(db: &mut Db, keys: &[Bytes], args: &[Bytes], with_save: bool) -> StoreResult<Reply> {
    let (key, id, weight, threshold) = match (with_save, keys, args) {
        (false, [key], [id, weight, threshold])
        | (true, [_, _, _, _, key], [_, _, _, _, _, _, id, weight, threshold]) => {
            (key, id, weight, threshold)
        }
        _ => return Err("invalid sale arguments"),
    };
    if id.is_empty()
        || matches!(id.as_slice(), b"head" | b"cycle")
        || id.starts_with(b"save:")
        || id.iter().all(u8::is_ascii_digit)
        || (with_save && keys[..4].contains(key))
    {
        return Err("invalid sale arguments");
    }
    let weight = counter(weight)
        .filter(|&n| n > 0)
        .ok_or("invalid sale weight")?;
    let threshold = counter(threshold)
        .filter(|&n| n > 0)
        .ok_or("invalid sale threshold")?;
    let terms = format!("{weight}:{threshold}:");
    let empty = Ledger::new();
    let ledger = match db.get(key) {
        Some(Value::Hash(fields)) => fields,
        Some(_) => return Err("invalid sale ledger type"),
        None => &empty,
    };
    let receipt = ledger.get(id);
    if !with_save && let Some(receipt) = receipt {
        let cursor = receipt
            .strip_prefix(terms.as_bytes())
            .ok_or("conflicting sale")?;
        return Ok(Reply::Bulk(cursor.to_vec()));
    }

    let mut head = SojHead::read(ledger)?;
    let binding = [b"save:".as_slice(), id].concat();
    if with_save {
        let revision = blob(db, &keys[1])?;
        if let Some(receipt) = receipt {
            let Some(cursor) = receipt.strip_prefix(terms.as_bytes()) else {
                return Ok(Reply::Nil);
            };
            if revision != Some(args[5].as_slice())
                || ledger.get(&binding) != Some(&sale_fingerprint(args, receipt))
                || blob(db, &keys[0])? != Some(args[3].as_slice())
            {
                return Ok(Reply::Nil);
            }
            let (n, epoch) = pair_u32(cursor).ok_or("invalid sale receipt")?;
            if n == 0 || n > head.sold || epoch > head.epoch || !recorded(ledger, n, epoch) {
                return Err("invalid sale receipt");
            }
            return Ok(Reply::Bulk(args[5].clone()));
        }
    }
    if ledger.contains_key(&binding) {
        return Err("missing sale receipt");
    }
    head.advance(weight, threshold)?;
    let sequence = head.sold.to_string().into_bytes();
    if ledger.contains_key(&sequence) {
        return Err("sale sequence already exists");
    }

    let cursor = format!("{}:{}", head.sold, head.epoch).into_bytes();
    let receipt = [terms.as_bytes(), &cursor].concat();
    let result = if with_save {
        match save_character(db, &keys[..4], &args[..5])? {
            saved @ Reply::Bulk(_) => saved,
            other => return Ok(other),
        }
    } else {
        Reply::Bulk(cursor.clone())
    };

    let Value::Hash(ledger) = db
        .entry(key.clone())
        .or_insert_with(|| Value::Hash(Ledger::new()))
    else {
        return Err("invalid sale ledger type");
    };
    if with_save {
        ledger.insert(binding, sale_fingerprint(args, &receipt));
    }
    ledger.insert(b"head".to_vec(), cursor);
    ledger.insert(
        b"cycle".to_vec(),
        format!("{}:{}", head.progress, head.target).into_bytes(),
    );
    ledger.insert(id.clone(), receipt);
    ledger.insert(sequence, head.epoch.to_string().into_bytes());
    Ok(result)
}
