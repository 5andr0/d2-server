//! The default `serve-character` host queues the character load, act load and
//! placement during JoinAct. The first flush includes the join from the same frame.
//!
//! After 0x0B and 0x5F, the host sends changed stats, items, 0x7B hotkeys, two
//! 0x23 skill updates, the same stats again and initial vitals. On entering state 4
//! it sends changed stats a third time, the bit-21 inventory refresh (0x48), 0x04,
//! another 0x48, 0x5B, 0x65, 0x8D and the 0x5A join event.
//!
//! Restore reports nonzero stats marked `Saved` in ascending ID order. The vitals
//! pass handles hitpoints, mana, stamina, experience and gold separately, leaving
//! IDs 0, 1, 2, 3, 7, 9, 11, 12 and 15 in the fixture. Values below 0xFF use 0x1D,
//! those below 0xFFFF use 0x1E and larger values use 0x1F. Fixtures without the
//! `Saved` and `CSvSigned` columns keep the scripted LoadComplete.

use std::cell::RefCell;

use super::*;

const MAX_LIFE: u32 = 7;
const LIFE: u32 = 6;
const MANA: u32 = 8;
const STAMINA: u32 = 10;
const MAX_STAMINA: u32 = 11;
const LEVEL: u32 = 12;
const EXPERIENCE: u32 = 13;
const GOLD: u32 = 14;

#[derive(Clone, Debug)]
pub(super) struct EgressLoad {
    /// One pass over changed stats.
    stats: Vec<u8>,
    /// The load priming and the gold and experience it reports.
    priming: Vec<u8>,
    guid: u32,
    class: u8,
    level: u8,
    name: Vec<u8>,
}

thread_local! {
    static EXPECTED: RefCell<Option<EgressLoad>> = const { RefCell::new(None) };
}

fn set_attribute(stat: u8, value: u32) -> Vec<u8> {
    if value < 0xff {
        vec![0x1d, stat, value as u8]
    } else if value < 0xffff {
        let mut packet = vec![0x1e, stat];
        packet.extend_from_slice(&(value as u16).to_le_bytes());
        packet
    } else {
        let mut packet = vec![0x1f, stat];
        packet.extend_from_slice(&value.to_le_bytes());
        packet
    }
}

/// Pack fields least significant bit first.
fn bit_packet(fields: &[(u32, u32)], bytes: usize) -> Vec<u8> {
    let mut packet = vec![0u8; bytes];
    let mut at = 0;
    for &(value, bits) in fields {
        for bit in 0..bits {
            if value >> bit & 1 != 0 {
                packet[at / 8] |= 1 << (at % 8);
            }
            at += 1;
        }
    }
    packet
}

/// Small vitals update (0x96) with stamina, coordinates and deltas.
pub(super) fn vitals_0x96(stamina: u16, x: u16, y: u16, dx: u8, dy: u8) -> Vec<u8> {
    bit_packet(
        &[
            (0x96, 8),
            (u32::from(stamina), 15),
            (u32::from(x), 16),
            (u32::from(y), 16),
            (u32::from(dx), 8),
            (u32::from(dy), 8),
        ],
        9,
    )
}

/// Medium vitals update (0x95) including life and mana.
pub(super) fn vitals_0x95(life: u16, mana: u16, stamina: u16, x: u16, y: u16) -> Vec<u8> {
    bit_packet(
        &[
            (0x95, 8),
            (u32::from(life), 15),
            (u32::from(mana), 15),
            (u32::from(stamina), 15),
            (u32::from(x), 16),
            (u32::from(y), 16),
            (0, 8),
            (0, 8),
        ],
        13,
    )
}

/// Encode the gold change from an initial balance of zero.
fn gold_from_zero(gold: u32) -> Vec<u8> {
    if (1..=0xfe).contains(&gold) {
        vec![0x19, gold as u8]
    } else {
        set_attribute(GOLD as u8, gold)
    }
}

/// Encode the experience change from zero.
fn experience_from_zero(experience: u32) -> Vec<u8> {
    if experience <= 0xfffe {
        if (experience as i32) < 0xff {
            vec![0x1a, experience as u8]
        } else {
            let mut packet = vec![0x1b];
            packet.extend_from_slice(&(experience as u16).to_le_bytes());
            packet
        }
    } else {
        let mut packet = vec![0x1c];
        packet.extend_from_slice(&experience.to_le_bytes());
        packet
    }
}

/// The ItemStatCost columns of the stat restore: id -> (`Saved`, `CSvBits`, `CSvParam`).
pub(super) type StatTable = std::collections::BTreeMap<u32, (bool, u32, u32)>;

/// `itemstatcost.txt` of the winning archive, when it has the `Saved` and `CSvSigned` columns.
pub(super) fn stat_table(data: &Path) -> Option<StatTable> {
    let mut archives = LegacyArchives::open(data, true).ok()?;
    let member = archives.read(r"data\global\excel\itemstatcost.txt").ok()??;
    let text = String::from_utf8_lossy(&member.bytes).into_owned();
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next()?.split('\t').collect();
    let column = |name: &str| header.iter().position(|cell| cell.eq_ignore_ascii_case(name));
    let (id, saved, bits, param) = (column("ID")?, column("Saved")?, column("CSvBits")?, column("CSvParam")?);
    column("CSvSigned")?;
    let mut table = StatTable::new();
    for line in lines {
        let cells: Vec<&str> = line.split('\t').collect();
        let number = |at: usize| cells.get(at).map_or(0, |cell| cell.trim().parse().unwrap_or(0));
        if let Some(Ok(stat)) = cells.get(id).map(|cell| cell.trim().parse::<u32>()) {
            table.insert(stat, (number(saved) != 0, number(bits), number(param)));
        }
    }
    Some(table)
}

impl EgressLoad {
    /// `None` when the save's stat section does not parse: the host refuses that load.
    pub(super) fn from_save_with(save: &[u8], table: &StatTable) -> Option<Self> {
        let sections = d2_save::save_sections::CountedCharacterSections::parse(save, |id| {
            table.get(&id).map(|&(_, bits, param)| (bits, param))
        })
        .ok()?;
        let mut values = std::collections::BTreeMap::new();
        for stat in sections.stats.iter().filter(|stat| stat.param == 0) {
            values.insert(stat.id, stat.value);
        }
        let value = |id: u32| values.get(&id).copied().unwrap_or(0);
        let mut stats = Vec::new();
        for (&id, &stat_value) in &values {
            let saved = table.get(&id).is_some_and(|&(saved, _, _)| saved);
            if saved
                && stat_value != 0
                && id < 0xff
                && ![LIFE, MANA, STAMINA, EXPERIENCE, GOLD].contains(&id)
            {
                stats.extend(set_attribute(id as u8, stat_value));
            }
        }
        // Initial vitals start at zero before placement. Missing maximum life suppresses
        // the update, and unchanged zero vitals skip this tick.
        let mut priming = Vec::new();
        if value(MAX_LIFE) >> 8 > 0 {
            // Loading restores stamina to its maximum before the first vitals update.
            let [life, mana, stamina] = [LIFE, MANA, MAX_STAMINA].map(|id| (value(id) >> 8) as u16);
            if life != 0 || mana != 0 {
                priming.extend(vitals_0x95(life, mana, stamina, 0, 0));
            } else if stamina != 0 {
                priming.extend(vitals_0x96(stamina, 0, 0, 0, 0));
            }
            if value(GOLD) != 0 {
                priming.extend(gold_from_zero(value(GOLD)));
            }
            if value(EXPERIENCE) != 0 {
                priming.extend(experience_from_zero(value(EXPERIENCE)));
            }
        }
        let name_len = save[20..36].iter().position(|&byte| byte == 0).unwrap_or(16);
        Some(Self {
            stats,
            priming,
            guid: 1,
            class: save[40],
            // 0x5B carries the restored level stat, which defaults to zero when absent.
            level: value(LEVEL) as u8,
            name: save[20..20 + name_len].to_vec(),
        })
    }

    /// Inventory refresh (0x48) requested by flag bit 21.
    fn refresh(&self) -> Vec<u8> {
        [&[0x48, 0, 0][..], &self.guid.to_le_bytes(), &[0; 4]].concat()
    }

    /// The first frame in state 3 sends and clears the changed stats on the third
    /// pass, then queues the bit-21 inventory refresh.
    fn update(&self) -> Vec<u8> {
        [self.stats.as_slice(), &self.refresh()].concat()
    }

    /// Packets queued as the owner enters state 4.
    pub(super) fn join(&self) -> Vec<u8> {
        let field = |text: &[u8]| {
            let mut field = [0u8; 16];
            field[..text.len()].copy_from_slice(text);
            field
        };
        let guid = self.guid.to_le_bytes();
        let refresh = self.refresh();
        let mut join = self.update();
        join.push(0x04);
        join.extend_from_slice(&refresh);
        join.extend_from_slice(&[0x5b, 0x24, 0x00]);
        join.extend_from_slice(&guid);
        join.push(self.class);
        join.extend_from_slice(&field(&self.name));
        join.extend_from_slice(&u16::from(self.level).to_le_bytes());
        join.extend_from_slice(&[0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]);
        join.push(0x65);
        join.extend_from_slice(&guid);
        join.extend_from_slice(&[0, 0]);
        join.push(0x8d);
        join.extend_from_slice(&guid);
        join.extend_from_slice(&[0xff, 0xff]);
        // Without a realm service the 0x68 logon leaves the account empty.
        join.extend_from_slice(&[0x5a, 0x02, 0x04, 0, 0, 0, 0, 0]);
        join.extend_from_slice(&field(&self.name));
        join.extend_from_slice(&[0; 16]);
        join
    }

    pub(super) fn stats(&self) -> &[u8] {
        &self.stats
    }

    pub(super) fn priming(&self) -> &[u8] {
        &self.priming
    }
}

/// The next session on this thread admits `save` through the egress load (none for a save the
/// host refuses).
pub(super) fn expect_egress_load(save: &[u8], table: &StatTable) -> Option<EgressLoad> {
    let load = EgressLoad::from_save_with(save, table);
    EXPECTED.with(|expected| *expected.borrow_mut() = load.clone());
    load
}

/// Scripted-path expectations again (realm sessions and the transitional switch).
pub(super) fn clear_egress_load() {
    EXPECTED.with(|expected| *expected.borrow_mut() = None);
}

/// The egress load the next session on this thread expects, if any.
pub(super) fn expected() -> Option<EgressLoad> {
    EXPECTED.with(|expected| expected.borrow().clone())
}

fn read_expected(peer: &mut impl Read, expected: &[u8], what: &str) {
    let mut observed = vec![0; expected.len()];
    peer.read_exact(&mut observed).unwrap();
    assert_eq!(observed, expected, "{what}");
}

/// The first changed-stat pass, right after the 0x5F portal flags.
pub(super) fn read_egress_stat_pass(peer: &mut impl Read) {
    if let Some(load) = expected() {
        read_expected(peer, &load.stats, "load changed-stat pass after 0x5F");
    }
}

/// The second changed-stat pass and the priming, after the 0x23 player-data replay.
pub(super) fn read_egress_load_tail(peer: &mut impl Read) {
    if let Some(load) = expected() {
        let tail = [load.stats.as_slice(), &load.priming].concat();
        read_expected(peer, &tail, "second changed-stat pass and vitals priming");
    }
}

/// The join sequence that replaces the scripted LoadComplete.
pub(super) fn read_egress_join(peer: &mut impl Read) {
    let load = expected().expect("an egress load expectation");
    read_expected(peer, &load.join(), "UpdateClients join sequence");
}

/// Whether the current session expects the egress load.
pub(super) fn egress_load_expected() -> bool {
    expected().is_some()
}
