//! Test placement in a synthetic room. Each case records created objects, shrine draws, the
//! returned unit, both seeds and level counters.

use std::{collections::HashMap, fmt::Write as _, io};

use super::populate_fns::{
    LevelObjectRng, PopulateHost, PopulateObject, populate_fn1, populate_fn2, populate_fn4, populate_fn5, populate_fn8,
    populate_fn9,
};
use crate::seed::Seed;

/// Synthetic object table fields for one class.
fn fake_object(class: i32) -> PopulateObject {
    PopulateObject {
        size: [1 + class % 3, 1 + (class / 3) % 2],
        space: [2 + class % 4, 2 + (class / 4) % 3],
        orientation: (class % 3) as u8,
        parm1: [0, 0x30, 0x300][(class % 3) as usize],
        selectable: std::array::from_fn(|k| ((class >> k) & 1) as u8),
    }
}

struct Unit {
    class: i32,
    at: [i32; 2],
    targetable: Option<bool>,
    shrine: i32,
}

/// One room `[x, y, width, height]` with a sparse 0x0001 pattern (`(7x + 13y) % 97 == 0`) and,
/// when blocked, a 6 x 6 block of 0x0400 at the room centre; cells outside the room read 0xffff.
/// Created objects add 0x0010 over their size box.
struct FakeRoom {
    coords: [i32; 4],
    control: super::room_population::ControlStream,
    room: Seed,
    rng: LevelObjectRng,
    cells: HashMap<[i32; 2], u16>,
    units: Vec<Unit>,
    shrine_draws: Vec<i32>,
}

impl FakeRoom {
    fn new(coords: [i32; 4], blocked: bool, seed: u32, rng: LevelObjectRng) -> Self {
        let [xs, ys, xz, yz] = coords;
        let mut cells = HashMap::new();
        for y in ys..ys + yz {
            for x in xs..xs + xz {
                let mut v = 0;
                if (x * 7 + y * 13) % 97 == 0 {
                    v |= 1;
                }
                let (cx, cy) = (xs + xz / 2, ys + yz / 2);
                if blocked && x >= cx && y >= cy && x < cx + 6 && y < cy + 6 {
                    v |= 0x400;
                }
                cells.insert([x, y], v);
            }
        }
        Self {
            coords,
            control: super::room_population::ControlStream::new(Seed::from_initial(seed)),
            room: Seed::from_initial(seed ^ 0x5a5a),
            rng,
            cells,
            units: Vec::new(),
            shrine_draws: Vec::new(),
        }
    }

    fn cell(&self, at: [i32; 2]) -> u16 {
        self.cells.get(&at).copied().unwrap_or(0xffff)
    }
}

impl PopulateHost for FakeRoom {
    fn control(&mut self) -> &mut super::room_population::ControlStream {
        &mut self.control
    }
    fn room_seed(&mut self) -> &mut Seed {
        &mut self.room
    }
    fn coords(&self) -> [i32; 4] {
        self.coords
    }
    fn check_vector(&mut self, [x, y]: [i32; 2], [vx, vy]: [i32; 2], mask: u16) -> u16 {
        if vx <= 1 && vy <= 1 {
            return self.cell([x, y]) & mask;
        }
        let (l, b) = (x - (vx >> 1), y - (vy >> 1));
        let mut hit = 0;
        for yy in b..b + vy {
            for xx in l..l + vx {
                hit |= self.cell([xx, yy]) & mask;
            }
        }
        hit
    }
    fn object(&self, class: i32) -> io::Result<PopulateObject> {
        Ok(fake_object(class))
    }
    fn create(&mut self, class: i32, [x, y]: [i32; 2]) -> io::Result<usize> {
        let [vx, vy] = fake_object(class).size;
        self.units.push(Unit { class, at: [x, y], targetable: None, shrine: if class == 0x60 { 2 } else { 0 } });
        let (l, b) = (x - (vx >> 1), y - (vy >> 1));
        for yy in b..b + vy {
            for xx in l..l + vx {
                if let Some(c) = self.cells.get_mut(&[xx, yy]) {
                    *c |= 0x10;
                }
            }
        }
        Ok(self.units.len() - 1)
    }
    fn mode(&self, _unit: usize) -> usize {
        0
    }
    fn position(&self, unit: usize) -> [i32; 2] {
        self.units[unit].at
    }
    fn set_targetable(&mut self, unit: usize, targetable: bool) {
        self.units[unit].targetable = Some(targetable);
    }
    fn shrine(&self, unit: usize) -> i32 {
        self.units[unit].shrine
    }
    fn set_shrine(&mut self, unit: usize, shrine: i32) {
        self.units[unit].shrine = shrine;
    }
    fn set_class(&mut self, unit: usize, class: i32) {
        self.units[unit].class = class;
    }
    /// Pool `[0, 3, 5]` with level minimums 0, 2 and 0 (id 0 reads as 1).
    fn select_random_shrine_type(&mut self, level: u32, _category: u8) -> io::Result<i32> {
        const POOL: [i32; 3] = [0, 3, 5];
        let minimum = |id: i32| if id == 3 { 2 } else { 0 };
        let mut tries = 8;
        let id = loop {
            let mut id = POOL[self.control.draw_below(3) as usize];
            if id == 0 {
                id = 1;
            }
            if level >= minimum(id) {
                break id;
            }
            tries -= 1;
            if tries <= 0 {
                break id;
            }
        };
        self.shrine_draws.push(id);
        Ok(id)
    }
    fn level_rng(&mut self) -> &mut LevelObjectRng {
        &mut self.rng
    }
}

type PopulateFn = fn(&mut FakeRoom, u8, i32, u32) -> io::Result<Option<usize>>;

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn points(p: &[[i32; 2]]) -> String {
    p.iter().map(|[x, y]| format!("{x}:{y}")).collect::<Vec<_>>().join(",")
}

/// The case lines of one function over the shared grid; returns (cases, units, text).
fn run_grid(function: u8, populate: PopulateFn) -> (usize, usize, String) {
    const ROOMS: [([i32; 4], bool); 3] =
        [([1000, 2000, 40, 40], false), ([1005, 2010, 25, 40], true), ([990, 1990, 80, 40], true)];
    let classes: &[i32] = match function {
        1 => &[3, 0x4f, 1, 4, 0x59, 0xd0, 0xd1, 0x22],
        2 => &[0x50, 0x51, 0x52, 0x60],
        4 => &[0],
        5 => &[0x2e, 0x30],
        8 => &[0x50, 0x52],
        _ => &[0x50, 0x51],
    };
    let rngs = [
        (40, 10, 0, vec![], vec![]),
        (40, 35, 0, vec![], vec![]),
        (40, 35, 1, vec![[1010, 2010]], vec![[1010, 2010]]),
        (8, 1, 0, vec![], vec![]),
    ];
    let rngs = if matches!(function, 2 | 8) { &rngs[..] } else { &rngs[..1] };
    let (mut text, mut case, mut units) = (String::new(), 0u32, 0);
    for (coords, blocked) in ROOMS {
        for &class in classes {
            for density in [10u8, 40, 128] {
                for chance in [100, 50] {
                    for (level_rooms, rooms, spawns, p1, p2) in rngs {
                        let rng = LevelObjectRng {
                            level_rooms: *level_rooms,
                            rooms: *rooms,
                            spawns: *spawns,
                            points1: p1.clone(),
                            points2: p2.clone(),
                        };
                        let mut host = FakeRoom::new(coords, blocked, case.wrapping_mul(7919) + 1, rng);
                        let ret = populate(&mut host, density, class, chance).unwrap();
                        let created = host
                            .units
                            .iter()
                            .map(|u| {
                                let t = match u.targetable {
                                    None => "-",
                                    Some(true) => "t",
                                    Some(false) => "f",
                                };
                                format!("{},{},{},{t},{}", u.class, u.at[0], u.at[1], u.shrine)
                            })
                            .collect::<Vec<_>>()
                            .join(";");
                        let shrines = host.shrine_draws.iter().map(|s| format!("s{s}")).collect::<Vec<_>>().join(";");
                        let ret = ret.map_or("-".to_owned(), |u| u.to_string());
                        let (cl, ch) = host.control.words();
                        let (rl, rh) = host.room.words();
                        writeln!(
                            text,
                            "{case}|{created}|{shrines}|{ret}|{cl},{ch}|{rl},{rh}|{}|{}|{}",
                            host.rng.spawns,
                            points(&host.rng.points1),
                            points(&host.rng.points2)
                        )
                        .unwrap();
                        units += host.units.len();
                        case += 1;
                    }
                }
            }
        }
    }
    (case as usize, units, text)
}

#[test]
fn populate_functions_match_object_placement_cases() {
    // Expected function ID, case count, object count and 64-bit FNV-1a digest of the case lines.
    const EXPECTED: [(u8, usize, usize, u64); 6] = [
        (1, 144, 225, 0x80d3_a49c_a10f_c7ab),
        (2, 288, 89, 0x8c6e_2333_92d8_3dee),
        (4, 18, 57, 0x2486_8ee7_9d60_93f4),
        (5, 36, 132, 0x8885_4682_cdcc_2886),
        (8, 144, 8, 0xab4f_8009_2b91_261a),
        (9, 36, 17, 0x51e0_62b1_2a8e_d88d),
    ];
    let functions: [PopulateFn; 6] = [
        |h, d, c, p| populate_fn1(h, d, c, p),
        |h, d, c, p| populate_fn2(h, d, c, p),
        |h, d, c, p| populate_fn4(h, d, c, p),
        |h, d, c, p| populate_fn5(h, d, c, p),
        |h, d, c, p| populate_fn8(h, d, c, p),
        |h, d, c, p| populate_fn9(h, d, c, p),
    ];
    let mut fails = Vec::new();
    for ((function, cases, units, digest), populate) in EXPECTED.into_iter().zip(functions) {
        let (got_cases, got_units, text) = run_grid(function, populate);
        if (got_cases, got_units, fnv(&text)) != (cases, units, digest) {
            let path = std::env::temp_dir().join(format!("world-populate_fn{function}.txt"));
            std::fs::write(&path, &text).unwrap();
            fails.push(format!(
                "fn{function}: {got_cases} cases, {got_units} units, {:#018x} (lines in {})",
                fnv(&text),
                path.display()
            ));
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
fn populate_densities_above_0x80_halt() {
    for populate in [populate_fn4::<FakeRoom>, populate_fn5, populate_fn8, populate_fn9] {
        let mut host = FakeRoom::new([1000, 2000, 40, 40], false, 1, LevelObjectRng { level_rooms: 40, ..Default::default() });
        assert!(populate(&mut host, 0x81, 0x50, 100).is_err());
    }
}
