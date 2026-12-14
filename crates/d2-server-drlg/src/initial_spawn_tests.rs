use crate::tile_collision::initial_spawn::{InitialSpawnCollision, SpawnRoom};

const CASES: &str = include_str!("initial_spawn_cases.txt");

#[derive(Clone, Debug, PartialEq, Eq)]
struct RoomInput {
    id: i32,
    origin: [i32; 2],
    size: [i32; 2],
    cells: Option<Vec<u16>>,
    near: Vec<i32>,
}

fn decimal(word: &str) -> i32 {
    word.parse().expect("fixture decimal")
}

fn flags(word: &str) -> u16 {
    u16::from_str_radix(word, 16).expect("fixture collision flags")
}

#[test]
fn initial_spawn_literal_grids() {
    // These are authored grids with no game data dependency.
    let mut lines = CASES
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let mut failures = Vec::new();

    while let Some(header) = lines.next() {
        let header: Vec<_> = header.split_ascii_whitespace().collect();
        let ["case", name, start, x, y, _raw_cross, _search_room, result_x, result_y, final_room] =
            header.as_slice()
        else {
            panic!("invalid case header: {header:?}");
        };
        let start = decimal(start);
        let desired = [decimal(x), decimal(y)];
        let final_room = decimal(final_room);
        let expected = (final_room != 0)
            .then_some((final_room, [decimal(result_x), decimal(result_y)]));

        let mut input: Vec<RoomInput> = Vec::new();
        let mut tile = None;
        loop {
            let line = lines.next().expect("fixture case terminator");
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            match fields.as_slice() {
                ["end"] => break,
                ["room", id, x, y, width, height, fill, near] => {
                    let size = [decimal(width), decimal(height)];
                    input.push(RoomInput {
                        id: decimal(id),
                        origin: [decimal(x), decimal(y)],
                        size,
                        cells: (*fill != "-")
                            .then(|| vec![flags(fill); (size[0] * size[1]) as usize]),
                        near: near
                            .chars()
                            .filter(|id| *id != '-')
                            .map(|id| id.to_digit(10).expect("fixture near-room id") as i32)
                            .collect(),
                    });
                }
                ["cell", id, x, y, bits] => {
                    let room = input
                        .iter_mut()
                        .find(|room| room.id == decimal(id))
                        .expect("fixture cell room");
                    let local = [decimal(x) - room.origin[0], decimal(y) - room.origin[1]];
                    assert!(local[0] >= 0 && local[0] < room.size[0]);
                    assert!(local[1] >= 0 && local[1] < room.size[1]);
                    let index = (local[1] * room.size[0] + local[0]) as usize;
                    room.cells.as_mut().expect("fixture cell grid")[index] = flags(bits);
                }
                ["tile", x, y] => tile = Some([decimal(x), decimal(y)]),
                _ => panic!("invalid fixture row: {line}"),
            }
        }

        let before = input.clone();
        let rooms: Vec<_> = input
            .iter()
            .map(|room| {
                SpawnRoom::new(room.id, room.origin, room.size, room.cells.as_deref(), &room.near)
                    .expect(name)
            })
            .collect();
        let collision = InitialSpawnCollision::new(&rooms).expect(name);

        let first = collision
            .select_at_subtile(start, desired)
            .map(|placed| (placed.room, placed.subtile));
        if first != expected {
            failures.push(format!("{name}: expected {expected:?}, got {first:?}"));
        }
        if let Some(tile) = tile {
            let placed = collision
                .select(start, tile)
                .map(|placed| (placed.room, placed.subtile));
            if placed != expected {
                failures.push(format!("{name} tile {tile:?}: expected {expected:?}, got {placed:?}"));
            }
        }

        // A failed search must neither alter the fixture nor steer the next search.
        let unresolved = collision.select_at_subtile(start, [-100, -100]);
        if unresolved.is_some() {
            failures.push(format!("{name}: an unresolved center produced a placement"));
        }
        let repeated = collision
            .select_at_subtile(start, desired)
            .map(|placed| (placed.room, placed.subtile));
        if repeated != expected {
            failures.push(format!("{name} repeated: expected {expected:?}, got {repeated:?}"));
        }
        if input != before {
            failures.push(format!("{name}: room cells or near-room lists changed"));
        }
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
