//! The walker's status packets (0x96, 0x95 and 0x18) end with position and velocity. Each velocity
//! byte is the low byte of position minus the corresponding path target byte, wrapping at 256.
//! Arrival preserves the target, so both velocity bytes become zero.

use super::*;

/// The position and velocity bytes of a status update (`egress::writers` field widths).
fn status_location(frame: &[u8]) -> Option<(u16, u16, u8, u8)> {
    let skip = match frame[0] {
        0x96 => 8 + 15,
        0x95 => 8 + 15 * 3,
        0x18 => 8 + 15 * 3 + 7 * 2,
        _ => return None,
    };
    let bit = |index: usize| u32::from(frame[index / 8] >> (index % 8)) & 1;
    let field = |start: usize, width: usize| {
        (0..width).fold(0, |value, offset| value | bit(start + offset) << offset)
    };
    Some((
        field(skip, 16) as u16,
        field(skip + 16, 16) as u16,
        field(skip + 32, 8) as u8,
        field(skip + 40, 8) as u8,
    ))
}

#[test]
fn prepared_pair_egress_vitals_follow_the_walk_and_its_target() {
    const AWAY: [u16; 2] = [99, 117];
    let data = authored_partition_archives([4, 1]);
    let paths = write_saves(data.path());
    with_host(data.path(), &paths, |host| {
        let [_first, mut second] = join_pair(host);
        // Without a 10% life change only a forced pass (room ticker 20) gets past the early
        // out, and a move of at least 2 counts only once `skip_tick` exceeds 3: the first
        // position update follows the last update by five forced passes.
        host.submit(&mut second, walk_to(AWAY));
        for _ in 0..159 {
            host.step();
        }
        let walked = host.ping_all(&mut second);
        let updates: Vec<_> = walked.iter().filter_map(|f| status_location(f)).collect();
        assert!(!updates.is_empty(), "a status update after the walk");
        for &(x, y, dx, dy) in &updates {
            assert_eq!(y, AWAY[1], "{updates:?}");
            assert!((ENTRIES[1][0]..=AWAY[0]).contains(&x), "{updates:?}");
            assert_eq!(
                [dx, dy],
                [
                    (x as u8).wrapping_sub(AWAY[0] as u8),
                    (y as u8).wrapping_sub(AWAY[1] as u8)
                ],
                "{updates:?}"
            );
        }
        // Arrived: the unit stands on its path target, so the velocity bytes are zero.
        assert_eq!(updates.last().copied(), Some((AWAY[0], AWAY[1], 0, 0)));
    });
}
