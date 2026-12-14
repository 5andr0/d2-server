//! One process per operation. The only state passed from creation to inspection is stdout.

#[path = "native_fixture.rs"]
#[allow(dead_code, reason = "The one-shot commands do not negotiate a socket profile")]
mod fixture;

use std::{
    io::{Read, Write},
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use d2_save::d2r::{D2rError, D2rSave};
use d2_server::{character::native_load::NativeAdmission, save_transfer::UploadGameSpec};
use serde_json::{Value, json};

const CREATE: &str = "create-realm-character";
const INSPECT: &str = "inspect-realm-character";

fn drain(mut pipe: impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes).unwrap();
    bytes
}

fn run(path: &Path, operation: &str, input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-server"))
        .args([operation, "--d2r", "--data-dir"])
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    thread::scope(|scope| {
        // Close stdin at EOF and drain both pipes while the deadline is active.
        let writer = scope.spawn(move || stdin.write_all(input));
        let out = scope.spawn(move || drain(stdout));
        let err = scope.spawn(move || drain(stderr));
        let deadline = Instant::now() + super::HOST_STARTUP_TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{operation} timed out for {}", path.display());
            }
            thread::sleep(Duration::from_millis(10));
        };
        writer.join().unwrap().unwrap();
        Output {
            status,
            stdout: out.join().unwrap(),
            stderr: err.join().unwrap(),
        }
    })
}

fn success(path: &Path, operation: &str, input: &[u8]) -> Vec<u8> {
    let output = run(path, operation, input);
    assert!(
        output.status.success(),
        "{operation} failed for {} ({}): {}",
        path.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn reject(path: &Path, operation: &str, input: &[u8], case: &str) {
    let output = run(path, operation, input);
    assert!(
        matches!(output.status.code(), Some(code) if code != 0),
        "{operation} returned {} for {case}",
        output.status
    );
    assert!(output.stdout.is_empty(), "{operation} emitted stdout for {case}");
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(!diagnostic.trim().is_empty(), "{operation} gave no diagnostic for {case}");
    assert!(!diagnostic.contains("panicked at"), "{operation} crashed for {case}: {diagnostic}");
}

fn inspect(path: &Path, bytes: &[u8], save: &D2rSave, flags: u8, difficulty: u8, act: Option<u8>) {
    let output = success(path, INSPECT, bytes);
    let summary: Value = serde_json::from_slice(&output).expect("one JSON object on stdout");
    let header = &save.head.header;
    assert_eq!(
        summary,
        json!({
            "version": 105, "edition": 3, "name": save.name(), "class": save.class(),
            "level": save.level(), "flags": flags, "progression": header.progression,
            "max_difficulty": difficulty, "act": act,
            "appearance": &header.component[..11], "colors": &header.comp_color[..11],
        })
    );
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_realm_character_commands() {
    let paths = fixture::native_paths();
    assert!(!paths.is_empty(), "configure a native D2R data root");
    for path in &paths {
        let (_, tables) = fixture::native_tables(path);
        for (name, class, hardcore, ladder, flags) in [
            ("MyHero", 7, false, false, 0x20),
            ("Star-born", 0, true, true, 0x64),
        ] {
            let request = json!({"name": name, "class": class, "hardcore": hardcore, "ladder": ladder});
            let bytes = success(path, CREATE, &serde_json::to_vec(&request).unwrap());
            assert_eq!(bytes.get(..4), Some([0x55, 0xaa, 0x55, 0xaa].as_slice()), "stdout must begin with the save");
            let game = UploadGameSpec {
                char_name: name,
                expansion: true,
                hardcore,
                difficulty: 0,
                ladder,
                is_bnet: true,
            };
            let admitted = NativeAdmission::from_network_save(&bytes, &game, 3, &tables)
                .unwrap()
                .unwrap();
            let save = admitted.save();
            assert_eq!((save.version(), save.game_version()), (105, 3));
            assert_eq!(save.name(), name);
            assert_eq!((save.class(), save.level(), save.head.header.progression), (class, 1, 0));
            assert_eq!(save.head.header.status, flags & !0x20);
            assert!(!save.items.player.items.is_empty());
            assert!(save.items.trailing.is_empty());
            inspect(path, &bytes, save, flags, 0, Some(0));
        }

        // The edition supplies expansion. Preserve death and ladder, omit unrelated status bits.
        let mut saved = fixture::initialized_character("Miasma", 7);
        saved.items.trailing.clear();
        let header = &mut saved.head.header;
        header.status = 0x80 | 0x40 | 0x08;
        header.progression = 10;
        header.town = vec![0, 0, 0x84];
        header.component[10] = 3;
        header.comp_color[10] = 17;
        let bytes = saved.encode_native(tables.save_tables()).unwrap();
        inspect(path, &bytes, &saved, 0x68, 2, Some(4));
        saved.head.header.town[2] = 4;
        let mut bytes = saved.encode_native(tables.save_tables()).unwrap();
        inspect(path, &bytes, &saved, 0x68, 2, None);

        bytes[12] ^= 1;
        assert!(matches!(
            D2rSave::parse_native(&bytes, tables.save_tables()),
            Err(D2rError::Checksum { .. })
        ));
        reject(path, INSPECT, &bytes, "bad checksum");
        // Keep a valid header and checksum while cutting the required final section short.
        bytes.pop();
        super::finalize_character_save(&mut bytes);
        reject(path, INSPECT, &bytes, "incomplete native save");
        reject(path, INSPECT, &super::character_save().0, "legacy save");
        reject(path, CREATE, br#"["MyHero",7,false,false]"#, "positional request");
        reject(path, CREATE, br#"{"name":"MyHero","class":7,"hardcore":false,"ladder":false,"act":4}"#, "unknown field");
        reject(path, CREATE, br#"{"name":"MyHero","class":7,"class":1,"hardcore":false,"ladder":false}"#, "repeated field");
        reject(
            path,
            CREATE,
            br#"{"name":"MyHero","class":8,"hardcore":false,"ladder":false}"#,
            "unsupported class",
        );
        reject(
            path,
            CREATE,
            br#"{"name":"MyHero","class":7,"hardcore":false,"ladder":false}
{}"#,
            "second request",
        );
    }
}
