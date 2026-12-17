//! Pure-Rust TLS 1.3 + `bnet-crypt-vm` realm login proof verification gate (wire format v2).
//!
//! When explicitly enabled on a D2GS listener (`serve-realm`, `serve-tcpip`, or `serve-control`),
//! every accepted connection must complete:
//! 1. TLS 1.3 handshake (`ALPN = "d2-realm-proof/1"`, session tickets disabled) via `d2-realm-tls`.
//! 2. Local RFC 5705/8446 exporter derivation (`EXPORTER-Channel-Binding`, 32 bytes).
//! 3. `D2RX` profile negotiation requiring [`d2_gs::d2r::CAP_REALM_PROOF`] (exact match, no downgrade).
//! 4. `0xED` v2 handshake (`ProofChallenge` -> `ProofPresentation` -> `ProofResult`), verified with
//!    `bnet_crypt_vm::Vm::challenge(exporter, ttl)` and `PendingLogin::authorize(&proof, &token, &machine_hash)`.
//! 5. Optional `0xE9..0xEB` mod handshake when [`d2_gs::d2r::CAP_MOD_PROTOCOL`] is also negotiated.
//!
//! # Session, Entitlement, and Ban Policy
//! - **Entitlements:** Trusted exclusively from `bnet_crypt_vm::Login::entitlements` returned by
//!   `PendingLogin::authorize`. Never trusts client-declared flags. Without `ROTW_DLC` (`4`),
//!   RotW games refuse admission with [`ProofStatus::EntitlementMissing`] (at `0xED` when the
//!   listener requires RotW, and at game claim on multi-edition realms), while Classic (edition 1)
//!   and Expansion (edition 2) remain playable.
//! - **Single Active Session per `user_hash`:** Enforced atomically by [`SessionRegistry`]. When an
//!   account already has an active D2GS session for its `user_hash`, newcomers are rejected with
//!   [`ProofStatus::DuplicateIdentity`] until the existing session disconnects and drops its
//!   [`ActiveSessionGuard`].
//! - **Bans:** Keyed by `user_hash: [u8; 32]` via [`BanList`]. Banned hashes are rejected fail-closed.
//! - **Legacy 1.14d Isolation:** When no [`RealmProofGate`] is configured, stock 1.14d and standard
//!   native D2R listeners remain byte-identical with zero probes and zero TLS overhead.

use std::{
    collections::HashSet,
    fs,
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use bnet_crypt_vm::{ROTW_DLC, Vm};
use d2_gs::d2r::{
    CAP_REALM_PROOF, ModManifest, Profile, ProofChallenge, ProofResult, ProofStatus,
    negotiate_server_with_proof_and_mods,
};
use d2_realm_tls::{
    build_tls_server_config, export_server_channel_binding, load_pem_certs, load_pem_private_key,
};
use rustls::{ServerConfig, ServerConnection};

use crate::{host::StopHandle, session::SOCKET_POLL};

/// Default lifetime advertised in `0xED` v2 [`ProofChallenge`] frames and passed to `Vm::challenge`.
pub const DEFAULT_CHALLENGE_TTL_SECS: u16 = 30;

/// Verified identity and entitlements produced by `PendingLogin::authorize`.
///
/// Always derived from the server-side VM authorization result; never populated from client-declared fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedLogin {
    /// Entitlement bitmask returned by `bnet-crypt-vm` (`HD = 1`, `BETA = 2`, `ROTW_DLC = 4`).
    pub entitlements: u32,
    /// Every entitlement name present in the verified token.
    pub entitlement_names: Vec<String>,
    /// Stable 32-byte account hash returned by `bnet-crypt-vm` (session deduplication and ban key).
    pub user_hash: [u8; 32],
}

impl VerifiedLogin {
    /// Returns `true` iff the verified Battle.net token grants the Reign of the Warlock DLC (`ROTW_DLC`).
    pub const fn has_rotw_dlc(&self) -> bool {
        self.entitlements & ROTW_DLC != 0
    }

    /// Returns `true` iff this verified login is allowed to enter a native v105 game of `edition`.
    /// Classic (`1`) and Expansion (`2`) remain playable without `ROTW_DLC`; RotW (`3`) requires it.
    pub const fn allows_native_edition(&self, edition: u8) -> bool {
        edition != d2_save::d2r::game_version::WARLOCK || self.has_rotw_dlc()
    }

    /// Formats `user_hash` as 64 lowercase hexadecimal characters.
    pub fn user_hash_hex(&self) -> String {
        format_user_hash_hex(&self.user_hash)
    }
}

/// Format a 32-byte `user_hash` as 64 lowercase hexadecimal characters.
pub fn format_user_hash_hex(hash: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in hash {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Parse a 64-character hexadecimal `user_hash` string (case-insensitive, surrounding ASCII whitespace trimmed).
pub fn parse_user_hash_hex(raw: &str) -> Result<[u8; 32], String> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 {
        return Err(format!(
            "invalid user_hash hex length {} (expected 64 hex characters)",
            trimmed.len()
        ));
    }
    let bytes = trimmed.as_bytes();
    let mut out = [0u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[idx * 2])
            .ok_or_else(|| format!("invalid hex character in user_hash at byte {}", idx * 2))?;
        let lo = hex_nibble(bytes[idx * 2 + 1])
            .ok_or_else(|| format!("invalid hex character in user_hash at byte {}", idx * 2 + 1))?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Server-side login proof verifier abstraction (implemented by [`EmbeddedVmVerifier`] in production).
pub trait RealmProofVerifier: Send + Sync {
    /// Start a single-use challenge bound to the TLS 1.3 `exporter` and `ttl`, invoking `exchange`
    /// with `(nonce, authorize_fn)`.
    fn run_challenge(
        &self,
        exporter: [u8; 32],
        ttl: Duration,
        exchange: &mut dyn FnMut(
            [u8; 32],
            &mut dyn FnMut(&[u8], &[u8], &[u8]) -> Result<VerifiedLogin, u32>,
        ) -> io::Result<()>,
    ) -> io::Result<()>;
}

/// Production verifier backed by the bundled `bnet-crypt-vm` image (`Vm::embedded()`).
pub struct EmbeddedVmVerifier {
    vm: Vm,
}

impl EmbeddedVmVerifier {
    /// Load the bundled `bnet-crypt-vm` image, optionally overriding its concurrent login limit.
    pub fn new(login_limit: Option<NonZeroUsize>) -> io::Result<Self> {
        let mut vm = Vm::embedded()
            .ok_or_else(|| io::Error::other("failed to load bundled bnet-crypt-vm image"))?;
        if let Some(limit) = login_limit {
            vm.set_login_limit(limit);
        }
        Ok(Self { vm })
    }
}

impl RealmProofVerifier for EmbeddedVmVerifier {
    fn run_challenge(
        &self,
        exporter: [u8; 32],
        ttl: Duration,
        exchange: &mut dyn FnMut(
            [u8; 32],
            &mut dyn FnMut(&[u8], &[u8], &[u8]) -> Result<VerifiedLogin, u32>,
        ) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(mut pending) = self.vm.challenge(exporter, ttl) else {
            return Err(io::Error::other(
                "bnet-crypt-vm could not initialize login challenge",
            ));
        };
        let nonce = pending.nonce();
        let mut authorize = |proof: &[u8], token: &[u8], machine_hash: &[u8]| {
            pending.authorize(proof, token, machine_hash).map(|login| VerifiedLogin {
                entitlements: login.entitlements,
                entitlement_names: login.entitlement_names,
                user_hash: login.user_hash,
            })
        };
        exchange(nonce, &mut authorize)
    }
}

/// Tracks active verified sessions by `user_hash`.
///
/// Policy: at most one active D2GS session per `user_hash`; newcomers arriving while an active
/// session exists are rejected with [`ProofStatus::DuplicateIdentity`].
#[derive(Default)]
pub struct SessionRegistry {
    active: Mutex<HashSet<[u8; 32]>>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Atomically claim the active-session slot for `user_hash`. Returns `None` if already active.
    pub fn try_acquire(self: &Arc<Self>, user_hash: [u8; 32]) -> Option<ActiveSessionGuard> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if active.insert(user_hash) {
            Some(ActiveSessionGuard {
                registry: Arc::clone(self),
                user_hash,
            })
        } else {
            None
        }
    }

    pub fn is_active(&self, user_hash: &[u8; 32]) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(user_hash)
    }

    pub fn active_count(&self) -> usize {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// RAII lease releasing a `user_hash` from [`SessionRegistry`] when its D2GS connection drops.
pub struct ActiveSessionGuard {
    registry: Arc<SessionRegistry>,
    user_hash: [u8; 32],
}

impl ActiveSessionGuard {
    pub const fn user_hash(&self) -> &[u8; 32] {
        &self.user_hash
    }
}

impl Drop for ActiveSessionGuard {
    fn drop(&mut self) {
        let mut active = self.registry.active.lock().unwrap_or_else(|e| e.into_inner());
        active.remove(&self.user_hash);
    }
}

/// Realm ban list keyed by `user_hash: [u8; 32]`.
#[derive(Default)]
pub struct BanList {
    banned: Mutex<HashSet<[u8; 32]>>,
}

impl BanList {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load banned 64-hex `user_hash` entries from a UTF-8 file (one per line; blank lines and
    /// `#` comments are ignored).
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("failed to read realm proof ban list {}: {err}", path.display()),
            )
        })?;
        let mut entries = HashSet::new();
        for (line_no, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let hash = parse_user_hash_hex(line).map_err(|msg| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    format!("{}:{}: {msg}", path.display(), line_no + 1),
                )
            })?;
            entries.insert(hash);
        }
        Ok(Self {
            banned: Mutex::new(entries),
        })
    }

    pub fn ban(&self, user_hash: [u8; 32]) {
        self.banned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(user_hash);
    }

    pub fn unban(&self, user_hash: &[u8; 32]) -> bool {
        self.banned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(user_hash)
    }

    pub fn is_banned(&self, user_hash: &[u8; 32]) -> bool {
        self.banned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(user_hash)
    }

    pub fn len(&self) -> usize {
        self.banned.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Complete server-side TLS 1.3 + `bnet-crypt-vm` v2 proof gate shared across accepted connections.
#[derive(Clone)]
pub struct RealmProofGate {
    tls_config: Arc<ServerConfig>,
    verifier: Arc<dyn RealmProofVerifier>,
    sessions: Arc<SessionRegistry>,
    bans: Arc<BanList>,
    require_rotw_dlc: bool,
    ttl_secs: u16,
}

impl RealmProofGate {
    /// Build a production gate from PEM certificate/key files and the bundled `bnet-crypt-vm` image.
    pub fn from_pem_files(
        cert_path: &Path,
        key_path: &Path,
        bans_path: Option<&Path>,
        require_rotw_dlc: bool,
        ttl_secs: u16,
        login_limit: Option<NonZeroUsize>,
    ) -> io::Result<Self> {
        let certs = load_pem_certs(cert_path)
            .map_err(|msg| io::Error::new(ErrorKind::InvalidInput, msg))?;
        let key = load_pem_private_key(key_path)
            .map_err(|msg| io::Error::new(ErrorKind::InvalidInput, msg))?;
        let tls_config = build_tls_server_config(certs, key)
            .map_err(|msg| io::Error::new(ErrorKind::InvalidInput, msg))?;
        let verifier = Arc::new(EmbeddedVmVerifier::new(login_limit)?);
        let bans = match bans_path {
            Some(path) => Arc::new(BanList::from_file(path)?),
            None => Arc::new(BanList::new()),
        };
        Self::with_verifier(
            tls_config,
            verifier,
            Arc::new(SessionRegistry::new()),
            bans,
            require_rotw_dlc,
            ttl_secs,
        )
    }

    /// Build a gate with explicit TLS config, verifier, session registry, and ban list.
    pub fn with_verifier(
        tls_config: Arc<ServerConfig>,
        verifier: Arc<dyn RealmProofVerifier>,
        sessions: Arc<SessionRegistry>,
        bans: Arc<BanList>,
        require_rotw_dlc: bool,
        ttl_secs: u16,
    ) -> io::Result<Self> {
        if ttl_secs == 0 || ttl_secs > d2_gs::d2r::MAX_PROOF_TTL_SECS {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "realm proof TTL must be between 1 and 300 seconds",
            ));
        }
        Ok(Self {
            tls_config,
            verifier,
            sessions,
            bans,
            require_rotw_dlc,
            ttl_secs,
        })
    }

    /// Return a lightweight clone sharing the same TLS config, VM, session registry, and ban list,
    /// with an updated `require_rotw_dlc` flag (e.g., per hosted game edition in `serve-control`).
    pub fn with_require_rotw_dlc(&self, require_rotw_dlc: bool) -> Self {
        Self {
            tls_config: Arc::clone(&self.tls_config),
            verifier: Arc::clone(&self.verifier),
            sessions: Arc::clone(&self.sessions),
            bans: Arc::clone(&self.bans),
            require_rotw_dlc,
            ttl_secs: self.ttl_secs,
        }
    }

    pub fn sessions(&self) -> &Arc<SessionRegistry> {
        &self.sessions
    }

    pub fn bans(&self) -> &Arc<BanList> {
        &self.bans
    }

    pub const fn require_rotw_dlc(&self) -> bool {
        self.require_rotw_dlc
    }

    /// Authenticate one accepted TCP socket:
    /// 1. Complete TLS 1.3 handshake (`ALPN = "d2-realm-proof/1"`).
    /// 2. Export 32-byte RFC 5705/8446 channel binding.
    /// 3. Negotiate `D2RX` (`CAP_REALM_PROOF`), v2 `0xED` proof, and optional `0xE9..0xEB` mods.
    /// 4. Enforce bans, `require_rotw_dlc`, and single active session per `user_hash`.
    /// 5. Spawn the bidirectional TLS-to-loopback bridge and return the internal `TcpStream`
    ///    ready for `0xAF` greeting, alongside the [`VerifiedLogin`] and [`ActiveSessionGuard`].
    pub(crate) fn authenticate_and_bridge(
        &self,
        socket: TcpStream,
        profile: Profile,
        manifest: &ModManifest,
        stop: &StopHandle,
        deadline: Instant,
    ) -> io::Result<(TcpStream, VerifiedLogin, ActiveSessionGuard)> {
        if !profile.supports(CAP_REALM_PROOF) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "RealmProofGate requires a profile with CAP_REALM_PROOF",
            ));
        }
        let _ = socket.set_nodelay(true);
        socket.set_nonblocking(true)?;
        let mut conn = ServerConnection::new(Arc::clone(&self.tls_config))
            .map_err(|err| io::Error::other(format!("TLS server connection init failed: {err}")))?;

        let mut io_socket = DeadlineSocket {
            socket,
            stop,
            deadline,
        };
        complete_tls_handshake(&mut conn, &mut io_socket)?;
        let exporter = export_server_channel_binding(&conn)?;

        let mut admitted: Option<(VerifiedLogin, ActiveSessionGuard)> = None;
        let ttl = Duration::from_secs(u64::from(self.ttl_secs));
        let require_rotw = self.require_rotw_dlc;
        let sessions = &self.sessions;
        let bans = &self.bans;
        let ttl_secs = self.ttl_secs;

        let negotiation = self.verifier.run_challenge(exporter, ttl, &mut |nonce, authorize| {
            let challenge = ProofChallenge::new(ttl_secs, nonce);
            let mut tls_stream = rustls::Stream::new(&mut conn, &mut io_socket);
            negotiate_server_with_proof_and_mods(
                &mut tls_stream,
                profile,
                &challenge,
                |pres| match authorize(&pres.proof, &pres.token, &pres.machine_hash) {
                    Err(vm_status) => ProofResult::from_vm_status(vm_status),
                    Ok(login) => {
                        if bans.is_banned(&login.user_hash) {
                            return ProofResult::rejected(
                                ProofStatus::InvalidProof,
                                "account is banned from this realm",
                            );
                        }
                        if require_rotw && !login.has_rotw_dlc() {
                            return ProofResult::rejected(
                                ProofStatus::EntitlementMissing,
                                "Reign of the Warlock DLC entitlement required",
                            );
                        }
                        match sessions.try_acquire(login.user_hash) {
                            Some(guard) => {
                                admitted = Some((login, guard));
                                ProofResult::accepted()
                            }
                            None => ProofResult::rejected(
                                ProofStatus::DuplicateIdentity,
                                "account already has an active session",
                            ),
                        }
                    }
                },
                manifest,
            )
            .map(|_| ())
        });

        if let Err(err) = negotiation {
            conn.send_close_notify();
            let _ = flush_tls_writes(&mut conn, &mut io_socket);
            return Err(err);
        }

        let Some((login, guard)) = admitted else {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "realm proof accepted without verified login state",
            ));
        };

        let ext_socket = io_socket.socket;
        let app_socket = spawn_tls_bridge(conn, ext_socket, stop.clone())?;
        Ok((app_socket, login, guard))
    }
}

struct DeadlineSocket<'a> {
    socket: TcpStream,
    stop: &'a StopHandle,
    deadline: Instant,
}

impl DeadlineSocket<'_> {
    fn poll(
        &mut self,
        mut op: impl FnMut(&mut TcpStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            if self.stop.is_requested() {
                return Err(ErrorKind::ConnectionAborted.into());
            }
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            match op(&mut self.socket) {
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(SOCKET_POLL.min(remaining));
                }
                result => return result,
            }
        }
    }
}

impl Read for DeadlineSocket<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.poll(|s| s.read(buf))
    }
}

impl Write for DeadlineSocket<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.poll(|s| s.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn complete_tls_handshake(
    conn: &mut ServerConnection,
    socket: &mut DeadlineSocket<'_>,
) -> io::Result<()> {
    while conn.is_handshaking() {
        while conn.wants_write() {
            conn.write_tls(socket)?;
        }
        if !conn.is_handshaking() {
            break;
        }
        if conn.wants_read() {
            let n = conn.read_tls(socket)?;
            if n == 0 {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "EOF during TLS 1.3 handshake",
                ));
            }
            conn.process_new_packets()
                .map_err(|err| io::Error::new(ErrorKind::InvalidData, format!("TLS error: {err}")))?;
        }
    }
    flush_tls_writes(conn, socket)
}

fn flush_tls_writes(conn: &mut ServerConnection, socket: &mut DeadlineSocket<'_>) -> io::Result<()> {
    while conn.wants_write() {
        conn.write_tls(socket)?;
    }
    socket.flush()
}

/// Create a connected loopback TCP pair `(bridge_end, app_end)` and spawn the TLS pump thread.
fn spawn_tls_bridge(
    conn: ServerConnection,
    ext_socket: TcpStream,
    stop: StopHandle,
) -> io::Result<TcpStream> {
    let pair_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let pair_addr = pair_listener.local_addr()?;
    let app_end = TcpStream::connect(pair_addr)?;
    let (bridge_end, _) = pair_listener.accept()?;
    let _ = app_end.set_nodelay(true);
    let _ = bridge_end.set_nodelay(true);
    ext_socket.set_nonblocking(true)?;
    bridge_end.set_nonblocking(true)?;

    thread::Builder::new()
        .name("d2r-tls-bridge".into())
        .spawn(move || {
            pump_tls_loop(conn, ext_socket, bridge_end, stop);
        })?;
    Ok(app_end)
}

fn pump_tls_loop(
    mut conn: ServerConnection,
    mut ext: TcpStream,
    mut local: TcpStream,
    stop: StopHandle,
) {
    let mut pending_to_local: Vec<u8> = Vec::new();
    let mut pending_to_local_off: usize = 0;
    let mut ext_eof = false;
    let mut local_eof = false;
    let mut close_sent = false;
    let mut plain_buf = [0u8; 8192];

    loop {
        let mut progress = false;

        // 1. Drain TLS ciphertext from the external client socket.
        if !ext_eof {
            match conn.read_tls(&mut ext) {
                Ok(0) => {
                    ext_eof = true;
                    progress = true;
                }
                Ok(_) => {
                    progress = true;
                    if conn.process_new_packets().is_err() {
                        break;
                    }
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(_) => break,
            }
        }

        // 2. Drain decrypted plaintext from rustls into `pending_to_local`.
        if pending_to_local_off == pending_to_local.len() {
            pending_to_local.clear();
            pending_to_local_off = 0;
            loop {
                match conn.reader().read(&mut plain_buf) {
                    Ok(0) => {
                        ext_eof = true;
                        progress = true;
                        break;
                    }
                    Ok(n) => {
                        pending_to_local.extend_from_slice(&plain_buf[..n]);
                        progress = true;
                        if pending_to_local.len() >= 32 * 1024 {
                            break;
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        ext_eof = true;
                        break;
                    }
                }
            }
        }

        // 3. Flush decrypted plaintext to the local D2GS socket.
        if pending_to_local_off < pending_to_local.len() {
            match local.write(&pending_to_local[pending_to_local_off..]) {
                Ok(0) => break,
                Ok(n) => {
                    pending_to_local_off += n;
                    progress = true;
                    if pending_to_local_off == pending_to_local.len() {
                        pending_to_local.clear();
                        pending_to_local_off = 0;
                    }
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(_) => break,
            }
        } else if ext_eof {
            let _ = local.shutdown(Shutdown::Write);
        }

        // 4. Read plaintext D2GS responses from the local socket and encrypt into rustls.
        if !local_eof {
            match local.read(&mut plain_buf) {
                Ok(0) => {
                    local_eof = true;
                    if !close_sent {
                        conn.send_close_notify();
                        close_sent = true;
                    }
                    progress = true;
                }
                Ok(n) => {
                    if conn.writer().write_all(&plain_buf[..n]).is_err() {
                        break;
                    }
                    progress = true;
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(_) => {
                    local_eof = true;
                    if !close_sent {
                        conn.send_close_notify();
                        close_sent = true;
                    }
                }
            }
        }

        // 5. Flush encrypted TLS ciphertext to the external client socket.
        while conn.wants_write() {
            match conn.write_tls(&mut ext) {
                Ok(0) => {
                    local_eof = true;
                    ext_eof = true;
                    break;
                }
                Ok(_) => {
                    progress = true;
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                    break;
                }
                Err(_) => {
                    local_eof = true;
                    ext_eof = true;
                    break;
                }
            }
        }

        if local_eof && !conn.wants_write() {
            let _ = ext.shutdown(Shutdown::Write);
            if ext_eof && pending_to_local_off == pending_to_local.len() {
                break;
            }
            if ext_eof || stop.is_requested() {
                break;
            }
        }
        if ext_eof && local_eof && !conn.wants_write() && pending_to_local_off == pending_to_local.len() {
            break;
        }
        if !progress {
            if stop.is_requested() && local_eof && !conn.wants_write() {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
    let _ = local.shutdown(Shutdown::Both);
    let _ = ext.shutdown(Shutdown::Both);
}
