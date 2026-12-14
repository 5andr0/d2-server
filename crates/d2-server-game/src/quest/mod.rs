//! Quest dispatch, player records and world requests.
//!
//! Initialization prepends each extended quest in table order, then the four introductions.
//! [`Quests::list`] stores the resulting traversal order, introductions 40 through 37 followed by
//! extended quests 36 through 0. Broadcasts, lookups and NPC prompts all use this order.
//!
//! In each difficulty's [`Record`], bit `s` of word `q` holds state `s` for quest `q`. Game-wide
//! flags use the same layout.
//!
//! [`act1`] and [`acts`] handle shared quest logic. [`quests`] dispatches to individual quest
//! modules. Rows without an initializer keep their defaults. [`Quests::unported`] records
//! unsupported paths reached during dispatch.

#![cfg_attr(not(test), allow(dead_code))]

use std::collections::BTreeMap;

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use crate::seed::Seed;

pub mod a1q2;
pub mod a1q3;
pub mod a1q4;
pub mod act1;
pub mod a1q5;
pub mod a1q6;
pub mod a2q0;
pub mod a2q1;
pub mod a2q7;
pub mod a2q8;
pub mod a2q2;
pub mod a2q4;
pub mod a2q5;
pub mod a2q6;
pub mod a3q0;
pub mod a3q1;
pub mod a3q2;
pub mod a3q3;
pub mod a3q4;
pub mod a3q5;
pub mod a3q6;
pub mod a3q7;
pub mod a4q2;
pub mod a4q0;
pub mod a4q1;
pub mod a4q3;
pub mod a4q4;
pub mod a5q1;
pub mod a5q2;
pub mod a5q3;
pub mod a5q4;
pub mod a5q5;
pub mod a5q6;
pub mod acts;
pub mod clock;
pub mod gossip;
pub mod hooks;
pub mod quests;
pub mod request;
pub mod session;
pub mod simple;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_acts;

pub use request::{ModeFilter, PortalReturn, Request, Seeds, Spawn, UnitRef, unit};

/// One difficulty's quest record contains 48 little-endian words (96 bytes).
pub type Record = [u16; 48];

/// Bit indices within each quest word.
pub mod qs {
    pub const COMPLETED: u8 = 0;
    pub const REWARD_AWAITS: u8 = 1;
    pub const STEP2: u8 = 2;
    pub const STEP3: u8 = 3;
    pub const STEP4: u8 = 4;
    pub const STEP5: u8 = 5;
    pub const STEP6: u8 = 6;
    pub const STEP7: u8 = 7;
    pub const STEP8: u8 = 8;
    pub const STEP9: u8 = 9;
    pub const STEP10: u8 = 10;
    pub const STEP11: u8 = 11;
    pub const BOX_GRAYED: u8 = 12;
    pub const JUST_COMPLETED: u8 = 13;
    pub const CANNOT_COMPLETE: u8 = 14;
    pub const FINISHED_PREVIOUS: u8 = 15;
}

/// Quest word indices in a record.
pub mod real {
    pub const SPOKE_TO_WARRIV: u8 = 0;
    pub const DEN: u8 = 1;
    pub const BURIAL: u8 = 2;
    pub const TOOLS: u8 = 3;
    pub const CAIN: u8 = 4;
    pub const TOWER: u8 = 5;
    pub const ANDARIEL: u8 = 6;
    pub const ABLE_ACT2: u8 = 7;
    pub const SPOKE_TO_JERHYN: u8 = 8;
    pub const RADAMENT: u8 = 9;
    pub const STAFF: u8 = 10;
    pub const TAINTED_SUN: u8 = 11;
    pub const ARCANE: u8 = 12;
    pub const SUMMONER: u8 = 13;
    pub const TOMBS: u8 = 14;
    pub const ABLE_ACT3: u8 = 15;
    pub const SPOKE_TO_HRATLI: u8 = 16;
    pub const LAM_ESEN: u8 = 17;
    pub const KHALIM: u8 = 18;
    pub const BLADE: u8 = 19;
    pub const GOLDEN_BIRD: u8 = 20;
    pub const TEMPLE: u8 = 21;
    pub const GUARDIAN: u8 = 22;
    pub const ABLE_ACT4: u8 = 23;
    pub const SPOKE_TO_TYRAEL: u8 = 24;
    pub const FALLEN_ANGEL: u8 = 25;
    pub const TERRORS_END: u8 = 26;
    pub const FORGE: u8 = 27;
    pub const ABLE_ACT5: u8 = 28;
    pub const UNKNOWN_DUPLICATE2: u8 = 29;
    pub const GUARD4_GOSSIP: u8 = 30;
    pub const GUARD5_GOSSIP: u8 = 31;
    pub const UNKNOWN_DUPLICATE1: u8 = 32;
    pub const SPOKE_TO_MALACHAI: u8 = 33;
    pub const ACT4_TRAVERSED: u8 = 34;
    pub const SIEGE: u8 = 35;
    pub const RESCUE: u8 = 36;
    pub const PRISON_OF_ICE: u8 = 37;
    pub const BETRAYAL: u8 = 38;
    pub const RITE: u8 = 39;
    pub const EVE: u8 = 40;
    pub const RESPEC: u8 = 41;
    pub const ACT_INTRODUCED: u8 = 42;
}

pub use crate::quest_ids::{act_of_level, int};

/// Quest event handler slots.
pub mod ev {
    pub const NPC_ACTIVATE: u8 = 0;
    pub const NPC_DEACTIVATE: u8 = 2;
    pub const LEVEL_CHANGE: u8 = 3;
    /// Dispatch pickup to quests attached to the item.
    pub const ITEM_PICKED_UP: u8 = 4;
    /// The player dropped a quest item.
    pub const ITEM_DROPPED: u8 = 5;
    /// Additional item event slot.
    pub const ITEM_EVENT: u8 = 6;
    pub const MONSTER_KILLED: u8 = 8;
    /// Dispatch once per carried quest item on disconnect.
    pub const ITEM_DISCONNECT: u8 = 9;
    pub const PLAYER_LEFT: u8 = 10;
    pub const NPC_MESSAGE: u8 = 0xB;
    pub const STARTED_GAME: u8 = 0xD;
    pub const JOINED_GAME: u8 = 0xE;
}

pub fn get(record: &Record, quest: u8, state: u8) -> bool {
    record[quest as usize] >> state & 1 != 0
}

pub fn set(record: &mut Record, quest: u8, state: u8) {
    record[quest as usize] |= 1 << state;
}

pub fn unset(record: &mut Record, quest: u8, state: u8) {
    record[quest as usize] &= !(1 << state);
}

/// Clear step bits 2 through 11.
pub fn unset_steps(record: &mut Record, quest: u8) {
    for state in 2..=11 {
        unset(record, quest, state);
    }
}

pub fn record_bytes(record: &Record) -> Vec<u8> {
    record.iter().flat_map(|word| word.to_le_bytes()).collect()
}

pub fn record_from_words(words: &[u16]) -> Record {
    let mut record = [0; 48];
    for (slot, word) in record.iter_mut().zip(words) {
        *slot = *word;
    }
    record
}

/// Initializer selected by an extended quest row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Init {
    None,
    Warriv,
    Den,
    Flavie,
    TaintedSun,
    TerrorsEnd,
    /// Initialize through the per-quest dispatcher in [`quests`].
    Port(Kind),
    /// Keep the row's defaults when no initializer is available.
    Unported(&'static str),
}

/// Extended quest metadata, including the internal ID and record word index.
#[derive(Clone, Copy, Debug)]
pub struct Ext {
    pub act: u8,
    pub field3: u8,
    pub internal: u8,
    pub real: u8,
    pub init: Init,
}

const fn ext(act: u8, field3: u8, internal: u8, real: u8, init: Init) -> Ext {
    Ext { act, field3, internal, real, init }
}

use Init::{Den as IDen, Flavie as IFlavie, Port as P, TaintedSun as ITaint, TerrorsEnd as ITerror, Warriv as IWarriv};

/// Extended quests in initialization order.
pub const EXTENDED: [Ext; 37] = [
    ext(0, 1, 0, 0, IWarriv),
    ext(0, 0, 1, 1, IDen),
    ext(0, 0, 2, 2, P(Kind::Burial)),
    ext(0, 0, 3, 3, P(Kind::Tools)),
    ext(0, 0, 4, 4, P(Kind::Cain)),
    ext(0, 0, 5, 5, P(Kind::Tower)),
    ext(0, 0, 6, 6, P(Kind::Andariel)),
    ext(0, 0, 30, 41, IFlavie),
    ext(1, 1, 7, 8, P(Kind::Jerhyn)),
    ext(1, 0, 8, 9, P(Kind::Radament)),
    ext(1, 1, 9, 10, P(Kind::Staff)),
    ext(1, 0, 10, 11, ITaint),
    ext(1, 0, 11, 12, P(Kind::Arcane)),
    ext(1, 0, 12, 13, P(Kind::Summoner)),
    ext(1, 0, 13, 14, P(Kind::Tombs)),
    ext(1, 1, 26, 30, P(Kind::Guard4)),
    ext(1, 1, 27, 31, P(Kind::Guard5)),
    ext(2, 1, 14, 16, P(Kind::Hratli)),
    ext(2, 0, 15, 17, P(Kind::LamEsen)),
    ext(2, 0, 16, 18, P(Kind::Khalim)),
    ext(2, 0, 17, 19, P(Kind::Blade)),
    ext(2, 0, 18, 20, P(Kind::GoldenBird)),
    ext(2, 0, 19, 21, P(Kind::Temple)),
    ext(2, 0, 20, 22, P(Kind::Guardian)),
    ext(2, 0, 28, 32, P(Kind::DarkWanderer)),
    ext(3, 1, 21, 24, P(Kind::Tyrael)),
    ext(3, 0, 22, 25, P(Kind::FallenAngel)),
    ext(3, 0, 23, 26, ITerror),
    ext(3, 0, 24, 27, P(Kind::Forge)),
    ext(0, 1, 25, 29, IFlavie),
    ext(3, 1, 29, 33, P(Kind::Malachai)),
    ext(4, 0, 31, 35, P(Kind::Siege)),
    ext(4, 0, 32, 36, P(Kind::Rescue)),
    ext(4, 0, 33, 37, P(Kind::PrisonOfIce)),
    ext(4, 0, 34, 38, P(Kind::Betrayal)),
    ext(4, 0, 35, 39, P(Kind::Rite)),
    ext(4, 0, 36, 40, P(Kind::Eve)),
];

/// Acts for introduction quests 37 through 40.
const SIMPLE_ACTS: [u8; 4] = [0, 1, 2, 4];

/// Handler set for each quest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unported,
    Warriv,
    Den,
    Flavie,
    Simple37,
    Simple38,
    Simple39,
    Simple40,
    TaintedSun,
    TerrorsEnd,
    /// A1Q2 Sisters' Burial Grounds.
    Burial,
    /// A1Q3 Tools of the Trade.
    Tools,
    /// A1Q4 The Search for Cain.
    Cain,
    /// A1Q5 The Forgotten Tower.
    Tower,
    /// A1Q6 Sisters to the Slaughter.
    Andariel,
    /// A2Q0 Spoke to Jerhyn.
    Jerhyn,
    /// A2Q1 Radament's Lair.
    Radament,
    /// A2Q7 the first Lut Gholein guard gossip.
    Guard4,
    /// A2Q8 the second Lut Gholein guard gossip.
    Guard5,
    /// A2Q2 The Horadric Staff.
    Staff,
    /// A2Q4 The Arcane Sanctuary.
    Arcane,
    /// A2Q5 The Summoner.
    Summoner,
    /// A2Q6 The Seven Tombs.
    Tombs,
    /// A3Q0 Spoke to Hratli.
    Hratli,
    /// A3Q1 Lam Esen's Tome.
    LamEsen,
    /// A3Q2 Khalim's Will.
    Khalim,
    /// A3Q3 The Blade of the Old Religion.
    Blade,
    /// A3Q4 The Golden Bird.
    GoldenBird,
    /// A3Q5 The Blackened Temple.
    Temple,
    /// A3Q6 The Guardian.
    Guardian,
    /// A3Q7 the Dark Wanderer's portals.
    DarkWanderer,
    /// A4Q0 Spoke to Tyrael.
    Tyrael,
    /// A4Q1 The Fallen Angel.
    FallenAngel,
    /// A4Q3 Hell's Forge.
    Forge,
    /// A4Q4 Spoke to Malachai (Halbu).
    Malachai,
    /// A5Q1 Siege on Harrogath
    Siege,
    /// A5Q2 Rescue on Mount Arreat
    Rescue,
    /// A5Q3 Prison of Ice
    PrisonOfIce,
    /// A5Q4 Betrayal of Harrogath
    Betrayal,
    /// A5Q5 Rite of Passage
    Rite,
    /// A5Q6 Eve of Destruction
    Eve,
}

/// Rules for following a quest sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeqFilter {
    /// No sequence filter is available.
    None,
    /// Accept an introduced quest until state 5, then consult the next quest by internal ID. `None`
    /// indicates an unknown successor.
    Generic(Option<u8>),
    /// `A1Q2` (Sisters' Burial Grounds), chaining to The Search for Cain.
    Burial,
    /// Sequence rule for Terror's End.
    TerrorsEnd,
    /// The quest's own filter in [`quests::seq`].
    Quest,
}

/// Choose how to compute the quest log state. `None` uses the default display rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusFilter {
    None,
    /// Hide the log entry for Warriv, Flavie and the Act I introduction.
    False,
    /// Use the custom state from [`Quests::quest_status`] or zero if absent.
    Quest,
}

/// Progress and world state specific to individual quests.
#[derive(Clone, Debug, Default)]
pub struct Specific {
    // Den of Evil.
    pub accepted: bool,
    pub entered_den: bool,
    pub den_completed: bool,
    pub notified_completion: bool,
    pub den_left: u32,
    /// Player IDs tracked by the Den of Evil or The Tainted Sun.
    pub guids: Vec<u32>,
    // A2Q3.
    pub darkness_armed: bool,
    pub sun_darkened: bool,
    pub begin_pending: bool,
    // A4Q2.
    pub tyrael_talked: bool,
    pub seal_kills: i32,
    pub seals: [bool; 5],
    pub waiting_spawn: bool,
    pub waiting_seal_spawn: bool,
    pub spawn_started: bool,
    pub diablo_killed: bool,
    pub need_leave: bool,
    pub death_notified: bool,
    pub save_sent: bool,
    pub kill_tick: u32,
    pub killed_broadcast: bool,
    pub diablo_room: Option<u32>,
    pub completion_count: i32,
    pub portal_check: bool,
    pub portal_spawned: bool,
    /// A2Q3 The Tainted Sun's altar part.
    pub sun: acts::Sun,
    pub a1q2: a1q2::Data,
    pub a1q3: a1q3::Data,
    pub a1q4: a1q4::Data,
    pub a1q5: a1q5::Data,
    pub a1q6: a1q6::Data,
    pub a2q0: a2q0::Data,
    pub a2q1: a2q1::Data,
    pub a2q7: a2q7::Data,
    pub a2q2: a2q2::Data,
    pub a2q4: a2q4::Data,
    pub a2q5: a2q5::Data,
    pub a2q6: a2q6::Data,
    pub a3q0: a3q0::Data,
    pub a3q1: a3q1::Data,
    pub a3q2: a3q2::Data,
    pub a3q3: a3q3::Data,
    pub a3q4: a3q4::Data,
    pub a3q5: a3q5::Data,
    pub a3q6: a3q6::Data,
    pub a3q7: a3q7::Data,
    pub a4q2: a4q2::Data,
    pub a4q1: a4q1::Data,
    pub a4q3: a4q3::Data,
    pub a5q1: a5q1::Data,
    pub a5q2: a5q2::Data,
    pub a5q3: a5q3::Data,
    pub a5q4: a5q4::Data,
    pub a5q5: a5q5::Data,
    pub a5q6: a5q6::Data,
}

/// A preset with a position supplies map AI that can transfer to the quest NPC only once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapAi {
    pub positions: Vec<(i32, i32, i32)>,
    pub taken: bool,
}

impl MapAi {
    fn load(&mut self, positions: Vec<(i32, i32, i32)>) {
        if !self.taken && !positions.is_empty() {
            self.positions = positions;
        }
    }

    pub(crate) fn transfer(&mut self, unit: UnitRef, requests: &mut Vec<Request>) {
        if !self.taken && !self.positions.is_empty() {
            self.taken = true;
            requests.push(Request::TransferMapAi { unit, positions: std::mem::take(&mut self.positions) });
        }
    }
}

/// Runtime state and event handlers for one quest.
#[derive(Clone, Debug)]
pub struct QuestData {
    pub internal: u8,
    pub act: u8,
    pub active: bool,
    pub not_intro: bool,
    pub state: u8,
    pub prev: u8,
    pub packet_flags: u8,
    pub real: u8,
    pub sub: u8,
    pub init_no: u8,
    /// One bit per enabled event handler.
    pub handlers: u16,
    /// Up to 32 participating player IDs.
    pub guids: Vec<u32>,
    pub kind: Kind,
    pub seq: SeqFilter,
    pub status: StatusFilter,
    pub gossip: gossip::Gossip,
    pub sp: Specific,
}

impl QuestData {
    fn blank(internal: u8, act: u8) -> Self {
        Self {
            internal,
            act,
            active: false,
            not_intro: true,
            state: 0,
            prev: 0,
            packet_flags: 0,
            real: 0,
            sub: 0,
            init_no: 0,
            handlers: 0,
            guids: Vec::new(),
            kind: Kind::Unported,
            seq: SeqFilter::None,
            status: StatusFilter::None,
            gossip: &[],
            sp: Specific::default(),
        }
    }

    pub fn has(&self, event: u8) -> bool {
        self.handlers & (1 << event) != 0
    }

    pub fn clear(&mut self, event: u8) {
        self.handlers &= !(1 << event);
    }
}

/// Add a player to the bounded tracking list.
pub fn guid_add(list: &mut Vec<u32>, guid: u32) {
    if list.len() >= 0x20 || list.contains(&guid) {
        return;
    }
    list.push(guid);
}

/// Fill a removed player's slot with the last entry.
pub fn guid_remove(list: &mut Vec<u32>, guid: u32) -> bool {
    match list.iter().position(|&g| g == guid) {
        Some(at) => {
            list.swap_remove(at);
            true
        }
        None => false,
    }
}

/// A player as the quest code reads it.
#[derive(Clone, Debug)]
pub struct QuestPlayer {
    pub client: usize,
    pub guid: u32,
    pub class: u8,
    pub party: u16,
    pub record: Record,
    /// NPCs the player has spoken to on this difficulty.
    pub spoken: u64,
    /// Second introduction bank using the same NPC bit indices.
    pub intro2: u64,
    /// Level containing the player, or `None` without a room.
    pub level: Option<i32>,
    /// The unit's room id.
    pub room: Option<u32>,
    /// Act currently loaded by the client.
    pub client_act: u8,
    /// Join order (the unit table bucket links newer units first).
    pub joined: u32,
    pub new_skills: i32,
    /// The carried items in inventory walk order.
    pub items: Vec<QuestItem>,
    /// A cutscene is waiting to play.
    pub cutscene_pending: bool,
    /// The player position.
    pub x: i32,
    pub y: i32,
    /// Disconnect has finished. Keep the slot to preserve player indices.
    pub left: bool,
    /// A body can receive item callbacks but is never a controlled player.
    pub(crate) is_body: bool,
    /// Character level.
    pub char_level: i32,
    /// Whether the player is interacting with another player.
    pub trading: bool,
    /// Primary weapon code, or zero when no equipped weapon matches the primary GUID.
    pub weapon: u32,
    /// Whether the player is busy with a trade.
    pub trade_busy: bool,
    /// Current interaction target.
    pub interacting: Option<UnitRef>,
}

impl QuestPlayer {
    /// Check the carried items for a matching code.
    pub fn has_item(&self, code: u32) -> bool {
        self.items.iter().any(|item| item.code == code)
    }
}

/// Unit targeted by a quest event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub guid: u32,
    pub class: i32,
    pub unit_type: u8,
    /// ID of the unit's room.
    pub room: Option<u32>,
    /// Current animation mode.
    pub mode: u8,
    /// Unit coordinates.
    pub x: i32,
    pub y: i32,
}

impl Target {
    pub fn unit(&self) -> UnitRef {
        UnitRef { unit_type: self.unit_type, guid: self.guid }
    }
}

/// Carried item in inventory traversal order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuestItem {
    pub guid: u32,
    /// Four-byte item code packed as a little-endian integer.
    pub code: u32,
    /// One plus the internal quest ID, or zero for an ordinary item.
    pub quest: u8,
}

/// Pack a four-byte item code such as `bks ` in little-endian order.
pub const fn code(name: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*name)
}

/// Inputs to a quest object interaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectOperate {
    /// Player operating the object.
    pub player: usize,
    /// Target object, including its class and current mode.
    pub object: Target,
    /// Whether the object class supports mode 1.
    pub has_mode1: bool,
    /// Mode 1 frame count for the object class.
    pub frame_count1: u32,
}

/// Open a quest chest only from mode 0 and report whether it opened.
pub fn open_quest_chest(q: &mut Quests, op: &ObjectOperate) -> bool {
    if op.object.mode != 0 {
        return false;
    }
    let unit = op.object.unit();
    if op.has_mode1 {
        q.request(Request::SetMode { unit, mode: 1 });
        q.request(Request::SetEvent { unit, event: 1, delay: op.frame_count1 >> 8 });
    } else {
        q.request(Request::SetMode { unit, mode: 2 });
    }
    q.request(Request::Untargetable { unit });
    true
}

/// The player indexes [`Quests::players`]. Area changes use `old` and `new` for levels, while
/// dialogue uses them for NPC class and message index.
#[derive(Clone, Copy, Debug, Default)]
pub struct Args {
    pub player: Option<usize>,
    pub target: Option<Target>,
    pub old: i32,
    pub new: i32,
}

/// Callbacks for scheduled quest updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerFn {
    /// Announce Den of Evil completion.
    DenNotify,
    /// Check whether darkness should begin.
    CheckDarkness,
    /// Process the delayed Diablo encounter and game exit.
    QuitAfterDiablo,
    /// Route a timer to [`quests`] using its quest-specific tag.
    Quest(u8),
}

/// One scheduled quest callback and its repeat interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuestTimer {
    pub quest: u8,
    pub callback: TimerFn,
    pub ticks: i32,
    pub timeout: i32,
}

impl clock::ClockTimer for QuestTimer {
    fn deadline(&self) -> u32 {
        self.ticks as u32
    }

    fn set_deadline(&mut self, deadline: u32) {
        self.ticks = deadline as i32;
    }

    fn timeout(&self) -> u32 {
        self.timeout as u32
    }
}

/// One game clock, with the host supplying world access for each due callback.
struct TimerPass<'a, 'b> {
    quests: &'a mut Quests,
    dispatch: &'b mut dyn FnMut(&mut Quests, usize, TimerFn) -> bool,
}

impl clock::QuestClock for TimerPass<'_, '_> {
    type Timer = QuestTimer;
    type Error = std::convert::Infallible;

    fn tick(&self) -> u32 {
        self.quests.tick as u32
    }

    fn set_tick(&mut self, tick: u32) {
        self.quests.tick = tick as i32;
    }

    fn timers(&mut self) -> &mut Vec<QuestTimer> {
        &mut self.quests.timers
    }

    fn fire(&mut self, timer: QuestTimer) -> Result<bool, Self::Error> {
        let Some(index) = self.quests.find(timer.quest) else { return Ok(true) };
        Ok((self.dispatch)(self.quests, index, timer.callback))
    }
}

/// Monster kills, spawns and room counts for one level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Region {
    pub spawn: u32,
    pub kill: u32,
    /// Keep changes from live alignment updates when refreshing the population count.
    pub spawn_shift: i32,
    /// Rooms counted during monster spawn checks.
    pub rooms_count: i32,
    /// Number of populated rooms on this level.
    pub level_rooms: i32,
}

/// Quest state, player records, outgoing packets and pending world requests for a game.
#[derive(Clone, Debug)]
pub struct Quests {
    pub list: Vec<QuestData>,
    pub picked: bool,
    /// Quest flags shared by all players.
    pub flags: Record,
    /// Timers in execution order.
    pub timers: Vec<QuestTimer>,
    pub tick: i32,
    executing: bool,
    added_while_executing: Vec<QuestTimer>,
    pub seed: Seed,
    pub event_id: u8,
    pub players: Vec<QuestPlayer>,
    /// Packets for each client, in send order.
    pub out: Vec<(usize, Vec<u8>)>,
    pub requests: Vec<Request>,
    /// Open and LAN hosts send quest saves to the players.
    pub(crate) open_host: bool,
    /// Quest IDs attached to each unit, newest first.
    pub attached: BTreeMap<UnitRef, Vec<u8>>,
    /// Units available for lookup by type and ID, including successful synchronous spawns.
    pub units: BTreeMap<UnitRef, Target>,
    pub regions: BTreeMap<i32, Region>,
    /// Level of each room for region counters.
    pub room_levels: BTreeMap<u32, i32>,
    /// Adjacent rooms by ID for the proximity check around Diablo.
    pub adjacent_rooms: BTreeMap<u32, Vec<u32>>,
    pub expansion: bool,
    pub difficulty: u8,
    /// Retire previously completed quests on reconnect.
    pub reconnect_mode: bool,
    /// Which acts are loaded.
    pub acts_loaded: [bool; 5],
    /// Millisecond clock for the current frame.
    pub tick_ms: u32,
    /// Dialogue entries for the current NPC interaction as menu and string pairs, newest first.
    text: Option<Vec<(u8, u16)>>,
    /// Open interactions keyed by NPC ID and client.
    pub sessions: Vec<(u32, usize)>,
    /// Interactions that have advanced beyond state 0. Other entries in [`Quests::sessions`] remain
    /// in state 0.
    pub moved_sessions: Vec<(u32, usize)>,
    /// Interactions in state 2 with a trade screen.
    pub trade_sessions: Vec<(u32, usize)>,
    /// Unsupported callbacks and paths reached during dispatch.
    pub unported: Vec<String>,
    /// Whether single-player rules apply.
    pub single_player: bool,
    /// Staff tomb selected during Act II level generation, available once the act loads.
    pub staff_tomb_level: Option<i32>,
}

fn encode(message: ServerMessage) -> Vec<u8> {
    message.encode()
}

/// 0x5D `QuestItemState`.
pub fn quest_state(quest: u8, flags: u8, state: u8, value: u16) -> Vec<u8> {
    encode(ServerMessage::QuestItemState(s2c::QuestItemState { quest, flags, state, value }))
}

/// Packet 0x50 carries the quest message type and payload words.
pub fn quest_special(quest: u16, payload: Vec<u8>) -> Vec<u8> {
    encode(ServerMessage::QuestSpecial(s2c::QuestSpecial { quest, payload }))
}

/// 0x28 `QuestInfo`.
pub fn quest_info(unit_type: u8, unit_id: u32, record: &Record, terminate_type: u8) -> Vec<u8> {
    encode(ServerMessage::QuestInfo(s2c::QuestInfo { unit_type, unit_id, terminate_type, data: record_bytes(record) }))
}

impl Quests {
    /// Initialize quests using one draw from the game seed.
    pub fn new(seed_draw: u32, expansion: bool, difficulty: u8) -> Self {
        let mut extended = Vec::new();
        for row in &EXTENDED {
            let mut quest = QuestData::blank(row.internal, row.act);
            match row.init {
                Init::None => {}
                Init::Warriv => act1::init_warriv(&mut quest),
                Init::Den => act1::init_den(&mut quest),
                Init::Flavie => act1::init_flavie(&mut quest),
                Init::TaintedSun => acts::init_tainted_sun(&mut quest),
                Init::TerrorsEnd => acts::init_terrors_end(&mut quest),
                Init::Port(kind) => quests::init(&mut quest, kind),
                Init::Unported(_) => act1::init_sequence_only(&mut quest),
            }
            extended.push(quest);
        }
        let mut list = Vec::new();
        for index in (0..SIMPLE_ACTS.len()).rev() {
            let mut quest = QuestData::blank(int::SIMPLE1 + index as u8, SIMPLE_ACTS[index]);
            quest.active = true;
            quest.not_intro = false;
            match index {
                0 => act1::init_simple37(&mut quest),
                1 => simple::init(&mut quest, Kind::Simple38),
                2 => simple::init(&mut quest, Kind::Simple39),
                _ => simple::init(&mut quest, Kind::Simple40),
            }
            list.push(quest);
        }
        list.extend(extended.into_iter().rev());
        Self {
            list,
            picked: false,
            flags: [0; 48],
            timers: Vec::new(),
            tick: 0,
            executing: false,
            added_while_executing: Vec::new(),
            seed: Seed::from_initial(seed_draw),
            event_id: 0,
            players: Vec::new(),
            out: Vec::new(),
            requests: Vec::new(),
            open_host: false,
            attached: BTreeMap::new(),
            units: BTreeMap::new(),
            regions: BTreeMap::new(),
            room_levels: BTreeMap::new(),
            adjacent_rooms: BTreeMap::new(),
            expansion,
            difficulty,
            reconnect_mode: true,
            acts_loaded: [true, false, false, false, false],
            tick_ms: 0,
            text: None,
            sessions: Vec::new(),
            moved_sessions: Vec::new(),
            trade_sessions: Vec::new(),
            unported: Vec::new(),
            single_player: false,
            staff_tomb_level: None,
        }
    }

    pub fn note(&mut self, what: impl Into<String>) {
        let what = what.into();
        if !self.unported.contains(&what) {
            self.unported.push(what);
        }
    }

    /// Find a quest's list index by internal ID.
    pub fn find(&self, internal: u8) -> Option<usize> {
        self.list.iter().position(|quest| quest.internal == internal)
    }

    pub fn quest(&self, internal: u8) -> &QuestData {
        &self.list[self.find(internal).expect("allocated quest")]
    }

    pub fn player_by_client(&self, client: usize) -> Option<usize> {
        self.players.iter().position(|player| player.client == client && !player.left && !player.is_body)
    }

    pub fn player_by_guid(&self, guid: u32) -> Option<usize> {
        self.players.iter().position(|player| player.guid == guid && !player.left)
    }

    /// Add a player unit (its record from the save).
    pub fn add_player(&mut self, client: usize, guid: u32, class: u8, party: u16, record: Record) -> usize {
        let joined = self.players.len() as u32;
        self.players.push(QuestPlayer {
            client,
            guid,
            class,
            party,
            record,
            spoken: 0,
            intro2: 0,
            level: None,
            room: None,
            client_act: 0,
            joined,
            new_skills: 0,
            items: Vec::new(),
            cutscene_pending: false,
            x: 0,
            y: 0,
            left: false,
            is_body: false,
            char_level: 1,
            trading: false,
            weapon: 0,
            trade_busy: false,
            interacting: None,
        });
        self.players.len() - 1
    }

    /// Visit unit buckets in order of `guid & 0x7F`, newest player first in each bucket.
    pub fn player_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.players.len()).filter(|&p| !self.players[p].left && !self.players[p].is_body).collect();
        order.sort_by_key(|&p| (self.players[p].guid & 0x7F, std::cmp::Reverse(self.players[p].joined)));
        order
    }

    /// Visit party members in unit table order.
    pub fn party_members(&self, party: u16) -> Vec<usize> {
        self.player_order().into_iter().filter(|&p| self.players[p].party == party).collect()
    }

    pub fn send(&mut self, player: usize, packet: Vec<u8>) {
        let client = self.players[player].client;
        self.out.push((client, packet));
    }

    pub fn send_quest_special(&mut self, player: usize, quest: u16, payload: Vec<u8>) {
        self.send(player, quest_special(quest, payload));
    }

    pub fn request(&mut self, request: Request) {
        self.requests.push(request);
    }

    pub fn sound(&mut self, player: usize, sound: u16) {
        // A self-only sound requires the listener to control the emitting unit.
        if self.players[player].is_body {
            return;
        }
        let client = self.players[player].client;
        self.request(Request::Sound { client, sound, only_self: true });
    }

    fn nearby_sound(&mut self, player: usize, sound: u16) {
        let client = self.players[player].client;
        self.request(Request::Sound { client, sound, only_self: false });
    }

    /// Act containing the player, or the no-act sentinel without a room.
    fn room_act(&self, player: usize) -> Option<u8> {
        self.players[player].level.map(act_of_level)
    }

    /// Broadcast an event with optional act filtering and forced delivery.
    pub fn broadcast(&mut self, event: u8, force: bool, act_filter: bool, args: &Args, seeds: &mut dyn Seeds) {
        let player_act = if act_filter { args.player.and_then(|p| self.room_act(p)) } else { None };
        for index in 0..self.list.len() {
            let quest = &self.list[index];
            if quest.has(event) && (force || quest.active) && player_act.is_none_or(|act| act == quest.act) {
                self.call(index, event, args, seeds);
            }
        }
    }

    /// Invoke one quest's event handler.
    fn call(&mut self, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
        match self.list[index].kind {
            Kind::Warriv => act1::warriv(self, index, event, args),
            Kind::Den => act1::den(self, index, event, args, seeds),
            Kind::Flavie => act1::flavie(self, index, event, args, seeds),
            Kind::Simple37 => act1::simple37(self, index, event, args),
            Kind::Simple38 | Kind::Simple39 | Kind::Simple40 => simple::call(self, index, event, args),
            Kind::TaintedSun => acts::tainted_sun(self, index, event, args, seeds),
            Kind::TerrorsEnd => acts::terrors_end(self, index, event, args, seeds),
            Kind::Unported => {
                let internal = self.list[index].internal;
                self.note(format!("callback {event:#x} of internal quest {internal}"));
            }
            _ => quests::call(self, index, event, args, seeds),
        }
    }

    /// Evaluate the sequence rule for the quest at `index`.
    pub fn sequence_filter(&mut self, index: usize) -> bool {
        let quest = &self.list[index];
        match quest.seq {
            SeqFilter::None => {
                let internal = quest.internal;
                self.note(format!("sequence filter of internal quest {internal}"));
                false
            }
            SeqFilter::Generic(next) => {
                if quest.state != 5 && quest.not_intro {
                    return true;
                }
                self.chain(quest.internal, next)
            }
            SeqFilter::Burial => {
                let quest = &mut self.list[index];
                if quest.state == 0 && quest.not_intro {
                    quest.state = 1;
                    return true;
                }
                if quest.state == 5 || !quest.not_intro {
                    return self.chain(int::BURIAL, Some(int::CAIN));
                }
                true
            }
            SeqFilter::TerrorsEnd => {
                let quest = &mut self.list[index];
                if quest.state == 0 && quest.not_intro {
                    quest.state = 1;
                }
                true
            }
            SeqFilter::Quest => quests::seq(self, index),
        }
    }

    pub fn chain(&mut self, from: u8, next: Option<u8>) -> bool {
        let Some(next) = next else {
            self.note(format!("sequence id of internal quest {from}"));
            return false;
        };
        match self.find(next) {
            Some(index) => self.sequence_filter(index),
            None => false,
        }
    }

    /// Store the previous state and optionally notify eligible players in unit order.
    pub fn set_prev_and_notify(&mut self, index: usize, prev: u8, execute: bool) {
        self.list[index].prev = prev;
        if !execute {
            return;
        }
        let (real, internal) = (self.list[index].real, self.list[index].internal);
        for player in self.player_order() {
            self.notify_update(player, real, internal);
        }
    }

    /// Skip completed and previously finished records unless JustCompleted or CannotComplete is
    /// set.
    pub fn notify_update(&mut self, player: usize, real: u8, internal: u8) {
        let record = &self.players[player].record;
        let finished = get(record, real, qs::COMPLETED) || get(record, real, qs::FINISHED_PREVIOUS);
        if finished && !get(record, real, qs::JUST_COMPLETED) && !get(record, real, qs::CANNOT_COMPLETE) {
            return;
        }
        self.send_quest_update(player, internal);
    }

    /// Compute the default log state from shared progress and the player's record.
    pub fn display_state(quest: &QuestData, record: &Record) -> u8 {
        let cannot = get(record, quest.real, qs::CANNOT_COMPLETE);
        if quest.state >= quest.init_no {
            if get(record, quest.real, qs::JUST_COMPLETED) {
                quest.prev
            } else if quest.internal == int::CAIN && cannot {
                if quest.state == 6 { 0xC } else { quest.prev }
            } else if quest.internal == int::TAINTED_SUN {
                if quest.prev == 4 { 4 } else { 0xC }
            } else {
                0xC
            }
        } else if cannot {
            0xC
        } else if quest.internal == int::CAIN && quest.prev == 6 && !get(record, quest.real, qs::JUST_COMPLETED) {
            0xC
        } else {
            quest.prev
        }
    }

    /// Send the current state and any quest-specific counter to one player.
    pub fn send_quest_update(&mut self, player: usize, internal: u8) {
        let Some(index) = self.find(internal) else { return };
        let Some(level) = self.players[player].level else { return };
        if level == 0 {
            return;
        }
        let quest = &self.list[index];
        if quest.act != act_of_level(level) {
            return;
        }
        let record = &self.players[player].record;
        let state = match quest.status {
            StatusFilter::None => Self::display_state(quest, record),
            StatusFilter::False => 0,
            StatusFilter::Quest => self.quest_status(index, player).unwrap_or(0),
        };
        let quest = &self.list[index];
        let value = match quest.real {
            real::DEN => quest.sp.den_left as u16,
            real::RESCUE => a5q2::remaining_prisoners(&quest.sp.a5q2),
            _ => 0,
        };
        let packet = quest_state(internal, quest.packet_flags, state, value);
        self.send(player, packet);
    }

    /// Send state 0xC unless the player's level is zero or below the minimum act.
    pub fn send_quest_state_packet(&mut self, player: usize, quest: u8, min_act: u8) {
        if let Some(level) = self.players[player].level {
            if level == 0 || act_of_level(level) < min_act {
                return;
            }
        }
        self.send(player, quest_state(quest, 0, 0xC, 0));
    }

    /// Send the player's record in 0x28 type 6.
    pub fn send_quest_info(&mut self, player: usize) {
        let packet = quest_info(6, 0, &self.players[player].record, 0);
        self.send(player, packet);
    }

    /// Send the shared game flags in 0x29 once the quest set is selected.
    pub fn send_game_quest_record(&mut self, player: usize) {
        if !self.picked {
            self.note("0x29 before the quest set was picked");
            return;
        }
        let packet = encode(ServerMessage::GameQuestInfo(s2c::GameQuestInfo { data: record_bytes(&self.flags) }));
        self.send(player, packet);
    }

    /// Send 0x28 type 6 followed by 0x89 to each player.
    pub fn notify_players_about_event(&mut self, event: u8) {
        self.event_id = event;
        for player in self.player_order() {
            self.send_quest_info(player);
            let packet = encode(ServerMessage::UniqueEvent(s2c::UniqueEvent { event }));
            self.send(player, packet);
        }
    }

    /// Mark eligible players JustCompleted and RewardAwaits, optionally playing a sound.
    pub fn set_success_finish_states(&mut self, guids: &[u32], quest: u8, sound: u16) {
        for &guid in guids {
            let Some(player) = self.player_by_guid(guid) else { continue };
            let record = &mut self.players[player].record;
            if get(record, quest, qs::COMPLETED) || get(record, quest, qs::REWARD_AWAITS) {
                continue;
            }
            set(record, quest, qs::JUST_COMPLETED);
            set(record, quest, qs::REWARD_AWAITS);
            if sound != 0 {
                self.sound(player, sound);
            }
        }
    }

    /// Stop tracking a player once both RewardAwaits and Completed are set.
    pub fn set_reward_and_finish_flags(&mut self, index: usize, player: usize) {
        let real = self.list[index].real;
        let record = &self.players[player].record;
        if !get(record, real, qs::REWARD_AWAITS) || !get(record, real, qs::COMPLETED) || self.list[index].guids.is_empty() {
            return;
        }
        let guid = self.players[player].guid;
        guid_remove(&mut self.list[index].guids, guid);
    }

    /// Check whether the player is on this quest's participation list.
    pub fn has_participated(&self, index: usize, player: usize) -> bool {
        self.list[index].guids.contains(&self.players[player].guid)
    }

    /// Remove the event player from the quest's tracking list.
    pub fn remove_player_from_quest(&mut self, index: usize, args: &Args) {
        if self.list[index].guids.is_empty() {
            return;
        }
        let guid = args.player.map_or(u32::MAX, |p| self.players[p].guid);
        guid_remove(&mut self.list[index].guids, guid);
    }

    /// Set a game-wide quest flag.
    pub fn set_game_flag(&mut self, quest: u8, state: u8) {
        set(&mut self.flags, quest, state);
    }

    /// Read a game-wide quest flag.
    pub fn game_flag(&self, quest: u8, state: u8) -> bool {
        get(&self.flags, quest, state)
    }

    /// Prepend matching dialogue entries for the NPC, mapping menu flag 1 to 0.
    pub fn add_gossip(&mut self, index: usize, monstats: i32, table: usize) {
        let entries: Vec<(u8, u16)> = self.list[index]
            .gossip
            .get(table)
            .map(|rows| rows.iter().filter(|row| i32::from(row.0) == monstats).map(|row| (if row.2 == 1 { 0 } else { row.2 }, row.1)).collect())
            .unwrap_or_default();
        match self.text.as_mut() {
            Some(text) => {
                for entry in entries {
                    text.insert(0, entry);
                }
            }
            None => self.note("gossip text outside an NPC activation"),
        }
    }

    /// Prepend a timer or defer insertion until the current pass ends.
    pub fn add_timer(&mut self, quest: u8, callback: TimerFn, timeout: i32) {
        let ticks = clock::deadline(self.tick as u32, timeout as u32) as i32;
        let timer = QuestTimer { quest, callback, ticks, timeout };
        if self.executing {
            self.added_while_executing.push(timer);
        } else {
            self.timers.insert(0, timer);
        }
    }

    /// Run [`clock::process`] every 20 game frames.
    pub fn process_timers(&mut self, seeds: &mut dyn Seeds) {
        self.process_timers_with(|q, index, callback| q.fire_timer(index, callback, seeds));
    }

    /// Keep a single traversal even when consecutive callbacks need different acts.
    pub(crate) fn process_timers_with(&mut self, mut dispatch: impl FnMut(&mut Self, usize, TimerFn) -> bool) {
        self.executing = true;
        let Ok(()) = clock::process(&mut TimerPass { quests: self, dispatch: &mut dispatch });
        self.executing = false;
        for timer in std::mem::take(&mut self.added_while_executing) {
            self.timers.insert(0, timer);
        }
    }

    /// Run one due callback. A true result removes the timer.
    pub(crate) fn fire_timer(&mut self, index: usize, callback: TimerFn, seeds: &mut dyn Seeds) -> bool {
        match callback {
            TimerFn::DenNotify => act1::den_timer(self, index),
            TimerFn::CheckDarkness => acts::check_darkness(self, index),
            TimerFn::QuitAfterDiablo => acts::quit_after_diablo(self, index, seeds),
            TimerFn::Quest(tag) => quests::timer(self, index, tag, seeds),
        }
    }

    /// Select the quest set on first join, run the appropriate handlers and send the player's quest
    /// state.
    pub fn on_player_join(&mut self, player: usize, experience_frame: i32, seeds: &mut dyn Seeds) {
        let args = Args { player: Some(player), ..Args::default() };
        if self.picked {
            for index in 0..self.list.len() {
                if self.list[index].has(ev::JOINED_GAME) {
                    self.call(index, ev::JOINED_GAME, &args, seeds);
                }
            }
        } else {
            self.picked = true;
            if experience_frame == 0 {
                if self.reconnect_mode {
                    for row in &EXTENDED {
                        if row.field3 != 0 {
                            continue;
                        }
                        let record = &self.players[player].record;
                        if get(record, row.real, qs::COMPLETED) || get(record, row.real, qs::FINISHED_PREVIOUS) {
                            // Retire already finished quests before running start handlers.
                            let index = self.find(row.internal).expect("allocated quest");
                            let quest = &mut self.list[index];
                            quest.not_intro = false;
                            quest.active = false;
                            quest.prev = 0;
                            set(&mut self.flags, row.real, qs::FINISHED_PREVIOUS);
                        }
                    }
                }
                for index in 0..self.list.len() {
                    if self.list[index].has(ev::STARTED_GAME) {
                        self.call(index, ev::STARTED_GAME, &args, seeds);
                    }
                }
            }
            for internal in [int::DEN, int::RADAMENT, int::GOLDEN_BIRD, int::FALLEN_ANGEL, int::SIEGE] {
                let index = self.find(internal).expect("allocated quest");
                self.sequence_filter(index);
                if internal == int::GOLDEN_BIRD {
                    self.note("A3Q1 sequence filter's Blade call");
                }
            }
        }
        // Send introduction flags, personal progress and shared flags in order.
        let flags: Vec<u8> = EXTENDED.iter().map(|row| u8::from(self.quest(row.internal).not_intro)).collect();
        self.send(player, encode(ServerMessage::QuestIntroFlags(s2c::QuestIntroFlags { flags })));
        self.send_quest_info(player);
        self.send_game_quest_record(player);
        let den = self.quest(int::DEN);
        if den.not_intro && den.state >= 4 {
            self.send(player, encode(ServerMessage::UniqueEvent(s2c::UniqueEvent { event: 0 })));
        }
    }

    /// Dispatch the area change after updating the player's level.
    pub fn on_player_entered_area(&mut self, player: usize, old: i32, new: i32, seeds: &mut dyn Seeds) {
        let args = Args { player: Some(player), old, new, ..Args::default() };
        self.broadcast(ev::LEVEL_CHANGE, true, false, &args, seeds);
    }

    /// Credit the killer or the owner of the killing minion. For a superunique, `boss_hc_idx`
    /// identifies its table entry.
    pub fn on_monster_killed(&mut self, victim: Target, killer: Option<usize>, boss_hc_idx: Option<i32>, seeds: &mut dyn Seeds) {
        if !self.attached.contains_key(&victim.unit()) {
            return;
        }
        let mut force = matches!(boss_hc_idx, Some(0x1A | 0x1B | 0x1D | 0x24..=0x27 | 0x2A..=0x2D | 0x3C));
        if matches!(victim.class, 0xF2 | 0xF3 | 0x187 | 0x220) {
            force = true;
        }
        self.units.insert(victim.unit(), victim);
        let args = Args { player: killer, target: Some(victim), ..Args::default() };
        self.dispatch_to_unit(ev::MONSTER_KILLED, force, &args, seeds);
    }

    /// Visit the target's attached quests newest first.
    pub fn dispatch_to_unit(&mut self, event: u8, force: bool, args: &Args, seeds: &mut dyn Seeds) {
        let Some(target) = args.target else { return };
        let Some(list) = self.attached.get(&target.unit()).cloned() else { return };
        for internal in list {
            let Some(index) = self.find(internal) else { continue };
            let quest = &self.list[index];
            if quest.has(event) && (quest.active || force) {
                self.call(index, event, args, seeds);
            }
        }
    }

    /// Notify the item's quests of pickup.
    pub fn on_item_picked_up(&mut self, player: usize, item: Target, seeds: &mut dyn Seeds) {
        let args = Args { player: Some(player), target: Some(item), ..Args::default() };
        self.dispatch_to_unit(ev::ITEM_PICKED_UP, false, &args, seeds);
    }

    /// Notify the item's quests of a drop.
    pub fn on_item_dropped(&mut self, player: usize, item: Target, seeds: &mut dyn Seeds) {
        let args = Args { player: Some(player), target: Some(item), ..Args::default() };
        self.dispatch_to_unit(ev::ITEM_DROPPED, false, &args, seeds);
    }

    /// Dispatch event 9 for each carried quest item using its one-based quest number, then force
    /// event 10 for all quests across acts. Record invalid quest numbers.
    pub fn on_player_disconnect(&mut self, player: usize, seeds: &mut dyn Seeds) {
        self.disconnect_with_lookup(player, None, seeds);
    }

    fn disconnect_with_lookup(&mut self, player: usize, lookup: Option<Vec<QuestItem>>, seeds: &mut dyn Seeds) {
        // Item callbacks resolve their target GUID against the unfiltered inventory.
        let items = self.players[player].items.clone();
        for item in items.iter().filter(|item| item.quest != 0) {
            let internal = item.quest - 1;
            let target = Target { guid: item.guid, class: 0, unit_type: unit::ITEM, ..Target::default() };
            let args = Args { player: Some(player), target: Some(target), ..Args::default() };
            if let Some(index) = self.find(internal) {
                if self.list[index].has(ev::ITEM_DISCONNECT) {
                    self.call(index, ev::ITEM_DISCONNECT, &args, seeds);
                }
            }
        }
        if let Some(items) = lookup {
            self.players[player].items = items;
        }
        let args = Args { player: Some(player), ..Args::default() };
        self.broadcast(ev::PLAYER_LEFT, true, false, &args, seeds);
    }

    /// Attach the quest specified by the level to a monster.
    pub fn attach(&mut self, guid: u32, internal: u8) -> bool {
        self.attach_unit(UnitRef { unit_type: unit::MONSTER, guid }, internal)
    }

    /// Prepend an existing quest to a unit's event list unless already attached.
    pub fn attach_unit(&mut self, unit: UnitRef, internal: u8) -> bool {
        if self.find(internal).is_none() {
            return false;
        }
        let list = self.attached.entry(unit).or_default();
        if list.contains(&internal) {
            return false;
        }
        list.insert(0, internal);
        true
    }

    /// Register only a successful creation. Callers that track the returned GUID or have
    /// their own retry must never leave a second, untracked spawn in the request queue.
    fn spawn_now(&mut self, spawn: &Spawn, seeds: &mut dyn Seeds) -> Option<Target> {
        let unit = if let Spawn::Portal { room, .. } = spawn {
            let placement = if self.room_level(*room).is_some_and(|level| hooks::portal_from_duriel(self, level)) {
                PortalReturn::Tyrael
            } else {
                PortalReturn::Standard
            };
            seeds.spawn_portal(spawn, placement)
        } else {
            seeds.spawn(spawn)
        }?;
        self.units.insert(unit.unit(), unit);
        Some(unit)
    }

    /// Try to spawn a unit immediately. Queue deferred creations unless the quest requires
    /// the result during this callback.
    pub fn spawn(&mut self, spawn: Spawn, seeds: &mut dyn Seeds) -> Option<Target> {
        match self.spawn_now(&spawn, seeds) {
            Some(unit) => Some(unit),
            // The Gidbinn callback arms the drop only for a returned leader. Retrying later
            // would consume another placement roll and create an untracked pack.
            None if matches!(spawn, Spawn::UniquePack { .. }) => None,
            None => {
                self.request(Request::Spawn(spawn));
                None
            }
        }
    }

    /// Look up a world unit by type and ID.
    pub fn unit(&self, unit_type: u8, guid: u32) -> Option<Target> {
        self.units.get(&UnitRef { unit_type, guid }).copied()
    }

    /// Count a spawned monster, excluding summoned minions.
    pub fn count_spawn(&mut self, level: i32) {
        self.regions.entry(level).or_default().spawn += 1;
    }

    /// Adjust the level's spawn count with wrapping unsigned arithmetic.
    pub fn shift_spawn(&mut self, level: i32, shift: i32) {
        let region = self.regions.entry(level).or_default();
        region.spawn = region.spawn.wrapping_add(shift as u32);
        region.spawn_shift += shift;
    }

    /// Count kills of hostile monsters (alignment 0) with flag 2 clear.
    pub fn count_kill(&mut self, level: i32) {
        self.regions.entry(level).or_default().kill += 1;
    }

    /// Record a room visited by spawn checks and the level's room total.
    pub fn count_room(&mut self, level: i32, level_rooms: i32) {
        let region = self.regions.entry(level).or_default();
        region.rooms_count += 1;
        region.level_rooms = level_rooms;
    }

    /// Send 0x8A when an active quest in the client's act offers an interaction with this NPC.
    pub fn npc_wants_interact(&mut self, player: usize, npc: Target, interact_flag: bool) -> bool {
        if !interact_flag {
            return false;
        }
        if !self.picked {
            self.note("QuestNpcWantsInteract before the quest set was picked (halts)");
            return false;
        }
        let act = self.players[player].client_act;
        for index in 0..self.list.len() {
            if self.list[index].act != act {
                continue;
            }
            let Some(active) = self.active_filter(index, npc.class, player) else {
                let internal = self.list[index].internal;
                self.note(format!("active filter of internal quest {internal}"));
                continue;
            };
            if active {
                let packet = encode(ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: npc.guid }));
                self.send(player, packet);
                return true;
            }
        }
        false
    }

    /// Check whether this NPC has a quest prompt. Return `None` for an unavailable filter.
    pub fn active_filter(&self, index: usize, class: i32, player: usize) -> Option<bool> {
        let quest = &self.list[index];
        let record = &self.players[player].record;
        Some(match quest.kind {
            Kind::Warriv => act1::warriv_active(class, record),
            Kind::Den => act1::den_active(quest, class, record),
            Kind::Flavie => act1::flavie_active(self, class, record),
            Kind::Simple37 => act1::simple37_active(class, record, self.players[player].spoken),
            Kind::Simple38 | Kind::Simple39 | Kind::Simple40 => simple::active(self, quest.kind, class, player),
            Kind::TaintedSun => acts::tainted_sun_active(quest, class, record),
            Kind::TerrorsEnd => acts::terrors_end_active(self.expansion, quest, class, record),
            Kind::Unported => return None,
            _ => return quests::active(self, index, class, player),
        })
    }

    /// Begin an NPC interaction and send 0x27, 0x29 and the 0x28 record.
    pub fn begin_npc_interaction(&mut self, player: usize, npc: Target, action: u8, seeds: &mut dyn Seeds) -> bool {
        // The first close in Tristram lets Cain leave once existing conversations finish.
        if npc.class == a1q4::CAIN_TRISTRAM && hooks::is_tristram_active(self) {
            return false;
        }
        let client = self.players[player].client;
        if self.sessions.contains(&(npc.guid, client)) {
            return false;
        }
        self.sessions.push((npc.guid, client));
        // New interactions begin in state 0.
        self.moved_sessions.retain(|&session| session != (npc.guid, client));
        self.trade_sessions.retain(|&session| session != (npc.guid, client));
        let text = self.npc_text(player, Some(npc), seeds);
        self.send(player, npc_info(npc.unit_type, npc.guid, &text));
        self.send_game_quest_record(player);
        let packet = quest_info(1, npc.guid, &self.players[player].record, action);
        self.send(player, packet);
        true
    }

    /// Dispatch event 0 with a fresh dialogue list, newest entries first.
    fn npc_text(&mut self, player: usize, target: Option<Target>, seeds: &mut dyn Seeds) -> Vec<(u8, u16)> {
        let outer = self.text.replace(Vec::new());
        let args = Args { player: Some(player), target, ..Args::default() };
        self.broadcast(ev::NPC_ACTIVATE, true, true, &args, seeds);
        let text = std::mem::replace(&mut self.text, outer).unwrap_or_default();
        if text.len() > 8 {
            self.note("BuildPacket0x27Messages with more than 8 entries (halts)");
        }
        text
    }

    /// Send the NPC's gossip packet.
    pub fn send_npc_gossip(&mut self, player: usize, target: Option<Target>, seeds: &mut dyn Seeds) {
        let text = self.npc_text(player, target, seeds);
        let (unit_type, guid) = target.map_or((6, u32::MAX), |t| (t.unit_type, t.guid));
        self.send(player, npc_info(unit_type, guid, &text));
        self.send_game_quest_record(player);
    }

    /// On command 0x30, dispatch deactivation before closing the session.
    pub fn end_npc_interaction(&mut self, player: usize, npc: Target, seeds: &mut dyn Seeds) {
        let client = self.players[player].client;
        let args = Args { player: Some(player), target: Some(npc), ..Args::default() };
        self.broadcast(ev::NPC_DEACTIVATE, true, true, &args, seeds);
        self.sessions.retain(|&session| session != (npc.guid, client));
    }

    /// Dispatch the selected message with the NPC resolved from its ID.
    pub fn on_npc_gossip(&mut self, player: usize, npc: Option<Target>, index: u16, seeds: &mut dyn Seeds) {
        let args = Args { player: Some(player), target: npc, old: npc.map_or(0, |t| t.class), new: i32::from(index) };
        self.broadcast(ev::NPC_MESSAGE, true, true, &args, seeds);
    }

    /// Check whether this client is interacting with the NPC.
    pub fn npc_busy(&self, npc_guid: u32, client: Option<usize>) -> bool {
        self.sessions.iter().any(|&(guid, with)| guid == npc_guid && client.is_none_or(|c| c == with))
    }

    /// Only clear the target if the player is still interacting with this NPC.
    pub(crate) fn clear_ai_sub(&mut self, npc: UnitRef) {
        self.stop_npc_sessions(npc, |q, client| {
            if let Some(player) = q.player_by_client(client)
                && q.players[player].interacting == Some(npc)
            {
                q.players[player].interacting = None;
            }
            q.request(Request::ClearAiSub { unit: npc, client });
        });
    }

    /// Finish each conversation newest first, including its quest callback before the next stop.
    fn stop_npc_sessions(&mut self, npc: UnitRef, on_stop: impl Fn(&mut Self, usize)) {
        let clients: Vec<_> = self.sessions.iter().rev().filter(|s| s.0 == npc.guid).map(|s| s.1).collect();
        for client in clients {
            let stop = s2c::InteractionTarget { unit_type: npc.unit_type, unit_id: npc.guid, pad_06: 0 };
            self.out.push((client, encode(ServerMessage::InteractionTarget(stop))));
            on_stop(self, client);
        }
        self.sessions.retain(|s| s.0 != npc.guid);
        self.moved_sessions.retain(|s| s.0 != npc.guid);
        self.trade_sessions.retain(|s| s.0 != npc.guid);
    }

    /// Interaction state for this NPC and client, or `None` without a session.
    pub fn npc_session_state(&self, npc_guid: u32, client: usize) -> Option<u8> {
        let session = (npc_guid, client);
        self.sessions
            .contains(&session)
            .then(|| if self.trade_sessions.contains(&session) { 2 } else { u8::from(self.moved_sessions.contains(&session)) })
    }

    /// Advance an interaction from state 1 to trade state 2.
    pub fn npc_move_state_1_to_2(&mut self, npc_guid: u32, client: usize) {
        if self.npc_session_state(npc_guid, client) == Some(1) {
            self.trade_sessions.push((npc_guid, client));
        }
    }

    /// Advance from state 0 to 1. A successful transition lets the caller heal the player.
    pub fn npc_move_state_0_to_1(&mut self, npc_guid: u32, client: usize) -> bool {
        if self.npc_session_state(npc_guid, client) != Some(0) {
            return false;
        }
        self.moved_sessions.push((npc_guid, client));
        true
    }

    /// The player's quest record of the game's difficulty.
    pub fn rec(&self, player: usize) -> &Record {
        &self.players[player].record
    }

    pub fn rec_mut(&mut self, player: usize) -> &mut Record {
        &mut self.players[player].record
    }

    /// Read one flag from the player's quest record.
    pub fn qget(&self, player: usize, quest: u8, state: u8) -> bool {
        get(&self.players[player].record, quest, state)
    }

    /// Set one flag in the player's quest record.
    pub fn qset(&mut self, player: usize, quest: u8, state: u8) {
        set(&mut self.players[player].record, quest, state);
    }

    /// Clear one flag in the player's quest record.
    pub fn qunset(&mut self, player: usize, quest: u8, state: u8) {
        unset(&mut self.players[player].record, quest, state);
    }

    /// Completed or RewardAwaits (the usual "nothing to do" guard).
    pub fn done(&self, player: usize, quest: u8) -> bool {
        self.qget(player, quest, qs::COMPLETED) || self.qget(player, quest, qs::REWARD_AWAITS)
    }

    /// Player ID for the event, or `u32::MAX` without a player.
    pub fn arg_guid(&self, args: &Args) -> u32 {
        args.player.map_or(u32::MAX, |p| self.players[p].guid)
    }

    /// Clear packet flags, set the previous state and run the quest's notifier for every player in
    /// unit order.
    pub fn notify_with(&mut self, index: usize, prev: u8, notifier: fn(&mut Quests, usize, usize)) {
        self.list[index].packet_flags = 0;
        self.list[index].prev = prev;
        for player in self.player_order() {
            notifier(self, index, player);
        }
    }

    /// Visit players in unit table order.
    pub fn for_players(&mut self, index: usize, f: fn(&mut Quests, usize, usize)) {
        for player in self.player_order() {
            f(self, index, player);
        }
    }

    pub fn notify(&mut self, index: usize, flags: u8, prev: u8, execute: bool) {
        self.list[index].packet_flags = flags;
        self.set_prev_and_notify(index, prev, execute);
    }

    /// Find the carried item by ID, falling back to the code supplied as the target class.
    pub fn item_code(&self, player: usize, target: Option<Target>) -> u32 {
        let Some(target) = target else { return 0 };
        self.players[player].items.iter().find(|item| item.guid == target.guid).map_or(target.class as u32, |item| item.code)
    }

    /// Request a ground reward and report whether it dropped.
    pub fn reward_drop(&mut self, at: UnitRef, code: u32, quality: u8, seeds: &mut dyn Seeds) -> bool {
        self.spawn(Spawn::ItemDrop { at, code, level: -1, quality }, seeds).is_some()
    }

    /// Check the player's inventory for the item code.
    pub fn has_item(&self, player: usize, code: u32) -> bool {
        self.players[player].has_item(code)
    }

    fn forget_item(&mut self, player: usize, code: u32) {
        let items = &mut self.players[player].items;
        if let Some(at) = items.iter().position(|item| item.code == code) {
            items.remove(at);
        }
    }

    /// Consume the item before the callback creates a replacement or sends quest updates.
    fn remove_item_now(&mut self, player: usize, code: u32, seeds: &mut dyn Seeds) {
        self.forget_item(player, code);
        seeds.remove_quest_item_now(self.players[player].client, code);
    }

    /// Remove the first carried item with this code.
    pub fn remove_item(&mut self, player: usize, code: u32) {
        self.forget_item(player, code);
        let client = self.players[player].client;
        self.request(Request::RemoveItem { client, code });
    }

    /// Request an inventory reward with optional ground fallback.
    pub fn reward_item(&mut self, player: usize, code: u32, level: i32, quality: u8, must_drop: bool) {
        let client = self.players[player].client;
        self.request(Request::RewardItem { client, code, level, quality, must_drop });
    }

    /// Add to a player's stat.
    pub fn add_stat(&mut self, player: usize, stat: u16, value: i32) {
        if stat == STAT_NEWSKILLS {
            self.players[player].new_skills += value;
        }
        let client = self.players[player].client;
        self.request(Request::AddStat { client, stat, value });
    }

    /// The act of the player's room level, `None` without a room or on level 0.
    pub fn player_act(&self, player: usize) -> Option<u8> {
        self.players[player].level.filter(|&level| level != 0).map(act_of_level)
    }

    /// Grant JustCompleted and RewardAwaits to party members in the requested act who have neither
    /// Completed nor RewardAwaits. Determine the act from the room.
    pub fn reward_party(&mut self, player: usize, quest: u8, act: u8) {
        let party = self.players[player].party;
        if party == u16::MAX {
            return;
        }
        for member in self.party_members(party) {
            if self.done(member, quest) || self.player_act(member) != Some(act) {
                continue;
            }
            self.qset(member, quest, qs::JUST_COMPLETED);
            self.qset(member, quest, qs::REWARD_AWAITS);
        }
    }

    /// Check whether the player is in the target room or one of its adjacent rooms.
    pub fn near_room(&self, player: usize, room: Option<u32>) -> bool {
        let (Some(room), Some(own)) = (room, self.players[player].room) else { return false };
        own == room || self.adjacent_rooms.get(&room).is_some_and(|rooms| rooms.contains(&own))
    }

    /// Look up the level containing a room.
    pub fn room_level(&self, room: Option<u32>) -> Option<i32> {
        room.and_then(|room| self.room_levels.get(&room).copied())
    }

    /// Return the quest's custom log state if its filter supplies one.
    pub fn quest_status(&mut self, index: usize, player: usize) -> Option<u8> {
        quests::status(self, index, player)
    }

    /// Drain one client's packets in send order.
    pub fn drain(&mut self) -> Vec<(usize, Vec<u8>)> {
        std::mem::take(&mut self.out)
    }
}

/// Unspent skill points.
pub const STAT_NEWSKILLS: u16 = 5;
/// Unspent stat points.
pub const STAT_STATPTS: u16 = 4;

/// NPC dialogue packet 0x27.
/// Octagonal distance between two positions.
pub fn distance_to_coords(ux: i32, uy: i32, x: i32, y: i32) -> i32 {
    let (dx, dy) = ((ux - x).abs(), (uy - y).abs());
    if dx > dy { (dy + dx * 2) / 2 } else { (dx + dy * 2) / 2 }
}

pub fn npc_info(unit_type: u8, unit_id: u32, text: &[(u8, u16)]) -> Vec<u8> {
    let entries = text.iter().take(8).map(|&(menu, string_id)| s2c::NpcMenuEntry { menu, padding: 0, string_id }).collect();
    encode(ServerMessage::NpcInfo(s2c::NpcInfo { unit_type, unit_id, count: text.len() as u8, padding: 0, entries }))
}

/// Map NPC class IDs to saved introduction bits.
pub fn spoken_bit(npc: i32) -> u32 {
    match npc {
        0x93 => 1,
        0x94 => 2,
        0x96 => 3,
        0x9b => 4,
        0x9a => 5,
        0x109 => 6,
        0xaf => 7,
        0xb0 => 8,
        0xb1 => 9,
        0xb2 => 0xa,
        0xca => 0xb,
        0xc8 => 0xc,
        0xd2 => 0xd,
        0xc9 => 0xe,
        0xc6 => 0xf,
        0xc7 => 0x10,
        0xf4 => 0x11,
        0xf5 => 0x12,
        0xf6 => 0x13,
        0xfb => 0x14,
        0xfc => 0x15,
        0xfd => 0x16,
        0xfe => 0x17,
        0xff => 0x18,
        0x100 => 0x19,
        0x101 => 0x1a,
        0x108 => 0x1b,
        0x129 => 0x1c,
        0x1ff => 0x1d,
        0x200 => 0x1e,
        0x201 => 0x1f,
        0x202 => 0x20,
        0x203 => 0x21,
        0x208 => 0x22,
        _ => 0,
    }
}
