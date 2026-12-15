use std::{io::Write, net::TcpListener, thread};

use super::*;
use crate::realm::store::{encode, tests::expect_store_request};

fn fixture() -> (TcpListener, Store) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let store = Store::new_native(listener.local_addr().unwrap());
    (listener, store)
}

fn image_for(edition: u8) -> Vec<u8> {
    let mut image = vec![0; V105_HEADER_LEN];
    image[4..8].copy_from_slice(&105u32.to_le_bytes());
    image[0x14] = 0x64;
    image[V105_GAME_VERSION_OFFSET] = edition;
    image
}

fn image() -> Vec<u8> {
    image_for(game_version::WARLOCK)
}

#[test]
fn load_fences_the_authenticated_image_and_folds_only_the_stash_account() {
    let (listener, mut store) = fixture();
    let request = encode(&[
        b"D2PAIR.LOAD1",
        b"realmd:charver:ALice/Hero",
        b"realmd:char:ALice:Hero",
        b"realmd:stashver:alice:hcl",
        b"realmd:stash:alice:hcl",
    ]);
    let server = thread::spawn(move || {
        let mut socket = expect_store_request(&listener, &request);
        socket
            .write_all(&encode(&[b"9", &image(), b"3", b"\0\r\n"]))
            .unwrap();
    });
    let stash = store
        .load_pair(b"ALice", b"Hero", 9, &image())
        .unwrap()
        .unwrap();
    assert_eq!(stash.version, 3);
    assert_eq!(stash.bytes, b"\0\r\n");
    server.join().unwrap();

    for (edition, prefix) in [
        (game_version::CLASSIC, "e1:"),
        (game_version::EXPANSION, "e2:"),
        (game_version::WARLOCK, ""),
    ] {
        let mut original = image_for(edition);
        for (flags, name) in [(0, "sc"), (4, "hc"), (64, "scl"), (68, "hcl")] {
            original[0x14] = flags | 0x20;
            let expected = format!("{prefix}{name}");
            assert_eq!(mode(&original).unwrap(), expected.as_bytes());
        }
    }
    for bad_edition in [0u8, 4] {
        assert_eq!(
            mode(&image_for(bad_edition)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let mut truncated = vec![0; 0x30];
    truncated[4..8].copy_from_slice(&105u32.to_le_bytes());
    assert_eq!(mode(&truncated).unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn deleted_character_absent_stash_and_changed_character_are_distinct() {
    let (listener, mut store) = fixture();
    let request = encode(&[
        b"D2PAIR.LOAD1",
        b"realmd:charver:ALice/Hero",
        b"realmd:char:ALice:Hero",
        b"realmd:stashver:alice:hcl",
        b"realmd:stash:alice:hcl",
    ]);
    let server = thread::spawn(move || {
        let mut socket = expect_store_request(&listener, &request);
        socket
            .write_all(b"*4\r\n$-1\r\n$-1\r\n$-1\r\n$-1\r\n")
            .unwrap();
    });
    assert_eq!(
        store.load_pair(b"ALice", b"Hero", 0, &image()).unwrap(),
        None
    );
    server.join().unwrap();

    let original = image();
    let empty = [
        b"*4\r\n$-1\r\n$403\r\n".as_slice(),
        &original,
        b"\r\n$-1\r\n$-1\r\n",
    ]
    .concat();
    let stash = read_pair(&mut empty.as_slice(), 0, &original)
        .unwrap()
        .unwrap();
    assert_eq!(stash.version, 0);
    assert!(stash.bytes.is_empty());
    assert_eq!(
        read_pair(&mut empty.as_slice(), 1, &original).unwrap(),
        None
    );
    let mut changed = original.clone();
    changed[40] = 1;
    assert_eq!(read_pair(&mut empty.as_slice(), 0, &changed).unwrap(), None);
}

#[test]
fn save_stale_and_lost_sale_reply_use_the_exact_paired_commands() {
    for sale in [false, true] {
        let (listener, mut store) = fixture();
        let original = image();
        let mut snapshot = original.clone();
        snapshot[40] = 1;
        let stash = LoadedStash {
            version: if sale { 3 } else { 0 },
            bytes: if sale { b"old\0".to_vec() } else { vec![] },
        };
        let mut args: Vec<&[u8]> = vec![
            b"D2PAIR.SAVE1",
            b"realmd:char:ALice:Hero",
            b"realmd:charver:ALice/Hero",
            b"realmd:chars:ALice",
            b"realmd:dirty",
            b"realmd:stash:alice:hcl",
            b"realmd:stashver:alice:hcl",
            b"9",
            b"Hero",
            b"ALice/Hero",
            if sale { b"3" } else { b"0" },
            &snapshot,
            &original,
            b"new\r\n",
            &stash.bytes,
        ];
        if sale {
            args[0] = b"D2PAIR.SOJ1";
            args.extend_from_slice(&[
                b"realmd:soj:7",
                b"id:000000000000000000000000000000ab",
                b"2",
                b"75",
            ]);
        }
        let request = encode(&args);
        let server = thread::spawn(move || {
            let mut socket = expect_store_request(&listener, &request);
            if sale {
                drop(socket);
                socket = expect_store_request(&listener, &request);
                socket.write_all(b"*2\r\n$2\r\n10\r\n$1\r\n4\r\n").unwrap();
            } else {
                socket.write_all(b"$-1\r\n").unwrap();
            }
        });
        let terms = sale.then_some((
            SojScope {
                expansion: true,
                ladder: true,
                hardcore: true,
            },
            SojSale {
                id: 0xab,
                weight: 2,
                threshold: 75,
            },
        ));
        let outcome = store
            .save_pair(
                b"ALice", b"Hero", 9, &original, &snapshot, &stash, b"new\r\n", terms,
            )
            .unwrap();
        assert_eq!(
            outcome,
            if sale {
                PairSaveOutcome::Stored {
                    character: 10,
                    stash: 4,
                }
            } else {
                PairSaveOutcome::Stale
            }
        );
        server.join().unwrap();
    }
}

#[test]
fn reject_partial_oversized_and_noncanonical_replies() {
    let original = image();
    for tail in [
        b"$-1\r\n$1\r\nx\r\n".as_slice(),
        b"$1\r\n1\r\n$-1\r\n",
        b"$1\r\n0\r\n$1\r\nx\r\n",
        b"$1\r\n1\r\n$0\r\n\r\n",
        b"$2\r\n01\r\n$1\r\nx\r\n",
        b"$19\r\n9223372036854775808\r\n$1\r\nx\r\n",
        b"$1\r\n1\r\n$1048576\r\n",
    ] {
        let frame = [b"*4\r\n$-1\r\n$403\r\n".as_slice(), &original, b"\r\n", tail].concat();
        assert_eq!(
            read_pair(&mut frame.as_slice(), 0, &original)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    let mut oversized = b"*4\r\n$-1\r\n$1048576\r\nbody".as_slice();
    assert!(read_pair(&mut oversized, 0, &original).is_err());
    assert_eq!(oversized, b"body");
    for mut frame in [
        b"*2\r\n$1\r\n2\r\n$1\r\n3\r\n".as_slice(),
        b"*2\r\n$1\r\n1\r\n$1\r\n4\r\n",
        b"*2\r\n$1\r\n1\r\n$-1\r\n",
        b"$1\r\n1\r\n",
        b"-ERR unsupported command\r\n",
    ] {
        assert!(read_outcome(&mut frame, 1, 3).is_err());
    }
}

#[test]
fn truncated_success_is_a_lost_reply_and_wrong_revisions_are_conflicts() {
    let reply = b"*2\r\n$2\r\n10\r\n$1\r\n4\r\n";
    for end in 0..reply.len() {
        assert_eq!(
            read_outcome(&mut &reply[..end], 10, 4).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
    assert_eq!(
        read_outcome(&mut reply.as_slice(), 10, 5)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn invalid_stash_fences_and_mode_changes_fail_before_connecting() {
    let (_, mut store) = fixture();
    let original = image();
    let mut changed = original.clone();
    changed[0x14] ^= 4;
    let mut changed_edition = original.clone();
    changed_edition[V105_GAME_VERSION_OFFSET] = game_version::EXPANSION;
    for (version, bytes, updated, snapshot) in [
        (0, vec![1], vec![2], &original),
        (1, vec![], vec![2], &original),
        (1, vec![1], vec![], &original),
        (1, vec![1], vec![2; 1_048_576], &original),
        (i64::MAX as u64, vec![1], vec![2], &original),
        (1, vec![1], vec![2], &changed),
        (1, vec![1], vec![2], &changed_edition),
    ] {
        let stash = LoadedStash { version, bytes };
        assert_eq!(
            store
                .save_pair(
                    b"ALice", b"Hero", 0, &original, snapshot, &stash, &updated, None
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
