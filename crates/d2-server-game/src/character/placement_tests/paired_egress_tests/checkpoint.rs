//! Test the 8192-frame checkpoint over TCP. After advancing the game frame, the host checks for
//! timeouts before saving. A timeout skips that pass's checkpoint. Both players stay connected
//! after a successful save.

use super::*;

#[test]
fn prepared_pair_saves_both_players_on_game_frame_8192() {
    const SENTINEL: &[u8] = b"not yet saved";
    let data = authored_partition_archives([4, 1]);
    let paths = write_saves(data.path());
    with_host(data.path(), &paths, |host| {
        let [mut first, mut second] = join_pair(host);
        // The host loaded both saves; replace them so that only a later write changes them.
        for path in &paths {
            fs::write(path, SENTINEL).unwrap();
        }
        let mut frame = 0;
        let mut keepalive = 100;
        while frame < 0x1fff {
            frame = host.step();
            // Keep both clients active and drain their sockets. Schedule the next keepalive from
            // the current frame because a Pong may take extra frames.
            if frame >= keepalive && frame < 0x1f00 {
                for peer in [&mut first, &mut second] {
                    host.ping(peer);
                }
                keepalive = frame + 100;
            }
        }
        // Checkpoint writes finish before the frame report. Check both the files and the
        // save reports while the clock is still one frame short of the checkpoint.
        for path in &paths {
            assert_eq!(fs::read(path).unwrap(), SENTINEL, "saved before frame 8192");
        }
        assert_eq!(host.saves.try_recv().ok(), None, "a checkpoint before frame 8192");
        assert_eq!(host.step(), 0x2000);
        // Frame 0x2001 begins only after the whole 0x2000 pass, save included.
        assert_eq!(host.step(), 0x2001);
        assert_eq!(host.saves.try_iter().collect::<Vec<_>>(), [0x2000]);
        for (seat, path) in paths.iter().enumerate() {
            let saved = fs::read(path).unwrap();
            assert_eq!(saved[..4], 0xaa55_aa55u32.to_le_bytes(), "seat {seat}");
            let name = NAMES[seat].as_bytes();
            assert_eq!(&saved[20..20 + name.len()], name, "seat {seat}");
        }
        // Both players stay in the game.
        for peer in [&mut first, &mut second] {
            host.ping(peer);
        }
    });
}
