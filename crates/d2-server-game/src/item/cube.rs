//! Match and execute Horadric Cube recipes from `cubemain.bin`.

use std::io;
use std::sync::Arc;

use super::affix::{self, ForcedAffixes};
use super::drop::quality;
use super::generate::{self, GenContext, Item, PAGE_NONE, flag, mode, stat};
use super::ground::Loot;
use super::pickup::{UNIT_PLAYER, UPDATE_PUT_IN_CONTAINER, find_grid_position, page_cells};
use super::runeword::STATE_RUNEWORD;
use super::serialize;
use super::stack::update_item_stats;
use super::tables::{ItemTables, Property, i16_at, i32_at, u16_at};
use crate::seed::streams::{GameRng, StreamId};

pub(crate) const CUBEMAIN_MEMBER: &str = r"data\global\excel\cubemain.bin";
const CUBEMAIN_STRIDE: usize = 0x148;

/// Recipe input descriptor (8 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CubeInput {
    pub(crate) flags: u16,
    pub(crate) class: u16,
    pub(crate) unique_id: u16,
    pub(crate) quality: u8,
    pub(crate) quantity: u8,
}

/// Output modifier (0xC bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CubeMod {
    pub(crate) code: i32,
    pub(crate) param: i16,
    pub(crate) min: i16,
    pub(crate) max: i16,
    pub(crate) chance: u8,
}

/// Recipe output descriptor (0x54 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CubeOutput {
    pub(crate) flags: u16,
    pub(crate) class: u16,
    pub(crate) unique_id: u16,
    pub(crate) quality: u8,
    pub(crate) quantity: u8,
    pub(crate) kind: u8,
    pub(crate) lvl: u8,
    pub(crate) plvl: u8,
    pub(crate) ilvl: u8,
    pub(crate) prefixes: [u16; 3],
    pub(crate) suffixes: [u16; 3],
    pub(crate) mods: [CubeMod; 5],
}

/// Compiled recipe row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Recipe {
    pub(crate) enabled: u8,
    pub(crate) ladder: u8,
    pub(crate) min_diff: u8,
    pub(crate) class: u8,
    pub(crate) op: u8,
    pub(crate) param: i32,
    pub(crate) value: i32,
    pub(crate) num_inputs: u8,
    pub(crate) version: u16,
    pub(crate) inputs: [CubeInput; 7],
    pub(crate) outputs: [CubeOutput; 3],
}

/// Output type codes.
pub(crate) mod kind {
    pub(crate) const COW_PORTAL: u8 = 1;
    pub(crate) const PANDEMONIUM_PORTAL: u8 = 2;
    pub(crate) const PANDEMONIUM_FINALE_PORTAL: u8 = 3;
    pub(crate) const RED_PORTAL: u8 = 4;
    pub(crate) const ITEM: u8 = 0xFC;
    pub(crate) const ITEM_TYPE: u8 = 0xFD;
    /// "useitem": the matched input itself.
    pub(crate) const USE_ITEM: u8 = 0xFE;
    /// "usetype": a new item of the matched input's class.
    pub(crate) const USE_TYPE: u8 = 0xFF;
}

/// Input flags and upgrade bits.
pub(crate) mod input_flag {
    pub(crate) const ITEM: u16 = 1;
    pub(crate) const TYPE: u16 = 2;
    pub(crate) const NOS: u16 = 4;
    pub(crate) const SOCK: u16 = 8;
    pub(crate) const ETH: u16 = 0x10;
    pub(crate) const NOE: u16 = 0x20;
    pub(crate) const NAMED: u16 = 0x40;
    pub(crate) const UPG: u16 = 0x80;
    pub(crate) const BAS: u16 = 0x100;
    pub(crate) const EXC: u16 = 0x200;
    pub(crate) const ELI: u16 = 0x400;
    pub(crate) const NRU: u16 = 0x800;
}

/// Output flags and upgrade bits.
pub(crate) mod output_flag {
    pub(crate) const MOD: u16 = 1;
    pub(crate) const SOCK: u16 = 2;
    pub(crate) const ETH: u16 = 4;
    pub(crate) const NAMED: u16 = 8;
    pub(crate) const UNS: u16 = 0x10;
    pub(crate) const REM: u16 = 0x20;
    pub(crate) const REG: u16 = 0x40;
    pub(crate) const EXC: u16 = 0x80;
    pub(crate) const ELI: u16 = 0x100;
    pub(crate) const REP: u16 = 0x200;
    pub(crate) const RCH: u16 = 0x400;
}

impl Recipe {
    fn from_row(r: &[u8]) -> Self {
        let mut inputs = [CubeInput::default(); 7];
        for (k, input) in inputs.iter_mut().enumerate() {
            let at = 0x14 + 8 * k;
            *input = CubeInput {
                flags: u16_at(r, at),
                class: u16_at(r, at + 2),
                unique_id: u16_at(r, at + 4),
                quality: r[at + 6],
                quantity: r[at + 7],
            };
        }
        let mut outputs = [CubeOutput::default(); 3];
        for (k, out) in outputs.iter_mut().enumerate() {
            let at = 0x4C + 0x54 * k;
            let mut mods = [CubeMod::default(); 5];
            for (m, slot) in mods.iter_mut().enumerate() {
                let mat = at + 0x18 + 0xC * m;
                *slot = CubeMod {
                    code: i32_at(r, mat),
                    param: i16_at(r, mat + 4),
                    min: i16_at(r, mat + 6),
                    max: i16_at(r, mat + 8),
                    chance: r[mat + 0xA],
                };
            }
            *out = CubeOutput {
                flags: u16_at(r, at),
                class: u16_at(r, at + 2),
                unique_id: u16_at(r, at + 4),
                quality: r[at + 6],
                quantity: r[at + 7],
                kind: r[at + 8],
                lvl: r[at + 9],
                plvl: r[at + 0xA],
                ilvl: r[at + 0xB],
                prefixes: [u16_at(r, at + 0xC), u16_at(r, at + 0xE), u16_at(r, at + 0x10)],
                suffixes: [u16_at(r, at + 0x12), u16_at(r, at + 0x14), u16_at(r, at + 0x16)],
                mods,
            };
        }
        Self {
            enabled: r[0],
            ladder: r[1],
            min_diff: r[2],
            class: r[3],
            op: r[4],
            param: i32_at(r, 8),
            value: i32_at(r, 0xC),
            num_inputs: r[0x10],
            version: u16_at(r, 0x12),
            inputs,
            outputs,
        }
    }
}

/// Decode the compiled recipe table.
pub(crate) fn parse_cubemain(bytes: &[u8]) -> io::Result<Vec<Recipe>> {
    let (_, records) = crate::preset_resources::table_records(bytes, "cubemain.bin", CUBEMAIN_STRIDE)?;
    Ok(records.chunks_exact(CUBEMAIN_STRIDE).map(Recipe::from_row).collect())
}

/// Cube storage page.
pub(crate) const PAGE_CUBE: u8 = 3;
/// Transmutation sound played on the player.
pub(crate) const SOUND_TRANSMUTE: u16 = 4;
/// Maximum player level.
const MAX_LEVEL: i32 = 99;
/// Track up to 48 cube items during input matching.
const USED_FLAGS: usize = 0x30;
/// Cloning sets the magical flag on the source.
pub(crate) const FLAG_MAGICAL: u32 = 0x0800_0000;
/// Broken and restored item flags.
const FLAG_BROKEN: u32 = flag::BROKEN;
const FLAG_RESTORED: u32 = flag::RESTORED;
/// Charged skill stat.
const STAT_ITEM_CHARGED_SKILL: u32 = 0xCC;
/// Creation flag that prevents ethereal output.
const FLAG_BOUGHT: u32 = 0x2;
/// Quest outputs for the Horadric Staff and Khalim's Will.
const CODE_HORADRIC_STAFF: u32 = u32::from_le_bytes(*b"hst ");
const CODE_KHALIMS_WILL: u32 = u32::from_le_bytes(*b"qf2 ");
/// An empty uber or ultra code.
const NO_CODE: u32 = 0x2020_2020;
/// Tampered quality ID.
const QUALITY_TAMPERED: u8 = 9;

/// Player and game inputs for recipe matching.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CubePlayer {
    pub(crate) guid: u32,
    pub(crate) class_id: i32,
    /// Current stat value.
    pub(crate) level: i32,
    pub(crate) difficulty: u8,
    pub(crate) expansion: bool,
    /// Item format used for recipe eligibility.
    pub(crate) item_format: u16,
    /// Skip ladder recipes for single-player network hosts.
    pub(crate) ladder_excluded: bool,
}

/// Local day of month and weekday, with Sunday numbered zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalDate {
    pub(crate) day: u16,
    pub(crate) day_of_week: u16,
}

/// How a recipe `op` reads a stat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatRead {
    /// Current stat value.
    Current,
    /// Unit stat value.
    Base,
    /// Stat bonus from modifier lists.
    Bonus,
}

/// Portal requests keep the original output level, before item-level clamping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpecialOutput {
    Cow,
    Pandemonium,
    PandemoniumFinale,
    RedPortal { recipe: usize, level: u8, limit: u8 },
}

/// The game side of a transmute: the clock, the player stats and the special outputs.
pub(crate) trait CubeHost {
    /// Read local time once per nonempty transmutation.
    fn local_date(&mut self) -> LocalDate;
    /// The player stat of a recipe `op` 3..14.
    fn player_stat(&mut self, read: StatRead, stat: i32) -> i32;
    /// Only a successful opening consumes the ingredients.
    fn special_output(&mut self, output: SpecialOutput) -> bool;
}

/// Quest notifications for created outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CubeQuestHook {
    /// Horadric Staff assembled.
    StaffAssembled,
    /// Khalim's Will assembled.
    KhalimsWill,
}

/// One output change in execution order. `input` indexes the cube list and `unit` counts newly
/// created or cloned items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CubeStep {
    /// Invoke a special output by type.
    Special { kind: u8 },
    /// Clone an input.
    CloneInput { input: usize, sockets: bool },
    /// Initialize base stats for a modified output's new class.
    InitBaseStats { class: i32 },
    /// Generate an item with its creation parameters.
    Create { class: i32, quality: i32, file_index: i32, item_level: i32, flags: u32 },
    /// Strip the runeword.
    RemoveRuneword { unit: usize },
    /// Clone a removed socket filler by zero-based position.
    ExtractFiller { filler: usize },
    /// Select an affix for a tampered output.
    Tamper { unit: usize },
    /// Repair a broken output.
    ProcessFlags { unit: usize },
    /// Refill skill charges.
    Recharge { unit: usize },
    /// Apply a recipe modifier that passed its chance roll.
    ApplyMod { unit: usize, code: i32, param: i32, min: i32, max: i32 },
    /// Set quantity or durability.
    SetStat { unit: usize, stat: u32, value: i32 },
    /// Roll the number of sockets.
    Sockets { unit: usize, count: i32 },
    /// Remove a cube item (0x9D action 5).
    Remove { input: usize },
    /// Queue an event sound.
    Sound { event: u16 },
    /// Place the output in the cube.
    ToInventory { unit: usize },
    /// Free an output that did not fit.
    Freed { unit: usize },
    Quest(CubeQuestHook),
}

/// Result of a single transmutation attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Transmute {
    /// The matching recipe row.
    pub(crate) recipe: Option<usize>,
    /// Special outputs requested and their results.
    pub(crate) special: Vec<(u8, bool)>,
    /// Inputs removed in list order (0x9D action 5).
    pub(crate) removed: Vec<u32>,
    /// The outputs placed in the cube (0x9C action 4).
    pub(crate) outputs: Vec<u32>,
    /// The socket fillers a `rem` output extracted and placed in the cube.
    pub(crate) extracted: Vec<u32>,
    /// Discarded outputs that did not fit.
    pub(crate) freed: Vec<u32>,
    pub(crate) quest_hooks: Vec<CubeQuestHook>,
    pub(crate) steps: Vec<CubeStep>,
}

/// First matched item, class for `usetype` or `useitem` and item level.
#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    unit: Option<u32>,
    class_id: i32,
    item_level: i32,
}

/// Draw a bounded value from the game stream.
fn game_draw_below(rng: &mut GameRng, bound: i32) -> u32 {
    if bound <= 0 {
        return 0;
    }
    let value = rng.child_draw(StreamId::Game, "ItemSelectRandomItemClassByType");
    let bound = bound as u32;
    if bound.is_power_of_two() { value & (bound - 1) } else { value % bound }
}

/// Scan up to 256 spawnable classes of the requested type at or below `item_level` from a random
/// start. Return zero without a match.
pub(crate) fn select_random_class_by_type(tables: &ItemTables, rng: &mut GameRng, item_format: u16, item_level: i32, item_type: i32) -> i32 {
    let size = tables.items.len() as i32;
    let first = game_draw_below(rng, size) as i32;
    let mut end = first - 1;
    if end < 0 {
        end = size - 1;
    }
    let mut candidates: Vec<u16> = Vec::new();
    let mut current = first;
    if current != end {
        loop {
            if candidates.len() >= 0x100 {
                break;
            }
            if tables.class_is(current, item_type) {
                let row = tables.item(current).expect("items row");
                if row.spawnable() && (row.version() < 100 || item_format >= 100) && i32::from(row.level()) <= item_level {
                    candidates.push(current as u16);
                }
            }
            current += 1;
            if current >= size {
                current = 0;
            }
            if current == end {
                break;
            }
        }
    }
    if candidates.is_empty() {
        return 0;
    }
    let pick = game_draw_below(rng, candidates.len() as i32) as usize;
    i32::from(candidates[pick])
}

/// An item stat read by an `op`.
fn item_stat(item: &Item, read: StatRead, id: u32) -> i32 {
    match read {
        StatRead::Current => item.stat(id).wrapping_add(affix::mod_total(item, id)),
        StatRead::Base => item.stat(id),
        StatRead::Bonus => affix::mod_total(item, id),
    }
}

/// `(read, comparison)` of the stat `op`s starting at `first` (3 player, 0xF item): within a
/// family of four, 0 passes `>=`, 1 `<=`, 2 `!=`, 3 `==`.
fn stat_op(op: u8, first: u8) -> Option<(StatRead, u8)> {
    let k = op.checked_sub(first)?;
    let read = match k / 4 {
        0 => StatRead::Current,
        1 => StatRead::Base,
        2 => StatRead::Bonus,
        _ => return None,
    };
    Some((read, k % 4))
}

fn stat_passes(cmp: u8, value: i32, threshold: i32) -> bool {
    match cmp {
        0 => value >= threshold,
        1 => value <= threshold,
        2 => value != threshold,
        _ => value == threshold,
    }
}

/// The threshold `value >> valshift` of stat `param`: `Some(None)` when the id is out of range
/// (no check), `None` when it is in range without an `itemstatcost` row (skip).
fn threshold(tables: &ItemTables, param: i32, value: i32) -> Option<Option<i32>> {
    if param < 0 || param > tables.stat_costs.len() as i32 {
        return Some(None);
    }
    let cost = tables.stat_costs.get(param as usize)?;
    Some(Some(value.wrapping_shr(u32::from(cost.val_shift))))
}

/// The upgrade class of a `usetype` / `useitem` output with `exc` / `eli`: the class of the uber
/// or ultra code, a classic game keeping only pre-expansion rows.
fn upgrade_class(tables: &ItemTables, code: u32, expansion: bool) -> Option<i32> {
    if code == NO_CODE {
        return None;
    }
    let class = tables.class_from_code(code)?;
    let row = tables.item(class)?;
    (expansion || row.version() < 100).then_some(class)
}

/// Match an input descriptor against cube items by inventory index.
#[allow(clippy::too_many_arguments)]
fn match_input(
    tables: &ItemTables,
    player: &CubePlayer,
    items: &[Item],
    cube: &[usize],
    recipe: &Recipe,
    slot: usize,
    entries: &mut [Entry; 3],
    used: &mut [bool; USED_FLAGS],
) -> bool {
    let input = recipe.inputs[slot];
    if input.flags & (input_flag::ITEM | input_flag::TYPE) == 0 {
        return true;
    }
    let mut all_singular = true;
    let mut matched = 0;
    let required = i32::from(input.quantity).max(1);
    let input_code = (input.flags & input_flag::ITEM != 0 && input.class != 0xFFFF)
        .then(|| tables.item(i32::from(input.class)).map(|r| r.code()))
        .flatten()
        .unwrap_or(0);
    let output = recipe.outputs[0];
    for (k, &index) in cube.iter().enumerate() {
        let n = k + 1;
        let item = &items[index];
        let Some(row) = tables.item(item.class_id) else { continue };
        let code = item.code;
        let (norm, uber, ultra) = (row.norm_code(), row.uber_code(), row.ultra_code());
        if input.flags & input_flag::ITEM != 0 {
            if input.class != 0xFFFF {
                if input.flags & input_flag::UPG != 0 {
                    let ok = if code == norm {
                        input_code == norm
                    } else if code == uber {
                        input_code == norm || input_code == uber
                    } else if code == ultra {
                        input_code == norm || input_code == uber || input_code == ultra
                    } else {
                        false
                    };
                    if !ok {
                        continue;
                    }
                } else if i32::from(input.class) != item.class_id {
                    continue;
                }
            }
        } else if input.flags & input_flag::TYPE != 0 && !tables.is_a(item.class_id, i32::from(input.class)) {
            continue;
        }
        // Reading a tampered item's total stats has no side effects before the skip.
        if input.quality != 0 && item.quality != i32::from(input.quality) {
            continue;
        }
        if input.flags & input_flag::NAMED != 0 && item.file_index != i32::from(input.unique_id) - 1 {
            continue;
        }
        let sockets = item_stat(item, StatRead::Current, stat::ITEM_NUMSOCKETS) as u8;
        if input.flags & input_flag::NOS != 0 {
            if sockets > 0 {
                continue;
            }
        } else if input.flags & input_flag::SOCK != 0 && sockets == 0 {
            continue;
        }
        let ethereal = item.flags & flag::ETHEREAL != 0;
        if input.flags & input_flag::NOE != 0 {
            if ethereal {
                continue;
            }
        } else if input.flags & input_flag::ETH != 0 && !ethereal {
            continue;
        }
        if input.flags & input_flag::BAS != 0 {
            if code != norm {
                continue;
            }
        } else if input.flags & input_flag::EXC != 0 {
            if code != uber {
                continue;
            }
        } else if input.flags & input_flag::ELI != 0 && code != ultra {
            continue;
        }
        if input.flags & input_flag::NRU != 0 && item.flags & flag::RUNEWORD != 0 {
            continue;
        }
        if recipe.op == 0x1C
            && row.quest()
            && row.quest_diff_check()
            && item_stat(item, StatRead::Current, stat::QUESTITEMDIFFICULTY) < i32::from(player.difficulty)
        {
            continue;
        }
        if slot == 0
            && matches!(output.kind, kind::USE_TYPE | kind::USE_ITEM)
            && output.flags & output_flag::SOCK != 0
            && generate::max_sock_count(tables, item) == 0
        {
            continue;
        }
        if n < USED_FLAGS && used[n - 1] {
            continue;
        }
        if slot == 0 {
            if let Some((read, cmp)) = stat_op(recipe.op, 0xF) {
                match threshold(tables, recipe.param, recipe.value) {
                    None => continue,
                    Some(Some(t)) if !stat_passes(cmp, item_stat(item, read, recipe.param as u32), t) => continue,
                    _ => {}
                }
            } else if recipe.op == 0x1B && item.file_index == recipe.value {
                continue;
            }
            let upgrade = if output.flags & output_flag::EXC != 0 {
                upgrade_class(tables, uber, player.expansion)
            } else if output.flags & output_flag::ELI != 0 {
                upgrade_class(tables, ultra, player.expansion)
            } else {
                None
            };
            for entry in entries.iter_mut() {
                entry.item_level = item.item_level;
                if output.flags & output_flag::MOD != 0 {
                    entry.unit = Some(item.guid);
                }
                if output.kind == kind::USE_TYPE {
                    entry.unit = Some(item.guid);
                    entry.class_id = upgrade.unwrap_or(item.class_id);
                } else if output.kind == kind::USE_ITEM {
                    entry.unit = Some(item.guid);
                    entry.class_id = upgrade.unwrap_or(-1);
                }
            }
        }
        if n < USED_FLAGS {
            used[n - 1] = true;
        }
        matched += 1;
        if row.stackable() {
            all_singular = false;
        }
    }
    if all_singular { matched == required } else { matched >= required }
}

/// Match all seven input slots in order, using each item at most once.
fn validate_inputs(tables: &ItemTables, player: &CubePlayer, items: &[Item], cube: &[usize], recipe: &Recipe, entries: &mut [Entry; 3]) -> bool {
    let mut used = [false; USED_FLAGS];
    (0..7).all(|slot| match_input(tables, player, items, cube, recipe, slot, entries, &mut used))
}

/// Check enabled, version, ladder, difficulty, class and count before calendar and player
/// operations 1 through 14.
fn recipe_gates(tables: &ItemTables, player: &CubePlayer, recipe: &Recipe, count: usize, date: LocalDate, host: &mut dyn CubeHost) -> bool {
    if recipe.enabled == 0
        || !(player.expansion || recipe.version < 100)
        || (player.ladder_excluded && recipe.ladder != 0)
        || recipe.min_diff > player.difficulty
        || !(recipe.class == 0xFF || i32::from(recipe.class) == player.class_id)
        || usize::from(recipe.num_inputs) != count
    {
        return false;
    }
    match recipe.op {
        1 => !(recipe.param > i32::from(date.day) || recipe.value < i32::from(date.day)),
        2 => recipe.value == i32::from(date.day_of_week) + 1,
        3..=14 => {
            let (read, cmp) = stat_op(recipe.op, 3).expect("op 3..14");
            match threshold(tables, recipe.param, recipe.value) {
                None => false,
                Some(None) => true,
                Some(Some(t)) => stat_passes(cmp, host.player_stat(read, recipe.param), t),
            }
        }
        _ => true,
    }
}

/// Clear the runeword flag, first prefix and stat list (state 171, flags 0x40).
fn remove_runeword(item: &mut Item) {
    if item.flags & flag::RUNEWORD == 0 {
        return;
    }
    item.flags &= !flag::RUNEWORD;
    item.prefixes[0] = 0;
    if let Some(at) = item.mods.iter().position(|l| l.state == STATE_RUNEWORD && l.flags & 0x40 != 0) {
        item.mods.remove(at);
    }
}

/// Find the first nonzero charged skill at `layer` in a 0x40 list on the item or its fillers. Clamp
/// the new charge count to the maximum and pack it below the maximum byte.
pub(crate) fn set_charged_skill_charges(item: &mut Item, layer: u16, new_charges: i32) -> bool {
    for list in &mut item.mods {
        if list.flags & 0x40 == 0 {
            continue;
        }
        let val = list.get(STAT_ITEM_CHARGED_SKILL, u32::from(layer));
        if val != 0 {
            let max_charges = val >> 8;
            if !(1..=0xFF).contains(&max_charges) {
                return false;
            }
            let clamped = new_charges.clamp(0, max_charges);
            list.set(STAT_ITEM_CHARGED_SKILL, u32::from(layer), (max_charges << 8) + (clamped & 0xFF));
            return true;
        }
    }
    for filler in &mut item.socketed {
        if set_charged_skill_charges(filler, layer, new_charges) {
            return true;
        }
    }
    false
}

/// Collect active charged skills (0xCC) from the item and its socket fillers.
fn charged_skill_stats(item: &Item) -> Vec<(u16, i32)> {
    let mut totals = std::collections::BTreeMap::<u16, i32>::new();
    fn visit(item: &Item, totals: &mut std::collections::BTreeMap<u16, i32>) {
        for list in &item.mods {
            if list.flags & 0x2000 != 0 {
                continue;
            }
            for &(k, v) in &list.stats {
                if k >> 16 == STAT_ITEM_CHARGED_SKILL {
                    let layer = (k & 0xFFFF) as u16;
                    let entry = totals.entry(layer).or_insert(0);
                    *entry = entry.wrapping_add(v);
                }
            }
        }
        for filler in &item.socketed {
            visit(filler, totals);
        }
    }
    visit(item, &mut totals);
    totals.into_iter().filter(|&(_, v)| v != 0).take(0x40).collect()
}

/// Mark restored, clear broken and restore positive maximum durability. Return the 0x3E update if
/// sent.
pub(crate) fn process_item_flags(tables: &ItemTables, item: &mut Item) -> Option<Vec<u8>> {
    item.flags |= FLAG_RESTORED;
    item.flags &= !FLAG_BROKEN;
    let max = affix::max_durability(tables, item);
    if max > 0 {
        item.set(stat::DURABILITY, max);
        return Some(update_item_stats(item.guid, true, stat::DURABILITY, max as u32, 0));
    }
    None
}

/// Refill depleted skill charges and return the owner's 0x3E updates.
pub(crate) fn recharge_item(item: &mut Item) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    for (layer, value) in charged_skill_stats(item) {
        let max_charges = value >> 8;
        let cur_charges = value & 0xFF;
        if cur_charges < max_charges {
            let _ = set_charged_skill_charges(item, layer, max_charges);
            let packed = ((max_charges as u32) << 8).wrapping_add((max_charges as u32) & 0xFF);
            packets.push(update_item_stats(item.guid, true, STAT_ITEM_CHARGED_SKILL, packed, layer));
        }
    }
    packets
}

impl Loot {
    /// Cube items in inventory order, excluding the cursor item.
    pub(crate) fn cube_items(&mut self, client: usize) -> Vec<usize> {
        let inventory = self.inventory(client);
        inventory.items.iter().enumerate().filter(|(_, i)| i.page == PAGE_CUBE && i.mode != mode::CURSOR).map(|(k, _)| k).collect()
    }

    /// Handle a transmute request.
    pub(crate) fn transmute(&mut self, client: usize, player: &CubePlayer, host: &mut dyn CubeHost) -> Transmute {
        let data = Arc::clone(&self.data);
        let tables = &data.tables;
        let cube = self.cube_items(client);
        if cube.is_empty() || data.cube_recipes.is_empty() {
            return Transmute::default();
        }
        let date = host.local_date();
        for (index, recipe) in data.cube_recipes.iter().enumerate() {
            if !recipe_gates(tables, player, recipe, cube.len(), date, host) {
                continue;
            }
            let mut entries = [Entry::default(); 3];
            let inventory = self.inventory(client);
            if tables.is_native() && !inventory.rotw
                && recipe.outputs.iter().any(|out| out.kind == kind::RED_PORTAL)
            {
                continue;
            }
            let items = &inventory.items;
            if validate_inputs(tables, player, items, &cube, recipe, &mut entries) {
                if d2_mod::has_global_hooks() {
                    let input_codes: Vec<String> = cube
                        .iter()
                        .filter_map(|&idx| items.get(idx))
                        .filter_map(|item| tables.item(item.class_id))
                        .map(|row| String::from_utf8_lossy(&row.code_bytes()).trim_end().to_owned())
                        .collect();
                    let mut payload = crate::mod_hooks::ServerCubeTransmutePayload {
                        player_class: player.class_id as u8,
                        player_level: player.level,
                        difficulty: player.difficulty,
                        recipe_index: index,
                        input_codes,
                    };
                    if let Some(report) = crate::mod_hooks::dispatch_cube_transmute(&mut payload)
                        && report.cancelled
                    {
                        return Transmute::default();
                    }
                }
                let mut result = self.generate_output(client, player, host, index, &entries, &cube);
                result.recipe = Some(index);
                return result;
            }
        }
        Transmute::default()
    }

    /// Clone a cube item in cursor mode with no page and the magical flag set on the input.
    fn clone_cube_input(&mut self, client: usize, guid: u32, sockets: bool, steps: &mut Vec<CubeStep>, cube_guids: &[u32]) -> Option<Item> {
        if let Some(input) = cube_guids.iter().position(|&g| g == guid) {
            steps.push(CubeStep::CloneInput { input, sockets });
        }
        let inventory = self.inventory(client);
        let input = inventory.items.iter_mut().find(|i| i.guid == guid)?;
        input.page = PAGE_NONE;
        input.mode = mode::CURSOR;
        let mut source = input.clone();
        input.flags |= FLAG_MAGICAL;
        input.page = PAGE_CUBE;
        if !sockets {
            source.socketed.clear();
        }
        let mut clone = self.clone_item(&source);
        clone.mode = mode::CURSOR;
        Some(clone)
    }

    /// Generate the recipe's outputs.
    fn generate_output(&mut self, client: usize, player: &CubePlayer, host: &mut dyn CubeHost, index: usize, entries: &[Entry; 3], cube: &[usize]) -> Transmute {
        let data = Arc::clone(&self.data);
        let recipe = &data.cube_recipes[index];
        let tables = &data.tables;
        let mut result = Transmute::default();
        let mut has_output = false;
        let mut apply_mods = true;
        let mut outputs: [Option<Item>; 3] = [None, None, None];
        let mut extracted: Vec<(usize, Item)> = Vec::new();
        let mut steps: Vec<CubeStep> = Vec::new();
        let mut units = 0usize;
        let mut ordinals = [0usize; 3];
        let cube_guids: Vec<u32> = {
            let items = &self.inventory(client).items;
            cube.iter().map(|&k| items[k].guid).collect()
        };
        // Check a forced unique against the inventory that would remain after
        // consumption. A refusal must not register the unique as spawned.
        if tables.is_native() {
            let inventory = self.inventory(client);
            for out in &recipe.outputs {
                if out.flags & output_flag::NAMED == 0 || i32::from(out.quality) != quality::UNIQUE {
                    continue;
                }
                let index = i32::from(out.unique_id) - 1;
                if inventory.items.iter().enumerate().any(|(slot, item)| {
                    !cube.contains(&slot) && super::pickable::conflicts_with_unique(tables, index, item)
                }) {
                    return result;
                }
            }
        }
        for n in 0..3 {
            let out = recipe.outputs[n];
            let special = match out.kind {
                kind::COW_PORTAL => Some(SpecialOutput::Cow),
                kind::PANDEMONIUM_PORTAL => Some(SpecialOutput::Pandemonium),
                kind::PANDEMONIUM_FINALE_PORTAL => Some(SpecialOutput::PandemoniumFinale),
                kind::RED_PORTAL if tables.is_native() => {
                    Some(SpecialOutput::RedPortal { recipe: index, level: out.lvl, limit: out.quantity })
                }
                _ => None,
            };
            if let Some(output) = special {
                steps.push(CubeStep::Special { kind: out.kind });
                has_output = host.special_output(output);
                result.special.push((out.kind, has_output));
                if out.kind == kind::RED_PORTAL {
                    continue;
                }
            }
            let entry = entries[n];
            let remove_input = out.flags & (output_flag::UNS | output_flag::REM) != 0;
            let mut item_level = 0;
            if out.lvl != 0 {
                item_level = i32::from(out.lvl);
            } else {
                if out.plvl != 0 {
                    item_level = affix::apply_percent(player.level, i32::from(out.plvl), 100);
                }
                if out.ilvl != 0 {
                    item_level = item_level.wrapping_add(affix::apply_percent(entry.item_level, i32::from(out.ilvl), 100));
                }
            }
            item_level = item_level.max(1).min(MAX_LEVEL);
            if out.flags & output_flag::MOD != 0 {
                let Some(guid) = entry.unit else { continue };
                let class_id = match out.kind {
                    kind::USE_ITEM => entry.class_id.max(0),
                    kind::USE_TYPE => entry.class_id,
                    kind::ITEM => i32::from(out.class),
                    kind::ITEM_TYPE => select_random_class_by_type(tables, &mut self.rng, player.item_format, item_level, i32::from(out.class)),
                    _ => 0,
                };
                if let Some(mut item) = self.clone_cube_input(client, guid, !remove_input, &mut steps, &cube_guids)
                    && let Some(row) = tables.item(class_id)
                {
                    ordinals[n] = units;
                    units += 1;
                    steps.push(CubeStep::InitBaseStats { class: class_id });
                    item.class_id = class_id;
                    item.code = row.code();
                    item.item_type = row.item_type();
                    generate::reinit_item_base_stats(tables, &mut item, &mut self.rng);
                    item.mode = mode::CURSOR;
                    outputs[n] = Some(item);
                }
            } else if out.kind == kind::USE_ITEM {
                let Some(guid) = entry.unit else { continue };
                let Some(mut item) = self.clone_cube_input(client, guid, !remove_input, &mut steps, &cube_guids) else { continue };
                ordinals[n] = units;
                units += 1;
                if out.quality == QUALITY_TAMPERED {
                    let unit = ordinals[n];
                    steps.push(CubeStep::Tamper { unit });
                    let rare_prefix = affix::select_magic_affix_versioned(tables, &mut item, true);
                    let rare_suffix = affix::select_magic_affix_versioned(tables, &mut item, false);
                    if rare_prefix != 0 && rare_suffix != 0 {
                        item.quality = i32::from(QUALITY_TAMPERED);
                        item.rare_prefix = rare_prefix;
                        item.rare_suffix = rare_suffix;
                    } else {
                        apply_mods = false;
                    }
                }
                outputs[n] = Some(item);
            } else {
                let mut quality_id = i32::from(out.quality);
                let mut file_index = i32::from(out.unique_id);
                let mut unique_index = None;
                let class_id = match out.kind {
                    kind::USE_TYPE => {
                        if out.flags & output_flag::REG != 0
                            && let Some(input) = entry.unit.and_then(|g| self.inventory(client).items.iter().find(|i| i.guid == g))
                        {
                            quality_id = input.quality & 0xFF;
                            let index = input.file_index;
                            file_index = i32::from(index.wrapping_add(1) as u16);
                            item_level = input.item_level;
                            if quality_id == quality::UNIQUE {
                                let word = self.unique_spawn.get((index >> 5) as usize).copied().unwrap_or(0);
                                if word & (1 << (index & 31)) == 0 {
                                    unique_index = Some(index);
                                }
                            }
                        }
                        Some(entry.class_id)
                    }
                    kind::ITEM => Some(i32::from(out.class)),
                    kind::ITEM_TYPE => Some(select_random_class_by_type(tables, &mut self.rng, player.item_format, item_level, i32::from(out.class))),
                    _ => None,
                };
                if let Some(class_id) = class_id {
                    let mut flags = if out.flags & output_flag::SOCK != 0 && out.quantity == 0 { flag::IDENTIFIED } else { flag::IGNORE };
                    flags |= if out.flags & output_flag::ETH != 0 { flag::CURSOR } else { FLAG_BOUGHT };
                    let ctx = GenContext {
                        class_id,
                        quality: quality_id,
                        file_index,
                        flags,
                        item_level,
                        pos: (0, 0),
                        item_format: player.item_format,
                        expansion: player.expansion,
                        difficulty: player.difficulty,
                        closed_non_ladder: player.ladder_excluded,
                        source_class: Some(player.class_id),
                        source_is_player: true,
                    };
                    let forced = ForcedAffixes {
                        prefix: out.prefixes.map(i32::from),
                        suffix: out.suffixes.map(i32::from),
                    };
                    steps.push(CubeStep::Create { class: class_id, quality: quality_id, file_index, item_level, flags });
                    let created = generate::create_item_instance_with_forced(tables, self, &ctx, forced);
                    if let Some(mut item) = created {
                        ordinals[n] = units;
                        units += 1;
                        item.mode = mode::CURSOR;
                        outputs[n] = Some(item);
                    }
                    if let Some(index) = unique_index
                        && let Some(word) = self.unique_spawn.get_mut((index >> 5) as usize)
                    {
                        *word &= !(1u32 << (index & 31));
                    }
                }
            }
            if outputs[n].is_none() {
                continue;
            }
            has_output = true;
            let unit = ordinals[n];
            if remove_input {
                steps.push(CubeStep::RemoveRuneword { unit });
                remove_runeword(outputs[n].as_mut().expect("output"));
                if out.flags & output_flag::REM != 0
                    && let Some(input) = entry.unit.and_then(|g| self.inventory(client).items.iter().find(|i| i.guid == g)).cloned()
                {
                    for (filler_idx, filler) in input.socketed.iter().enumerate() {
                        steps.push(CubeStep::ExtractFiller { filler: filler_idx });
                        let mut clone = self.clone_item(filler);
                        clone.page = PAGE_NONE;
                        clone.mode = mode::CURSOR;
                        extracted.push((units, clone));
                        units += 1;
                    }
                }
            }
            let item = outputs[n].as_mut().expect("output");
            if apply_mods {
                for m in out.mods {
                    if m.code < 0 {
                        continue;
                    }
                    if m.chance == 0 || m.chance >= 100 || (item.seed.draw() % 100) as i32 <= i32::from(m.chance) {
                        // Apply the property before the ethereal bonus.
                        steps.push(CubeStep::ApplyMod { unit, code: m.code, param: i32::from(m.param), min: i32::from(m.min), max: i32::from(m.max) });
                        let prop = Property { code: m.code, param: i32::from(m.param), min: i32::from(m.min), max: i32::from(m.max) };
                        affix::apply_property(tables, item, 7, prop, 0, 0x40);
                        if item.flags & flag::ETHEREAL != 0 {
                            generate::apply_ethereal_bonus(tables, item);
                        }
                    }
                }
            }
            let row = tables.item(item.class_id).expect("items row");
            let mut rep_packets: Vec<Vec<u8>> = Vec::new();
            let mut rep_refresh = false;
            if out.flags & output_flag::REP != 0 {
                if row.stackable() && out.quantity > 0 {
                    let value = row.max_stack().min(i32::from(out.quantity));
                    steps.push(CubeStep::SetStat { unit, stat: stat::QUANTITY, value });
                    item.set(stat::QUANTITY, value);
                }
                if item.flags & FLAG_BROKEN != 0 {
                    steps.push(CubeStep::ProcessFlags { unit });
                    if let Some(packet) = process_item_flags(tables, item) {
                        rep_packets.push(packet);
                    }
                    rep_refresh = true;
                } else {
                    let max = item_stat(item, StatRead::Current, stat::MAXDURABILITY);
                    if item.stat(stat::DURABILITY) < max {
                        steps.push(CubeStep::SetStat { unit, stat: stat::DURABILITY, value: max });
                        item.set(stat::DURABILITY, max);
                    }
                }
            }
            if out.flags & output_flag::RCH != 0 {
                steps.push(CubeStep::Recharge { unit });
                rep_packets.extend(recharge_item(item));
            }
            if !rep_packets.is_empty() || rep_refresh {
                let inventory = self.inventory(client);
                inventory.direct.extend(rep_packets);
                if rep_refresh {
                    inventory.refresh = true;
                    inventory.validate_skills = true;
                }
            }
            let item = outputs[n].as_mut().expect("output");
            let row = tables.item(item.class_id).expect("items row");
            if out.flags & output_flag::SOCK != 0 {
                if out.quantity != 0 && item_stat(item, StatRead::Current, stat::ITEM_NUMSOCKETS) == 0 && item.flags & flag::SOCKETED == 0 {
                    let mut sockets = i32::from(generate::max_sock_count(tables, item)).min(i32::from(out.quantity));
                    match item.quality {
                        4 | 9 => sockets = sockets.min(3),
                        5..=8 => sockets = sockets.min(1),
                        _ => {}
                    }
                    if sockets > 0 {
                        steps.push(CubeStep::Sockets { unit, count: sockets });
                        item.flags |= flag::SOCKETED;
                        generate::set_socket_count(tables, item, sockets);
                    }
                }
            } else if out.quantity != 0 && row.stackable() {
                let value = row.max_stack().min(i32::from(out.quantity));
                steps.push(CubeStep::SetStat { unit, stat: stat::QUANTITY, value });
                item.set(stat::QUANTITY, value);
            }
        }
        if !has_output {
            result.steps = steps;
            return result;
        }
        result.removed = self.remove_all_cube_items(client, player.guid, &cube_guids, &mut steps);
        self.inventory(client).set_owner_sound(SOUND_TRANSMUTE);
        steps.push(CubeStep::Sound { event: SOUND_TRANSMUTE });
        for (n, item) in outputs.into_iter().enumerate() {
            let Some(item) = item else { continue };
            let unit = ordinals[n];
            let guid = item.guid;
            let code = item.code;
            let quest = tables.item(item.class_id).is_some_and(|r| r.quest());
            if self.put_in_cube(client, item) {
                result.outputs.push(guid);
                steps.push(CubeStep::ToInventory { unit });
                let hook = if quest && code == CODE_HORADRIC_STAFF {
                    Some(CubeQuestHook::StaffAssembled)
                } else if quest && code == CODE_KHALIMS_WILL {
                    Some(CubeQuestHook::KhalimsWill)
                } else {
                    None
                };
                if let Some(hook) = hook {
                    result.quest_hooks.push(hook);
                    steps.push(CubeStep::Quest(hook));
                }
            } else {
                result.freed.push(guid);
                steps.push(CubeStep::Freed { unit });
            }
        }
        for (unit, item) in extracted {
            let guid = item.guid;
            if self.put_in_cube(client, item) {
                result.extracted.push(guid);
                steps.push(CubeStep::ToInventory { unit });
            } else {
                result.freed.push(guid);
                steps.push(CubeStep::Freed { unit });
            }
        }
        result.steps = steps;
        result
    }

    /// Delete cube items in list order with 0x9D action 5, flag 0x20, previous page 3 and the
    /// player as owner.
    fn remove_all_cube_items(&mut self, client: usize, player_guid: u32, guids: &[u32], steps: &mut Vec<CubeStep>) -> Vec<u32> {
        let data = Arc::clone(&self.data);
        let mut removed = Vec::new();
        for (input, &guid) in guids.iter().enumerate() {
            let inventory = self.inventory(client);
            let Some(index) = inventory.items.iter().position(|i| i.guid == guid && i.page == PAGE_CUBE) else { continue };
            let packet = serialize::item_unit_packet(&data.tables, &inventory.items[index], 5, flag::REMOVED, (UNIT_PLAYER, player_guid));
            match packet {
                Some(packet) => inventory.direct.push(packet),
                None => self.unported.push((guid, "item serialization (affix stat lists)")),
            }
            let removed_item = {
                let inventory = self.inventory(client);
                let item = inventory.items.remove(index);
                inventory.updates.retain(|&(g, _)| g != guid);
                item
            };
            self.replenish_timers.remove(&removed_item.guid);
            for filler in &removed_item.socketed {
                self.replenish_timers.remove(&filler.guid);
            }
            steps.push(CubeStep::Remove { input });
            removed.push(guid);
        }
        removed
    }

    /// Place the output in the cube, apply item skills and clear the hand. Queue 0x9C action 4
    /// before identifying the output.
    fn put_in_cube(&mut self, client: usize, mut item: Item) -> bool {
        let data = Arc::clone(&self.data);
        let tables = &data.tables;
        for &step in &item.unported {
            self.unported.push((item.guid, step));
        }
        item.unported.clear();
        let inventory = self.inventory(client);
        let class_id = inventory.class_id.unwrap_or(-1);
        let grid = inventory.page_grid(tables, class_id, PAGE_CUBE);
        let spot = grid.and_then(|(w, h)| {
            let row = tables.item(item.class_id)?;
            let cells = page_cells(tables, inventory, PAGE_CUBE, usize::from(w), usize::from(h));
            find_grid_position(&cells, usize::from(w), usize::from(h), usize::from(row.inv_width()), usize::from(row.inv_height()))
        });
        let Some((x, y)) = spot else { return false };
        item.page = PAGE_CUBE;
        item.pos = (x as i32, y as i32);
        item.mode = mode::CONTAINER;
        item.body_loc = 0;
        if !item.socketed.is_empty() {
            item.flags |= flag::RELOAD;
        }
        item.flags &= !flag::DISABLED;
        item.flags |= flag::IDENTIFIED;
        let guid = item.guid;
        let placed = item.clone();
        // The output is separate from the hand item.
        let displaced = super::save::release_hand_item(inventory);
        inventory.items.push(item);
        inventory.refresh = true;
        let player_guid = inventory.player_guid;
        let mut unported = Vec::new();
        inventory.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed, &mut unported);
        inventory.upsert(guid, UPDATE_PUT_IN_CONTAINER);
        self.unported.extend(unported);
        if let Some(displaced) = displaced {
            self.cancel_item_replenish(&displaced);
        }
        // Arm durability and quantity replenishment on the new cube output and any socketed fillers.
        self.refresh_item_and_fillers_replenish(&placed, self.current_frame);
        true
    }
}
