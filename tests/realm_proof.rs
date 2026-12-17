//! Integration tests for the TLS 1.3 + `bnet-crypt-vm` v2 realm login proof gate.

use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

use bnet_crypt_vm::{
    HD, ROTW_DLC, STATUS_BUSY, STATUS_EXPIRED, STATUS_INVALID_SIGNATURE, STATUS_WRONG_GAME_ID,
};
use d2_gs::{
    d2gs_messages::{ClientMessage, c2s},
    d2r::{
        MACHINE_HASH_SIZE, PROOF_ACTION_PRESENTATION, PROOF_OPCODE, PROOF_SIZE, Profile,
        ProofChallenge, ProofNegotiationError, ProofPresentation, ProofResult, ProofStatus,
        REALM_PROOF_ALPN, SESSION_EXPIRED_MESSAGE, negotiate_client_with_proof,
    },
};
use d2_realm_tls::{
    EphemeralServerIdentity, build_tls_client_config, build_tls_server_config,
    export_client_channel_binding, server_name,
};
use d2_server::{
    host::StopHandle,
    multi_peer::{self, RealmLogon},
    realm_proof::{
        BanList, DEFAULT_CHALLENGE_TTL_SECS, EmbeddedVmVerifier, RealmProofGate,
        RealmProofVerifier, SessionRegistry, VerifiedLogin, format_user_hash_hex,
        parse_user_hash_hex,
    },
    transport::Compression,
};
use rustls::{ClientConfig, ClientConnection, StreamOwned};

type MockAuthResult = Result<VerifiedLogin, u32>;

struct ScriptedVerifier {
    response: Mutex<Box<dyn FnMut([u8; 32], [u8; 32], &[u8], &[u8], &[u8]) -> MockAuthResult + Send>>,
}

impl ScriptedVerifier {
    fn fixed(result: MockAuthResult) -> Arc<Self> {
        Arc::new(Self {
            response: Mutex::new(Box::new(move |_exporter, _nonce, _proof, _token, _mh| {
                result.clone()
            })),
        })
    }

    fn with_fn(
        f: impl FnMut([u8; 32], [u8; 32], &[u8], &[u8], &[u8]) -> MockAuthResult + Send + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            response: Mutex::new(Box::new(f)),
        })
    }
}

impl RealmProofVerifier for ScriptedVerifier {
    fn run_challenge(
        &self,
        exporter: [u8; 32],
        _ttl: Duration,
        exchange: &mut dyn FnMut(
            [u8; 32],
            &mut dyn FnMut(&[u8], &[u8], &[u8]) -> MockAuthResult,
        ) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut nonce = [0u8; 32];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("entropy failure"))?;
        let mut called = false;
        let mut authorize = |proof: &[u8], token: &[u8], mh: &[u8]| {
            if called {
                return Err(bnet_crypt_vm::STATUS_INVALID);
            }
            called = true;
            let mut guard = self.response.lock().unwrap();
            (guard)(exporter, nonce, proof, token, mh)
        };
        exchange(nonce, &mut authorize)
    }
}

struct TestServer {
    addr: std::net::SocketAddr,
    client_tls: Arc<ClientConfig>,
    identity: EphemeralServerIdentity,
    stop: StopHandle,
    logons: Receiver<RealmLogon>,
    handle: Option<thread::JoinHandle<io::Result<()>>>,
}

impl TestServer {
    fn start(
        verifier: Arc<dyn RealmProofVerifier>,
        sessions: Arc<SessionRegistry>,
        bans: Arc<BanList>,
        require_rotw_dlc: bool,
    ) -> Self {
        let identity = EphemeralServerIdentity::generate("localhost").unwrap();
        let server_tls = build_tls_server_config(
            vec![identity.cert_der.clone()],
            identity.private_key_der(),
        )
        .unwrap();
        let client_tls = build_tls_client_config(
            std::slice::from_ref(&identity.cert_der),
            &[REALM_PROOF_ALPN],
        )
        .unwrap();
        let gate = Arc::new(
            RealmProofGate::with_verifier(
                server_tls,
                verifier,
                sessions,
                bans,
                require_rotw_dlc,
                DEFAULT_CHALLENGE_TTL_SECS,
            )
            .unwrap(),
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = StopHandle::default();
        let stop_router = stop.clone();
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let mut route = |logon: RealmLogon| tx.send(logon).map_err(|err| err.0);
            multi_peer::route_realm_logons_with_proof(
                listener,
                Compression::Raw,
                None,
                8,
                &stop_router,
                Some(Profile::extended_114d_proof()),
                Some(gate),
                &mut route,
            )
        });
        Self {
            addr,
            client_tls,
            identity,
            stop,
            logons: rx,
            handle: Some(handle),
        }
    }

    fn connect_tls(&self) -> (StreamOwned<ClientConnection, TcpStream>, [u8; 32]) {
        let tcp = TcpStream::connect(self.addr).unwrap();
        tcp.set_nodelay(true).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let conn = ClientConnection::new(
            Arc::clone(&self.client_tls),
            server_name("localhost").unwrap(),
        )
        .unwrap();
        let mut tls = StreamOwned::new(conn, tcp);
        tls.conn.complete_io(&mut tls.sock).unwrap();
        let cb = export_client_channel_binding(&tls.conn).unwrap();
        (tls, cb)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.request_stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn sample_presentation() -> ProofPresentation {
    ProofPresentation::new(
        vec![0x5Au8; PROOF_SIZE],
        vec![0x3Cu8; 128],
        [0x11u8; MACHINE_HASH_SIZE],
    )
}

#[test]
fn embedded_vm_loads_and_rejects_bogus_proof() {
    let verifier = EmbeddedVmVerifier::new(None).unwrap();
    let exporter = [0x42u8; 32];
    let mut got_nonce = None;
    let mut auth_err = None;
    verifier
        .run_challenge(exporter, Duration::from_secs(30), &mut |nonce, authorize| {
            got_nonce = Some(nonce);
            let res = authorize(&[0u8; PROOF_SIZE], &[1u8; 64], &[2u8; MACHINE_HASH_SIZE]);
            auth_err = res.err();
            // Second use of the same PendingLogin must fail with STATUS_INVALID.
            let second = authorize(&[0u8; PROOF_SIZE], &[1u8; 64], &[2u8; MACHINE_HASH_SIZE]);
            assert_eq!(second, Err(bnet_crypt_vm::STATUS_INVALID));
            Ok(())
        })
        .unwrap();
    assert_ne!(got_nonce.unwrap(), [0u8; 32]);
    assert!(matches!(
        auth_err,
        Some(STATUS_INVALID_SIGNATURE | bnet_crypt_vm::STATUS_INVALID)
    ));
}

#[test]
fn tls13_v2_proof_end_to_end_accepts_and_bridges_d2gs_logon() {
    let observed_cb = Arc::new(Mutex::new(None));
    let observed_cb_srv = Arc::clone(&observed_cb);
    let user_hash = [0x77u8; 32];
    let verifier = ScriptedVerifier::with_fn(move |exporter, _nonce, proof, token, mh| {
        assert_eq!(proof.len(), PROOF_SIZE);
        assert_eq!(token, &[0x3Cu8; 128]);
        assert_eq!(mh, &[0x11u8; MACHINE_HASH_SIZE]);
        *observed_cb_srv.lock().unwrap() = Some(exporter);
        Ok(VerifiedLogin {
            entitlements: HD | ROTW_DLC,
            entitlement_names: vec!["D2R".into(), "RotW".into()],
            user_hash,
        })
    });
    let sessions = Arc::new(SessionRegistry::new());
    let server = TestServer::start(
        verifier,
        Arc::clone(&sessions),
        Arc::new(BanList::new()),
        true,
    );

    let (mut tls, client_cb) = server.connect_tls();
    let challenge = negotiate_client_with_proof(
        &mut tls,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .expect("v2 proof handshake must succeed");
    assert_eq!(challenge.ttl_secs, DEFAULT_CHALLENGE_TTL_SECS);
    assert_eq!(*observed_cb.lock().unwrap(), Some(client_cb));
    assert!(sessions.is_active(&user_hash));

    // Server sends standard 0xAF compression greeting immediately after 0xED acceptance.
    let mut greeting = [0u8; 2];
    tls.read_exact(&mut greeting).unwrap();
    assert_eq!(greeting, [0xAF, 0x00]);

    // Send a 0x68 JoinGame over the TLS 1.3 stream and confirm routing works.
    let mut name = [0u8; 16];
    name[..5].copy_from_slice(b"Scout");
    let join = ClientMessage::JoinGame(c2s::JoinGame {
        token: 42,
        game_id: 42,
        class_id: 1,
        version: 14,
        product_constant: 0,
        join_constant: 0,
        locale: 0,
        client_name: name.to_vec(),
    });
    tls.write_all(&join.encode()).unwrap();
    tls.flush().unwrap();

    let logon = server
        .logons
        .recv_timeout(Duration::from_secs(5))
        .expect("routed RealmLogon must arrive");
    assert_eq!(logon.game_id(), 42);
    drop(logon);
    drop(tls);
}

#[test]
fn v1_presentation_is_refused_with_version_mismatch_and_zero_fallback() {
    let verifier = ScriptedVerifier::fixed(Ok(VerifiedLogin {
        entitlements: HD | ROTW_DLC,
        entitlement_names: Vec::new(),
        user_hash: [0x11u8; 32],
    }));
    let server = TestServer::start(
        verifier,
        Arc::new(SessionRegistry::new()),
        Arc::new(BanList::new()),
        false,
    );

    let (mut tls, _cb) = server.connect_tls();
    let profile = Profile::extended_114d_proof();
    let mut hello = [0u8; d2_gs::d2r::PROFILE_LEN];
    tls.read_exact(&mut hello).unwrap();
    let select = profile.select(&hello).unwrap();
    tls.write_all(&select).unwrap();
    tls.flush().unwrap();
    let mut result_block = [0u8; d2_gs::d2r::PROFILE_LEN];
    tls.read_exact(&mut result_block).unwrap();
    profile.accepted(&result_block).unwrap();

    let _challenge = ProofChallenge::read_from(&mut tls).unwrap();
    // Send a format v1 presentation prefix.
    tls.write_all(&[PROOF_OPCODE, PROOF_ACTION_PRESENTATION, 1, 0])
        .unwrap();
    tls.flush().unwrap();

    let res = ProofResult::read_from(&mut tls).unwrap();
    assert_eq!(res.status, ProofStatus::VersionMismatch);
    // Connection must close with no fallback greeting.
    let mut extra = [0u8; 1];
    assert!(matches!(tls.read(&mut extra), Ok(0) | Err(_)));
}

#[test]
fn vm_status_codes_map_to_expected_proof_statuses() {
    let cases = [
        (STATUS_EXPIRED, ProofStatus::SessionExpired, Some(SESSION_EXPIRED_MESSAGE)),
        (STATUS_BUSY, ProofStatus::Busy, None),
        (STATUS_WRONG_GAME_ID, ProofStatus::EntitlementMissing, None),
        (STATUS_INVALID_SIGNATURE, ProofStatus::InvalidProof, None),
    ];
    for (vm_status, expected_status, expected_detail) in cases {
        let verifier = ScriptedVerifier::fixed(Err(vm_status));
        let server = TestServer::start(
            verifier,
            Arc::new(SessionRegistry::new()),
            Arc::new(BanList::new()),
            false,
        );
        let (mut tls, _cb) = server.connect_tls();
        let err = negotiate_client_with_proof(
            &mut tls,
            Profile::extended_114d_proof(),
            |_ch| Ok(sample_presentation()),
        )
        .unwrap_err();
        let ProofNegotiationError::Rejected(result) = err else {
            panic!("expected ProofNegotiationError::Rejected for VM status {vm_status}, got {err:?}");
        };
        assert_eq!(result.status, expected_status);
        if let Some(detail) = expected_detail {
            assert_eq!(result.detail, detail);
        }
    }
}

#[test]
fn entitlement_policy_refuses_rotw_without_dlc_and_allows_classic_and_expansion() {
    let non_dlc = VerifiedLogin {
        entitlements: HD,
        entitlement_names: vec!["D2R".into()],
        user_hash: [0x22u8; 32],
    };
    assert!(!non_dlc.has_rotw_dlc());
    assert!(non_dlc.allows_native_edition(1));
    assert!(non_dlc.allows_native_edition(2));
    assert!(!non_dlc.allows_native_edition(3));

    // RotW-requiring server refuses non-DLC login with ProofStatus::EntitlementMissing.
    let rotw_server = TestServer::start(
        ScriptedVerifier::fixed(Ok(non_dlc.clone())),
        Arc::new(SessionRegistry::new()),
        Arc::new(BanList::new()),
        true,
    );
    let (mut tls, _) = rotw_server.connect_tls();
    let err = negotiate_client_with_proof(
        &mut tls,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        ProofNegotiationError::Rejected(ref r) if r.status == ProofStatus::EntitlementMissing
    ));

    // Classic/Expansion-capable server accepts the same non-DLC login cleanly.
    let non_rotw_server = TestServer::start(
        ScriptedVerifier::fixed(Ok(non_dlc)),
        Arc::new(SessionRegistry::new()),
        Arc::new(BanList::new()),
        false,
    );
    let (mut tls2, _) = non_rotw_server.connect_tls();
    negotiate_client_with_proof(
        &mut tls2,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .expect("Classic/Expansion login without ROTW_DLC must be accepted");
}

#[test]
fn duplicate_identity_rejects_newcomer_until_first_session_disconnects() {
    let user_hash = [0xAAu8; 32];
    let login = VerifiedLogin {
        entitlements: HD | ROTW_DLC,
        entitlement_names: Vec::new(),
        user_hash,
    };
    let sessions = Arc::new(SessionRegistry::new());
    let server = TestServer::start(
        ScriptedVerifier::fixed(Ok(login)),
        Arc::clone(&sessions),
        Arc::new(BanList::new()),
        false,
    );

    // First session succeeds and stays open.
    let (mut tls1, _) = server.connect_tls();
    negotiate_client_with_proof(
        &mut tls1,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .unwrap();
    let mut greeting = [0u8; 2];
    tls1.read_exact(&mut greeting).unwrap();
    assert_eq!(greeting, [0xAF, 0x00]);
    assert_eq!(sessions.active_count(), 1);

    // Second concurrent session with the same user_hash is rejected with DuplicateIdentity.
    let (mut tls2, _) = server.connect_tls();
    let err = negotiate_client_with_proof(
        &mut tls2,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        ProofNegotiationError::Rejected(ref r) if r.status == ProofStatus::DuplicateIdentity
    ));

    // Close first session; wait briefly for admission reader to observe EOF and release the guard.
    drop(tls1);
    for _ in 0..50 {
        if !sessions.is_active(&user_hash) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!sessions.is_active(&user_hash));

    // Third session with the same user_hash now succeeds cleanly.
    let (mut tls3, _) = server.connect_tls();
    negotiate_client_with_proof(
        &mut tls3,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .expect("reconnect after first session disconnects must succeed");
}

#[test]
fn ban_list_by_user_hash_rejects_banned_and_allows_unbanned() {
    let user_hash = [0xDEu8; 32];
    let hex = format_user_hash_hex(&user_hash);
    assert_eq!(parse_user_hash_hex(&hex).unwrap(), user_hash);

    let tmp = tempfile::NamedTempFile::new().unwrap();
    writeln!(tmp.as_file(), "# Banned realm accounts\n\n{hex}  # abuse\n").unwrap();
    let bans = Arc::new(BanList::from_file(tmp.path()).unwrap());
    assert!(bans.is_banned(&user_hash));

    let server = TestServer::start(
        ScriptedVerifier::fixed(Ok(VerifiedLogin {
            entitlements: HD | ROTW_DLC,
            entitlement_names: Vec::new(),
            user_hash,
        })),
        Arc::new(SessionRegistry::new()),
        Arc::clone(&bans),
        false,
    );

    let (mut tls1, _) = server.connect_tls();
    let err = negotiate_client_with_proof(
        &mut tls1,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        ProofNegotiationError::Rejected(ref r) if r.status == ProofStatus::InvalidProof
    ));

    assert!(bans.unban(&user_hash));
    let (mut tls2, _) = server.connect_tls();
    negotiate_client_with_proof(
        &mut tls2,
        Profile::extended_114d_proof(),
        |_ch| Ok(sample_presentation()),
    )
    .expect("unbanned user_hash must be accepted");
}

#[test]
fn wrong_alpn_and_cleartext_fail_closed_and_stock_114d_is_unchanged() {
    let server = TestServer::start(
        ScriptedVerifier::fixed(Ok(VerifiedLogin {
            entitlements: HD,
            entitlement_names: Vec::new(),
            user_hash: [0x33u8; 32],
        })),
        Arc::new(SessionRegistry::new()),
        Arc::new(BanList::new()),
        false,
    );

    // 1. Wrong ALPN rejected.
    let bad_alpn_cfg = build_tls_client_config(
        std::slice::from_ref(&server.identity.cert_der),
        &[b"wrong-alpn/1"],
    )
    .unwrap();
    let tcp = TcpStream::connect(server.addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let conn = ClientConnection::new(bad_alpn_cfg, server_name("localhost").unwrap()).unwrap();
    let mut tls = StreamOwned::new(conn, tcp);
    let mut b = [0u8; 1];
    assert!(tls.read(&mut b).is_err() || export_client_channel_binding(&tls.conn).is_err());

    // 2. Raw cleartext D2RX rejected without cleartext fallback.
    let mut raw = TcpStream::connect(server.addr).unwrap();
    raw.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let _ = raw.write_all(b"D2RX\x01\x00\x01\x00");
    let mut resp = [0u8; 2];
    if let Ok(n) = raw.read(&mut resp) {
        assert_ne!(&resp[..n], &[0xAF, 0x00]);
    }

    // 3. Stock 1.14d route_realm_logons (no proof) still sends raw 0xAF immediately.
    let stock_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let stock_addr = stock_listener.local_addr().unwrap();
    let stock_stop = StopHandle::default();
    let stock_stop_bg = stock_stop.clone();
    let stock_handle = thread::spawn(move || {
        let mut route = |logon: RealmLogon| Err(logon);
        multi_peer::route_realm_logons(
            stock_listener,
            Compression::Raw,
            None,
            4,
            &stock_stop_bg,
            &mut route,
        )
    });
    let mut stock_client = TcpStream::connect(stock_addr).unwrap();
    stock_client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut stock_greeting = [0u8; 2];
    stock_client.read_exact(&mut stock_greeting).unwrap();
    assert_eq!(stock_greeting, [0xAF, 0x00]);
    drop(stock_client);
    stock_stop.request_stop();
    stock_handle.join().unwrap().unwrap();
}
