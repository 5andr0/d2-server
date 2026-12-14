//! Seed streams for a hosted game.
//!
//! A fixed seed initializes both the map and the game stream. Clock-based
//! creation uses the first game draw to mix a separate map seed. Act and
//! level generation depend on the map seed, independent of later game draws.
//!
//! Game creation forks streams for monster regions, objects, NPCs and quests
//! in that order. Each fork consumes one game draw.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use super::Seed;

/// Select clock-based seeding instead of a fixed map seed.
pub const FORCED_SEED_SENTINEL: u32 = u32::MAX;

/// First level ID in the Act II tomb range.
pub const ACT_II_TOMB_BASE: u32 = 0x42;

/// Clock samples used to seed a game.
pub trait CreationClock {
    /// Low counter word sampled once at the start of clock-based creation.
    fn performance_counter_low(&mut self) -> u32;
    /// Seconds since the Unix epoch, sampled first for each mix.
    fn time32(&mut self) -> u32;
    /// Millisecond tick count, sampled second for each mix.
    fn tick_count(&mut self) -> u32;
}

/// Portable clock for seed entropy. The standard library exposes no system uptime,
/// so the tick and counter samples use the low 32 bits of wall-clock milliseconds
/// and nanoseconds, respectively.
pub struct HostClock;

impl HostClock {
    fn since_epoch() -> std::time::Duration {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
    }
}

impl CreationClock for HostClock {
    fn performance_counter_low(&mut self) -> u32 {
        Self::since_epoch().as_nanos() as u32
    }

    fn time32(&mut self) -> u32 {
        Self::since_epoch().as_secs() as u32
    }

    fn tick_count(&mut self) -> u32 {
        Self::since_epoch().as_millis() as u32
    }
}

/// Mix `tick + time + offset` with three wrapping 32-bit linear congruential
/// steps and keep the low 31 bits.
pub fn generate_random_seed(clock: &mut impl CreationClock, offset: u32) -> u32 {
    let time = clock.time32();
    let tick = clock.tick_count();
    mix_random_seed(time, tick, offset)
}

pub fn mix_random_seed(time32: u32, tick: u32, offset: u32) -> u32 {
    let mut value = tick.wrapping_add(time32).wrapping_add(offset);
    for _ in 0..3 {
        value = value.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
    }
    value & 0x7FFF_FFFF
}

/// Unit type index used for GUID counters and seed policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum UnitType {
    Player = 0,
    Monster = 1,
    Object = 2,
    Missile = 3,
    Item = 4,
    Tile = 5,
}

/// Identifies the stream advanced by a recorded draw.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamId {
    Game,
    MonsterRegion,
    ObjectControl,
    NpcControl,
    QuestControl,
}

/// The operation that consumed a draw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Consumer {
    /// The clock branch draws once before the second mix.
    RollSeed,
    MonsterRegionFork,
    ObjectControlFork,
    NpcControlFork,
    QuestControlFork,
    PlayerLink { guid: u32 },
    UnitSeed { unit_type: UnitType },
    ItemModifierSeed,
    /// A child-stream draw by a named callback, recorded by its caller.
    Callback(&'static str),
}

/// One draw with its stream identity and both seed words before and after.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrawRecord {
    pub stream: StreamId,
    pub consumer: Consumer,
    pub before: (u32, u32),
    pub after: (u32, u32),
    pub value: u32,
}

/// Seeds assigned to one newly created unit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreatedUnit {
    pub unit_type: UnitType,
    pub guid: u32,
    /// The unit's own stream. Players receive it only when linked.
    pub seed: Option<Seed>,
    /// Item modifier stream, present only for items.
    pub item_seed: Option<Seed>,
}

/// One mutable stream shared across all acts. Unit creation, player linking,
/// population density, sparse placement and item class selection all advance it.
///
/// Use [`GameStream::share`] to draw from the same stream. Cloning or calling
/// [`GameStream::snapshot`] creates an independent copy at the current position.
#[derive(Debug)]
pub struct GameStream(Arc<Mutex<Seed>>);

impl Clone for GameStream {
    fn clone(&self) -> Self {
        self.snapshot()
    }
}

impl GameStream {
    pub fn new(seed: Seed) -> Self {
        Self(Arc::new(Mutex::new(seed)))
    }

    /// The same stream, for another holder of the game.
    pub fn share(&self) -> Self {
        Self(Arc::clone(&self.0))
    }

    /// An independent stream starting at this one's current state.
    pub fn snapshot(&self) -> Self {
        Self::new(self.read())
    }

    /// Whether both handles draw the same stream.
    pub fn same_stream(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Lock the seed for one operation. Release the guard before borrowing the
    /// same stream again, since a second lock would wait for the first.
    pub fn seed(&self) -> MutexGuard<'_, Seed> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy of the current state.
    pub fn read(&self) -> Seed {
        self.seed().clone()
    }

    /// Replace the state (a test host positioning the stream).
    pub fn set(&self, seed: Seed) {
        *self.seed() = seed;
    }

    pub fn draw(&mut self) -> u32 {
        self.seed().draw()
    }

    pub fn draw_below(&mut self, bound: i32) -> u32 {
        self.seed().draw_below(bound)
    }

    /// Consume one game draw to seed a child stream.
    pub fn fork(&mut self) -> Seed {
        self.seed().fork()
    }

    pub fn words(&self) -> (u32, u32) {
        self.read().words()
    }

    pub fn low(&self) -> u32 {
        self.read().low()
    }
}

/// Seeds and GUID counters for one game. Cloning copies the stream state,
/// while [`GameRng::share_game`] shares the live stream.
#[derive(Clone, Debug)]
pub struct GameRng {
    map_seed: u32,
    object_seed: u32,
    forced: bool,
    game: GameStream,
    monster_seed: u32,
    monster_region: Seed,
    object_control: Seed,
    npc_control: Seed,
    quest_control: Seed,
    guid_counters: [u32; 6],
    trace: Option<Vec<DrawRecord>>,
}

impl GameRng {
    /// Initialize the map seed, game stream and four child streams. Pass
    /// [`FORCED_SEED_SENTINEL`] to sample the clock.
    pub fn create(configured: u32, clock: &mut impl CreationClock) -> Self {
        Self::create_inner(configured, clock, None)
    }

    /// Same as `create`, recording each game-stream draw.
    pub fn create_traced(configured: u32, clock: &mut impl CreationClock) -> Self {
        Self::create_inner(configured, clock, Some(Vec::new()))
    }

    fn create_inner(
        configured: u32,
        clock: &mut impl CreationClock,
        trace: Option<Vec<DrawRecord>>,
    ) -> Self {
        let mut rng = Self {
            map_seed: 0,
            object_seed: 0,
            forced: false,
            game: GameStream::new(Seed::initial_default()),
            monster_seed: 0,
            monster_region: Seed::initial_default(),
            object_control: Seed::initial_default(),
            npc_control: Seed::initial_default(),
            quest_control: Seed::initial_default(),
            guid_counters: [0; 6],
            trace,
        };
        if configured == FORCED_SEED_SENTINEL {
            let counter = clock.performance_counter_low();
            rng.game = GameStream::new(Seed::from_initial(generate_random_seed(clock, counter)));
            let preliminary = rng.game_draw(Consumer::RollSeed);
            rng.map_seed = generate_random_seed(clock, preliminary);
        } else {
            rng.forced = true;
            rng.map_seed = configured;
            rng.game = GameStream::new(Seed::from_initial(configured));
        }

        rng.monster_seed = rng.game_draw(Consumer::MonsterRegionFork);
        rng.monster_region = Seed::from_initial(rng.monster_seed);
        rng.object_seed = rng.game_draw(Consumer::ObjectControlFork);
        rng.object_control = Seed::from_initial(rng.object_seed);
        rng.npc_control = Seed::from_initial(rng.game_draw(Consumer::NpcControlFork));
        rng.quest_control = Seed::from_initial(rng.game_draw(Consumer::QuestControlFork));
        rng
    }

    fn game_draw(&mut self, consumer: Consumer) -> u32 {
        let (before, value, after) = {
            let mut game = self.game.seed();
            let before = game.words();
            let value = game.draw();
            (before, value, game.words())
        };
        if let Some(trace) = &mut self.trace {
            trace.push(DrawRecord {
                stream: StreamId::Game,
                consumer,
                before,
                after,
                value,
            });
        }
        value
    }

    /// Map seed sent in the first seed field of packet 0x03.
    pub fn map_seed(&self) -> u32 {
        self.map_seed
    }

    /// Object-control seed sent in the second seed field of packet 0x03.
    pub fn object_seed(&self) -> u32 {
        self.object_seed
    }

    /// Whether the caller supplied a fixed map seed.
    pub fn forced(&self) -> bool {
        self.forced
    }

    /// The game stream's current state.
    pub fn game(&self) -> Seed {
        self.game.read()
    }

    /// The game stream itself, for the other holders of the game (`GameStream::share`).
    pub fn share_game(&self) -> GameStream {
        self.game.share()
    }

    /// Draw from `stream` from now on (a holder that joins a game already created).
    pub fn adopt_game(&mut self, stream: GameStream) {
        self.game = stream;
    }

    /// Initial seed for the monster region stream.
    pub fn monster_seed(&self) -> u32 {
        self.monster_seed
    }

    pub fn monster_region(&mut self) -> &mut Seed {
        &mut self.monster_region
    }

    /// The object-control stream shared by every room in the game.
    pub fn object_control(&mut self) -> &mut Seed {
        &mut self.object_control
    }

    pub fn npc_control(&mut self) -> &mut Seed {
        &mut self.npc_control
    }

    pub fn quest_control(&mut self) -> &mut Seed {
        &mut self.quest_control
    }

    /// Draws from a child stream on behalf of a named callback and records it.
    pub fn child_draw(&mut self, stream: StreamId, callback: &'static str) -> u32 {
        let mut game;
        let seed = match stream {
            StreamId::Game => {
                game = self.game.seed();
                &mut *game
            }
            StreamId::MonsterRegion => &mut self.monster_region,
            StreamId::ObjectControl => &mut self.object_control,
            StreamId::NpcControl => &mut self.npc_control,
            StreamId::QuestControl => &mut self.quest_control,
        };
        let before = seed.words();
        let value = seed.draw();
        let after = seed.words();
        if let Some(trace) = &mut self.trace {
            trace.push(DrawRecord {
                stream,
                consumer: Consumer::Callback(callback),
                before,
                after,
                value,
            });
        }
        value
    }

    /// Advance this type's GUID counter, restarting at 1 to skip `u32::MAX`.
    pub fn allocate_guid(&mut self, unit_type: UnitType) -> u32 {
        let counter = &mut self.guid_counters[unit_type as usize];
        let mut next = counter.wrapping_add(1);
        if next == u32::MAX {
            next = 1;
        }
        *counter = next;
        next
    }

    pub fn guid_counter(&self, unit_type: UnitType) -> u32 {
        self.guid_counters[unit_type as usize]
    }

    /// Synchronize a type's counter with GUIDs allocated elsewhere in the world.
    pub fn set_guid_counter(&mut self, unit_type: UnitType, value: u32) {
        self.guid_counters[unit_type as usize] = value;
    }

    /// Draw the unit seed and, for items, the modifier seed before allocating
    /// the GUID. Players receive only a GUID here and draw their seed on link.
    pub fn create_unit(&mut self, unit_type: UnitType) -> CreatedUnit {
        let mut seed = None;
        let mut item_seed = None;
        if unit_type != UnitType::Player {
            seed = Some(Seed::from_initial(
                self.game_draw(Consumer::UnitSeed { unit_type }),
            ));
            if unit_type == UnitType::Item {
                item_seed = Some(Seed::from_initial(
                    self.game_draw(Consumer::ItemModifierSeed),
                ));
            }
        }
        let guid = self.allocate_guid(unit_type);
        CreatedUnit {
            unit_type,
            guid,
            seed,
            item_seed,
        }
    }

    /// Start the player's stream at `(draw, 666)` using the next game draw.
    pub fn link_player(&mut self, guid: u32) -> Seed {
        Seed::from_initial(self.game_draw(Consumer::PlayerLink { guid }))
    }

    /// Recorded draws, when created with `create_traced`.
    pub fn trace(&self) -> &[DrawRecord] {
        self.trace.as_deref().unwrap_or(&[])
    }
}

/// Seed a unit without a parent stream using twice the current counter as a clock offset.
pub fn unparented_unit_seed(counter: &mut u32, clock: &mut impl CreationClock) -> Seed {
    let offset = counter.wrapping_mul(2);
    *counter = counter.wrapping_add(1);
    Seed::from_initial(generate_random_seed(clock, offset))
}

/// Act generation state derived from the game's map seed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActDrlgSeeds {
    pub act: u8,
    /// Map seed shared by all acts.
    pub game_low_seed: u32,
    /// First act draw, used as the base for level seeds.
    pub start_seed: u32,
    /// The act stream after allocation-time draws.
    pub seed: Seed,
    /// Distinct Act II tomb level IDs in staff, boss order.
    pub tombs: Option<(u32, u32)>,
    /// Whether the Act III jungle areas interconnect.
    pub jungle_interlink: Option<bool>,
}

impl ActDrlgSeeds {
    /// `act` is zero-based (Act I = 0).
    pub fn allocate(act: u8, map_seed: u32) -> Self {
        let mut seed = Seed::from_initial(map_seed);
        let start_seed = seed.draw();
        let mut tombs = None;
        let mut jungle_interlink = None;
        match act {
            1 => loop {
                let staff = seed.draw() % 7;
                let boss = seed.draw() % 7;
                if staff != boss {
                    tombs = Some((staff + ACT_II_TOMB_BASE, boss + ACT_II_TOMB_BASE));
                    break;
                }
            },
            2 => jungle_interlink = Some(seed.draw() & 1 != 0),
            _ => {}
        }
        Self {
            act,
            game_low_seed: map_seed,
            start_seed,
            seed,
            tombs,
            jungle_interlink,
        }
    }

    /// Start or reset a level stream at `(start_seed + level_id, 666)`
    /// with wrapping addition.
    pub fn level_seed(&self, level_id: u32) -> Seed {
        Seed::from_initial(self.start_seed.wrapping_add(level_id))
    }
}

#[cfg(test)]
mod tests;
