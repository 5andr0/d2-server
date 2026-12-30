//! Compare base and full arrays of every list after each operation using installed stat tables.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;

use super::statlist::{Env, Graph, StatCost, UnitRef, build_stat_costs};
use super::statlist_vectors::{DERIVED, MEMBERS_FNV, SCENARIOS};
use super::tables as tbl;

pub(super) enum Op {
    Unit { list: usize, kind: u8, class_id: i32, guid: u32, act: bool },
    Alloc { list: usize, flags: u32, owner_type: u8, owner_guid: u32 },
    State { list: usize, state: u16 },
    Attach { unit: usize, list: usize, active: bool },
    ItemActive { unit: usize, item: usize, active: bool, swap: bool },
    Add { list: usize, stat: u32, value: i32, layer: u32 },
    Set { list: usize, stat: u32, value: i32, layer: u32 },
    Detach { list: usize },
    RemoveAll { list: usize },
    Toggle { unit: usize, state: u16, disabled: bool },
}

pub(super) struct Snap {
    pub(super) list: usize,
    pub(super) flags: u32,
    pub(super) base: &'static [(u32, i32)],
    pub(super) full: Option<&'static [(u32, i32)]>,
}

pub(super) struct Step {
    pub(super) op: Op,
    pub(super) ret: i32,
    pub(super) lists: &'static [Snap],
}

pub(super) struct Scenario {
    pub(super) name: &'static str,
    /// Clock period and time of day.
    pub(super) time: Option<(i32, i32)>,
    pub(super) steps: &'static [Step],
}

pub(super) struct Derived {
    pub(super) stat: usize,
    pub(super) flags: u32,
    pub(super) op: u8,
    pub(super) has_op_base_deps: bool,
    pub(super) referenced_by_op_stat: bool,
    pub(super) has_op45: bool,
    pub(super) dependents: &'static [u16],
    /// `(op_base, source_stat, source_op, source_param)`.
    pub(super) relations: &'static [(u16, u16, u8, u8)],
}

fn members() -> Option<(Vec<u8>, Vec<u8>)> {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA")?);
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives");
    let mut read = |name: &str| archives.read(name).expect(name).expect(name).bytes;
    Some((read(tbl::ITEMSTATCOST_MEMBER), read(tbl::CHARSTATS_MEMBER)))
}

fn fnv(members: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for m in members {
        for &b in *m {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    h
}

fn rows(raw: &[u8], stride: usize) -> Vec<Vec<u8>> {
    let n = i32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize;
    assert_eq!(n * stride, raw.len() - 4);
    raw[4..].chunks_exact(stride).map(<[u8]>::to_vec).collect()
}

fn pairs(m: &BTreeMap<u32, i32>) -> Vec<(u32, i32)> {
    m.iter().map(|(&k, &v)| (k, v)).collect()
}

fn check_derived(costs: &[StatCost]) {
    assert_eq!(DERIVED.len(), costs.len());
    for d in DERIVED {
        let c = &costs[d.stat];
        let deps: Vec<u16> = c.dependents.iter().copied().filter(|&x| x != 0xFFFF).collect();
        let rels: Vec<(u16, u16, u8, u8)> = c
            .relations
            .iter()
            .filter(|r| r.source_op != 0)
            .map(|r| (r.op_base, r.source_stat, r.source_op, r.source_param))
            .collect();
        assert_eq!(
            (c.flags, c.op, c.has_op_base_deps, c.referenced_by_op_stat, c.has_op45, deps.as_slice(), rels.as_slice()),
            (d.flags, d.op, d.has_op_base_deps, d.referenced_by_op_stat, d.has_op45, d.dependents, d.relations),
            "stat {}",
            d.stat
        );
    }
}

fn replay(costs: &[StatCost], charstats: &[(u8, u8, u8)], sc: &Scenario) {
    // Only time-of-day scenarios attach an act clock to their single unit.
    let mut g = Graph::new(Env { charstats: charstats.to_vec(), time: sc.time, ..Env::default() });
    // Vector list id -> graph list; vector list id of a unit's Ex list -> its unit.
    let mut lists: BTreeMap<usize, usize> = BTreeMap::new();
    let mut units: BTreeMap<usize, UnitRef> = BTreeMap::new();
    for (n, step) in sc.steps.iter().enumerate() {
        let mut ret = 0;
        match step.op {
            Op::Unit { list, kind, class_id, guid, act } => {
                assert_eq!(act, sc.time.is_some(), "{}: drlg act", sc.name);
                let unit = UnitRef { kind, guid, class_id };
                lists.insert(list, g.alloc_ex(unit, 0));
                units.insert(list, unit);
            }
            Op::Alloc { list, flags, owner_type, owner_guid } => {
                lists.insert(list, g.alloc(flags, owner_type, owner_guid));
            }
            Op::State { list, state } => g.lists[lists[&list]].state = state,
            Op::Attach { unit, list, active } => g.attach(costs, units[&unit], lists[&list], active),
            Op::ItemActive { unit, item, active, swap } => {
                g.set_item_stat_active(costs, units[&unit], units[&item], active, swap)
            }
            Op::Add { list, stat, value, layer } => g.add_stat(costs, lists[&list], stat, value, layer),
            Op::Set { list, stat, value, layer } => {
                g.set_stat(costs, lists[&list], stat, value, layer);
            }
            Op::Detach { list } => g.detach(costs, lists[&list]),
            Op::RemoveAll { list } => g.remove_all_stats(costs, lists[&list]),
            Op::Toggle { unit, state, disabled } => {
                ret = i32::from(g.toggle_state_disabled(costs, units[&unit], state, disabled));
            }
        }
        assert_eq!(ret, step.ret, "{} step {n}: return", sc.name);
        for snap in step.lists {
            let l = &g.lists[lists[&snap.list]];
            let at = format!("{} step {n} list {}", sc.name, snap.list);
            assert_eq!(l.flags, snap.flags, "{at}: flags");
            assert_eq!(pairs(&l.base), snap.base, "{at}: base");
            if let Some(full) = snap.full {
                assert_eq!(pairs(&l.full), full, "{at}: full");
            }
        }
    }
}

#[test]
#[ignore = "installed data: set D2_SERVER_TEST_DATA"]
fn statlist_matches_recorded_vectors() {
    let Some((isc, charstats)) = members() else { return };
    assert_eq!(fnv(&[&isc, &charstats]), MEMBERS_FNV, "installed members differ from the recorded ones");
    let costs = build_stat_costs(&rows(&isc, 0x144));
    check_derived(&costs);
    let env = super::stats::charstats_env(&charstats[4..]);
    for sc in SCENARIOS {
        replay(&costs, &env, sc);
    }
}
