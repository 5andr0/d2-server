//! Stage both sides of a transfer before publishing any inventory or account changes.
use std::{collections::BTreeSet, io, sync::Arc};

use d2_gs::stash::{Action, Slot, Tab};
use d2_save::{
    layout::d2r_item_lists::Record,
    stash::{GOLD_LIMIT, MATERIAL_LIMIT, Stash, item_code, set_stack_count, stack_count},
};
use d2_tables::TxtSaveTables;

use super::{LivePlayer, LiveWorld, Peer, STAT_GOLDBANK, UnitType, pmode};
use crate::{
    character::native_items::{read_record, record},
    item::{
        generate::mode,
        ground::{Loot, LootData},
        native,
        pickup::{Inventory, UPDATE_PUT_IN_CONTAINER},
        tables::ItemTables,
    },
    monster::live::stat,
    world::shrines::distance_to_xy,
};

pub(super) struct Source {
    pub(super) tables: Arc<TxtSaveTables>,
    pub(super) save: Arc<d2_save::d2r::D2rSave>,
    pub(super) original: super::LiveSave,
}

fn invalid(reason: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_string())
}

fn class(tables: &ItemTables, r: &Record) -> io::Result<i32> {
    tables.class_from_code(u32::from_le_bytes(item_code(&r.item)?)).ok_or_else(|| invalid("unknown stash base"))
}

fn shape(tables: &ItemTables, r: &Record) -> io::Result<(u8, u8)> {
    let row = tables.item(class(tables, r)?).ok_or_else(|| invalid("missing stash base"))?;
    match (row.inv_width(), row.inv_height()) {
        size @ (1..=10, 1..=10) => Ok(size),
        _ => Err(invalid("invalid stash footprint")),
    }
}

fn position(r: &Record) -> io::Result<(u8, u8)> {
    let p = r.item.stored.as_ref().ok_or_else(|| invalid("missing stored position"))?;
    Ok((p.x, p.y))
}

fn place(r: &mut Record, tab: Tab, x: u8, y: u8) -> io::Result<()> {
    let p = r.item.stored.as_mut().ok_or_else(|| invalid("missing stored position"))?;
    p.page = if tab == Tab::Backpack { 1 } else { 5 };
    p.x = x;
    p.y = y;
    Ok(())
}

#[derive(Default)]
struct Grid([u16; 10]);

impl Grid {
    fn reserve(&mut self, (x, y): (u8, u8), (w, h): (u8, u8), (width, height): (u8, u8)) -> bool {
        if width > 10 || height > 10 || x.saturating_add(w) > width || y.saturating_add(h) > height {
            return false;
        }
        let mask = ((1u16 << w) - 1) << x;
        let rows = &mut self.0[usize::from(y)..usize::from(y + h)];
        if rows.iter().any(|row| row & mask != 0) {
            return false;
        }
        for row in rows {
            *row |= mask;
        }
        true
    }

    fn first(&mut self, size: (u8, u8), bounds: (u8, u8)) -> Option<(u8, u8)> {
        (0..bounds.1).flat_map(|y| (0..bounds.0).map(move |x| (x, y))).find(|&at| self.reserve(at, size, bounds))
    }

    fn load(tables: &ItemTables, items: &[Record], tab: Tab, bounds: (u8, u8)) -> io::Result<Self> {
        let mut grid = Self::default();
        for r in items {
            let page = if tab == Tab::Backpack { 1 } else { 5 };
            if r.item.mode != 0
                || r.item.stored.as_ref().is_none_or(|p| p.page != page)
                || stack_count(&r.item)?.unwrap_or(0) != 0
                || !grid.reserve(position(r)?, shape(tables, r)?, bounds)
            {
                return Err(invalid("invalid stash grid placement"));
            }
        }
        Ok(grid)
    }
}

fn shared_grid_bounds() -> (u8, u8) {
    (10, 10)
}

fn local_grid_bounds(tables: &ItemTables, inv: &Inventory, class: u8) -> ((u8, u8), (u8, u8)) {
    let backpack = inv.page_grid(tables, i32::from(class), 0).unwrap_or((10, 4));
    let personal = inv.page_grid(tables, i32::from(class), 4).unwrap_or(if inv.expansion { (10, 10) } else { (6, 4) });
    (backpack, personal)
}

fn material(tables: &ItemTables, r: &Record) -> io::Result<Option<u16>> {
    let id = class(tables, r)?;
    if !tables.advanced_stash_stackable(id) || !r.socketed.is_empty() {
        return Ok(None);
    }
    Ok(Some(u16::try_from(id).map_err(invalid)?))
}

fn validate(tables: &ItemTables, save: &TxtSaveTables, stash: &Stash) -> io::Result<()> {
    let mut ids = BTreeSet::new();
    for tab in stash.pages.iter().chain([&stash.materials]) {
        if tab.season() != 0 {
            return Err(invalid("unexpected stash season"));
        }
        if tab.gold > GOLD_LIMIT {
            return Err(invalid("stash gold exceeds limit"));
        }
        for r in &tab.items {
            read_record(r, false, save)?;
            for child in &r.socketed {
                if stack_count(&child.item)?.unwrap_or(0) != 0 {
                    return Err(invalid("counted socket filler"));
                }
            }
        }
    }
    for (i, tab) in stash.pages.iter().enumerate() {
        Grid::load(tables, &tab.items, Tab::Shared(i as u8), shared_grid_bounds())?;
    }
    for r in &stash.materials.items {
        let id = material(tables, r)?.ok_or_else(|| invalid("ineligible material"))?;
        if r.item.mode != 0 || r.item.stored.as_ref().is_none_or(|p| p.page != 5) || !matches!(stack_count(&r.item)?, Some(1..=MATERIAL_LIMIT)) || !ids.insert(id) {
            return Err(invalid("invalid or duplicate material stack"));
        }
    }
    stash.encode_native(save)?;
    Ok(())
}

struct Draft {
    backpack: Vec<Record>,
    personal: Vec<Record>,
    backpack_bounds: (u8, u8),
    personal_bounds: (u8, u8),
    stash: Stash,
    // Preserve the source of each local move even when identical items trade cells in a sort.
    local_moves: Vec<(Slot, Slot)>,
}

impl Draft {
    fn tab_bounds(&self, tab: Tab) -> (u8, u8) {
        match tab {
            Tab::Backpack => self.backpack_bounds,
            Tab::Personal => self.personal_bounds,
            Tab::Shared(_) => shared_grid_bounds(),
            Tab::Materials => (0, 0),
        }
    }

    fn items(&mut self, tab: Tab) -> Option<&mut Vec<Record>> {
        match tab {
            Tab::Backpack => Some(&mut self.backpack),
            Tab::Personal => Some(&mut self.personal),
            Tab::Shared(i) => Some(&mut self.stash.pages.get_mut(usize::from(i))?.items),
            Tab::Materials => Some(&mut self.stash.materials.items),
        }
    }

    fn writable(&self, tab: Tab) -> bool {
        match tab {
            Tab::Shared(i) => self.stash.pages.get(usize::from(i)).is_some_and(|p| !p.withdraw_only()),
            Tab::Materials => !self.stash.materials.withdraw_only(),
            _ => true,
        }
    }

    fn transfer(&mut self, tables: &ItemTables, from: Slot, to: Option<Slot>, count: u32) -> io::Result<bool> {
        if Some(from) == to || (from.tab != Tab::Materials && count != 0) || (to.is_none() && !matches!(from.tab, Tab::Backpack | Tab::Personal)) {
            return Ok(false);
        }
        let Some(items) = self.items(from.tab) else { return Ok(false) };
        let Some(index) = items.iter().position(|r| match from.material_class() {
            Some(id) => class(tables, r).ok() == Some(i32::from(id)),
            None => position(r).ok() == Some((from.x, from.y)),
        }) else {
            return Ok(false);
        };
        let mut r = items[index].clone();
        let available = u32::from(stack_count(&r.item)?.unwrap_or(1).max(1));
        let take = if count == 0 { available } else { count };
        if take > available {
            return Ok(false);
        }
        if take == available {
            items.remove(index);
        } else {
            set_stack_count(&mut items[index].item, Some((available - take) as u8))?;
        }
        let id = material(tables, &r)?;
        if from.tab == Tab::Materials {
            // An unstacked material still carries the count field.
            set_stack_count(&mut r.item, Some(0))?;
        }
        let Some(to) = to.or_else(|| id.map(Slot::material)) else {
            return Ok(false);
        };
        if !self.writable(to.tab) {
            return Ok(false);
        }
        let dest_bounds = self.tab_bounds(to.tab);
        let Some(dest) = self.items(to.tab) else { return Ok(false) };
        if let Some(key) = to.material_class() {
            if Some(key) != id || from.tab == Tab::Materials {
                return Ok(false);
            }
            place(&mut r, to.tab, 0, 0)?;
            if let Some(existing) = dest.iter_mut().find(|e| class(tables, e).ok() == Some(i32::from(key))) {
                let Some(next) = stack_count(&existing.item)?.filter(|&n| n < MATERIAL_LIMIT).map(|n| n + 1) else {
                    return Ok(false);
                };
                // A counted stack has only one copy of the metadata. Never discard a differing unit.
                let mut sample = existing.clone();
                place(&mut sample, to.tab, 0, 0)?;
                set_stack_count(&mut sample.item, stack_count(&r.item)?)?;
                if sample != r {
                    return Ok(false);
                }
                set_stack_count(&mut existing.item, Some(next))?;
            } else {
                set_stack_count(&mut r.item, Some(1))?;
                dest.push(r);
            }
        } else {
            let mut grid = Grid::load(tables, dest, to.tab, dest_bounds)?;
            let size = shape(tables, &r)?;
            if !grid.reserve((to.x, to.y), size, dest_bounds) {
                return Ok(false);
            }
            // Ordinary grids store individual units. Anchor the first at the requested cell.
            place(&mut r, to.tab, to.x, to.y)?;
            dest.push(r.clone());
            for _ in 1..take {
                let Some((x, y)) = grid.first(size, dest_bounds) else { return Ok(false) };
                place(&mut r, to.tab, x, y)?;
                dest.push(r.clone());
            }
        }
        Ok(true)
    }

    fn edit(&mut self, tables: &ItemTables, action: Action) -> io::Result<bool> {
        self.local_moves.clear();
        match action {
            Action::Move { from, to, count } => {
                let moved = self.transfer(tables, from, Some(to), count)?;
                if moved && [from.tab, to.tab].into_iter().all(|tab| matches!(tab, Tab::Backpack | Tab::Personal)) {
                    self.local_moves.push((from, to));
                }
                Ok(moved)
            }
            Action::Deposit { from } => self.transfer(tables, from, None, 0),
            Action::DepositAll => {
                let mut sources = Vec::new();
                for r in &self.backpack {
                    if material(tables, r)?.is_some() {
                        let (x, y) = position(r)?;
                        sources.push(Slot { tab: Tab::Backpack, x, y });
                    }
                }
                for &from in &sources {
                    if !self.transfer(tables, from, None, 0)? {
                        return Ok(false);
                    }
                }
                Ok(!sources.is_empty())
            }
            Action::Sort { tab } => {
                if !self.writable(tab) {
                    return Ok(false);
                }
                let tab_bounds = self.tab_bounds(tab);
                let Some(items) = self.items(tab) else { return Ok(false) };
                let mut order = Vec::new();
                for r in items.drain(..) {
                    let size = shape(tables, &r)?;
                    let area = if tab == Tab::Materials { 0 } else { size.0 * size.1 };
                    order.push((std::cmp::Reverse(area), class(tables, &r)?, size, r));
                }
                order.sort_by_key(|entry| (entry.0, entry.1));
                let mut grid = Grid::default();
                let mut moves = Vec::new();
                for (_, _, size, mut r) in order {
                    if tab != Tab::Materials {
                        let Some((x, y)) = grid.first(size, tab_bounds) else { return Ok(false) };
                        let (old_x, old_y) = position(&r)?;
                        if matches!(tab, Tab::Backpack | Tab::Personal) && (old_x, old_y) != (x, y) {
                            moves.push((Slot { tab, x: old_x, y: old_y }, Slot { tab, x, y }));
                        }
                        place(&mut r, tab, x, y)?;
                    }
                    items.push(r);
                }
                self.local_moves = moves;
                Ok(true)
            }
            Action::Gold { .. } | Action::Reward { .. } => Ok(false),
        }
    }

    /// Reposition each root once, by its original cell. The live GUID owns its bindings,
    /// socket tree and replenishment timers. Only changing pages affects book quantities.
    fn reposition(&self, inventory: &mut Inventory, data: &LootData) -> io::Result<()> {
        let mut unported = Vec::new();
        let mut moved = 0;
        for i in 0..inventory.items.len() {
            let item = &mut inventory.items[i];
            if item.mode != mode::CONTAINER || !matches!(item.page, 0 | 4) {
                continue;
            }
            let tab = if item.page == 0 { Tab::Backpack } else { Tab::Personal };
            let Some(&(_, to)) = self.local_moves.iter().find(|(from, _)| {
                from.tab == tab && (i32::from(from.x), i32::from(from.y)) == item.pos
            }) else {
                continue;
            };
            let guid = item.guid;
            item.previous_page = item.page;
            item.page = if to.tab == Tab::Backpack { 0 } else { 4 };
            item.pos = (i32::from(to.x), i32::from(to.y));
            if to.tab != tab {
                let placed = item.clone();
                inventory.update_item_skill(
                    &data.tables, &data.skill_rules, inventory.player_guid, to.tab == Tab::Backpack, &placed, &mut unported,
                );
            }
            inventory.upsert(guid, UPDATE_PUT_IN_CONTAINER);
            moved += 1;
        }
        if moved != self.local_moves.len() || !unported.is_empty() {
            return Err(invalid("could not relocate native inventory items"));
        }
        inventory.refresh = true;
        Ok(())
    }
}

fn balances(gold: i32, bank: i32, amount: i32, level: i32) -> Option<(i32, i32)> {
    let cap = level.checked_mul(10_000)?;
    let carried = gold.checked_sub(amount)?;
    let stored = bank.checked_add(amount)?;
    (amount != 0
        && (0..=cap).contains(&gold)
        && (0..=cap).contains(&carried)
        && (0..=GOLD_LIMIT as i32).contains(&bank)
        && (0..=GOLD_LIMIT as i32).contains(&stored))
    .then_some((carried, stored))
}

fn local_items(inv: &Inventory, tables: &ItemTables, save: &TxtSaveTables) -> io::Result<Vec<(u32, Record)>> {
    inv.items
        .iter()
        .filter(|item| item.mode == mode::CONTAINER && matches!(item.page, 0 | 4))
        .map(|item| {
            let saved = native::snapshot(tables, item).map_err(invalid)?;
            Ok((item.guid, record(&saved, save)?))
        })
        .collect()
}

impl LiveWorld {
    fn stash_owner(&self, peer: Peer) -> io::Result<(usize, &Inventory, &TxtSaveTables)> {
        let index = self.index(peer).ok_or_else(|| invalid("unknown stash owner"))?;
        let slot = self.slots[index].as_ref().ok_or_else(|| invalid("missing stash owner"))?;
        let source = slot.stash_source.as_deref().ok_or_else(|| invalid("stash requires native build 95032"))?;
        let inv = self
            .area
            .st
            .loot
            .as_ref()
            .and_then(|loot| loot.inventories.iter().find(|inv| inv.client == index))
            .ok_or_else(|| invalid("missing stash inventory"))?;
        if !slot.native_items || !slot.items_live || !inv.native || inv.trade.native_restore_failed {
            return Err(invalid("invalid native stash owner"));
        }
        Ok((index, inv, &source.tables))
    }

    /// Check the account storage of a player before the admission, from the saved items alone.
    pub fn validate_shared_stash(&self, player: &LivePlayer, stash: &Stash) -> io::Result<()> {
        let source = player.native_items.as_ref().and_then(|native| native.stash_source.as_ref().map(|(tables, _)| (native, tables)));
        let (native, save) = source.ok_or_else(|| invalid("stash requires native build 95032"))?;
        let data = &self.area.st.loot.as_ref().ok_or_else(|| invalid("missing native loot tables"))?.data;
        let mut probe = Loot::new(Arc::clone(data), 1);
        native.restore_player(&mut probe, 0, player.gold, 1)?;
        let inv = probe.inventory(0);
        let (backpack_bounds, personal_bounds) = local_grid_bounds(&data.tables, inv, player.client.class);
        let (backpack, personal): (Vec<_>, Vec<_>) =
            local_items(inv, &data.tables, save)?.into_iter().map(|(_, r)| r).partition(|r| r.item.stored.as_ref().is_some_and(|p| p.page == 1));
        Grid::load(&data.tables, &backpack, Tab::Backpack, backpack_bounds)?;
        Grid::load(&data.tables, &personal, Tab::Personal, personal_bounds)?;
        validate(&data.tables, save, stash)
    }

    fn stash_access(&self, index: usize, inv: &Inventory) -> Option<(i32, i32)> {
        let slot = self.slots[index].as_ref()?;
        if self.game.clients[index].connection_state != super::STATE_IN_GAME
            || self.travel_pending(index)
            || self.disconnects.iter().any(|&(peer, _)| peer == slot.peer)
            || slot.pending_sale.is_some()
            || slot.terminal_save_taken
            || slot.cutscene_pending
            || inv.trade_busy()
            || inv.trade.native_backup.is_some()
            || inv.trade.gate.partner.is_some()
            || inv.trade.gate.settling
            || !inv.trade.requests.is_empty()
            || self.trade.interaction(index).is_some()
            || !self.area.player_packet_gate(index, 0x19)
        {
            return None;
        }
        let world = &self.act_slot(self.client_act(index)).world;
        let object = world.object(world.interact_info(index)?)?;
        let unit = self.area.st.units.iter().find(|u| u.client == Some(index))?;
        let map = &self.area.st.map;
        let room = map.room_at_near(Some(unit.room? as usize), unit.pos.0, unit.pos.1)?;
        let local = world.local_room(room)?;
        if object.class != 0x10b
            || world.rooms.get(object.room)?.level != world.town_level
            || !map.room_in_town(Some(room))
            || (local != object.room && !world.near(local).contains(&object.room))
            || distance_to_xy(unit.pos, object.position[0], object.position[1]) >= 0x33
            || unit.guid != self.game.clients[index].guid
            || matches!(unit.mode, pmode::DEATH | pmode::DEAD)
        {
            return None;
        }
        Some((unit.stat(stat::LEVEL), unit.base_stats().get(&STAT_GOLDBANK).copied().unwrap_or(0)))
    }

    fn stash_checkpoint(&mut self, index: usize, peer: Peer, inventory: &Inventory, bank: i32) -> io::Result<()> {
        let mut live = self.save_state_with_inventory(peer, Some(inventory));
        for (id, value) in &mut live.stats {
            if *id == STAT_GOLDBANK {
                *value = bank;
            }
        }
        let source = self.slots[index].as_ref().and_then(|slot| slot.stash_source.as_ref()).expect("validated native owner");
        crate::character::native_write::write_native(&source.save, &source.original, &live, self.difficulty, source.tables.as_ref())?;
        Ok(())
    }

    /// A refused command consumes neither a live item ID nor a loot seed.
    pub fn apply_shared_stash(&mut self, peer: Peer, stash: &mut Stash, action: Action) -> io::Result<bool> {
        let (index, inv, save) = self.stash_owner(peer)?;
        let Some((level, personal)) = self.stash_access(index, inv) else {
            return Ok(false);
        };
        let loot = self.area.st.loot.as_ref().expect("checked stash inventory");
        let tables = &loot.data.tables;
        validate(tables, save, stash)?;
        if let Action::Gold { tab, amount } = action {
            let mut page = match tab {
                Tab::Shared(i) => {
                    let Some(page) = stash.pages.get_mut(usize::from(i)) else {
                        return Ok(false);
                    };
                    if amount > 0 && page.withdraw_only() {
                        return Ok(false);
                    }
                    Some(page)
                }
                Tab::Personal => None,
                _ => return Ok(false),
            };
            let bank = page.as_ref().map_or(personal, |p| p.gold as i32);
            let Some((gold, stored)) = balances(inv.gold, bank, amount, level) else {
                return Ok(false);
            };
            let mut staged = inv.clone();
            staged.gold = gold;
            self.stash_checkpoint(index, peer, &staged, if page.is_some() { personal } else { stored })?;
            if let Some(page) = page.take() {
                page.gold = stored as u32;
            } else {
                self.game.clients[index].changed_stats.retain(|&(id, _)| u32::from(id) != STAT_GOLDBANK);
                self.add_unit_stat(index, STAT_GOLDBANK, amount);
            }
            self.area.st.loot.as_mut().expect("checked stash inventory").inventory(index).gold = gold;
            self.area.sync_vitals_gold(&mut self.game);
            return Ok(true);
        }

        let (backpack_bounds, personal_bounds) =
            local_grid_bounds(tables, inv, self.game.clients[index].class);
        let old = local_items(inv, tables, save)?;
        let (backpack, personal_items) = old.iter().map(|(_, r)| r.clone()).partition(|r| r.item.stored.as_ref().is_some_and(|p| p.page == 1));
        let mut draft = Draft {
            backpack,
            personal: personal_items,
            backpack_bounds,
            personal_bounds,
            stash: stash.clone(),
            local_moves: Vec::new(),
        };
        Grid::load(tables, &draft.backpack, Tab::Backpack, backpack_bounds)?;
        Grid::load(tables, &draft.personal, Tab::Personal, personal_bounds)?;
        if !draft.edit(tables, action)? {
            return Ok(false);
        }
        validate(tables, save, &draft.stash)?;
        let next: Vec<_> = draft.backpack.iter().chain(&draft.personal).collect();
        let mut staged = inv.clone();
        let mut removed = Vec::new();
        let mut added = Vec::new();
        if draft.local_moves.is_empty() {
            removed.extend(old.iter().filter(|(_, r)| !next.contains(&r)).map(|(guid, _)| *guid));
            for &r in &next {
                if !old.iter().any(|(_, prev)| prev == r) {
                    added.push(read_record(r, false, save)?);
                }
            }
        } else {
            draft.reposition(&mut staged, &loot.data)?;
        }
        if draft.local_moves.is_empty() && removed.is_empty() && added.is_empty() {
            if *stash == draft.stash {
                return Ok(false);
            }
            self.stash_checkpoint(index, peer, &staged, personal)?;
            *stash = draft.stash;
            return Ok(true);
        }

        // Reuse normal removal, placement, socket, skill and packet paths on a detached inventory.
        let owner = self.game.clients[index].guid;
        let mut probe = Loot::new(Arc::clone(&loot.data), 1);
        probe.rng = loot.rng.clone();
        probe.rng.set_guid_counter(UnitType::Item, self.shared_guids.last(UnitType::Item));
        probe.current_frame = loot.current_frame;
        probe.inventories.push(staged);
        probe.inventory(index).player_guid = owner;
        for &guid in &removed {
            // Stashed books and scrolls do not contribute to the carried skill count.
            let staged = probe.inventory(index);
            let personal = staged.items.iter().any(|i| i.guid == guid && i.page == 4);
            let previous = personal.then(|| std::mem::take(&mut staged.skills));
            if probe.take_item_to_cursor(index, guid, true, true, false).is_err() {
                return Ok(false);
            }
            if let Some(skills) = previous {
                probe.inventory(index).skills = skills;
            }
            if let Some(displaced) = crate::item::save::release_hand_item(probe.inventory(index)) {
                probe.cancel_item_replenish(&displaced);
            }
        }
        let start = probe.inventory(index).items.len();
        let trees: Vec<_> = added.iter().map(|r| r.tree()).collect();
        if probe.restore_loaded(index, &trees, inv.gold, owner).len() != added.len() {
            return Ok(false);
        }
        let result = probe.inventory(index);
        result.gold_synced = inv.gold_synced;
        native::bind(tables, &mut result.items[start..], &added).map_err(invalid)?;
        let actual = local_items(result, tables, save)?;
        if actual.len() != next.len() || actual.iter().any(|(_, r)| !next.contains(&r)) {
            return Err(invalid("stash transfer changed native item data"));
        }
        let _ = probe.updated_item_messages(index, owner);
        if !probe.unported.is_empty() {
            return Err(invalid("unsupported native stash update"));
        }
        let mut inventory = probe.inventories.pop().expect("staged inventory");
        self.stash_checkpoint(index, peer, &inventory, personal)?;
        let direct = std::mem::take(&mut inventory.direct);
        let loot = self.area.st.loot.as_mut().expect("checked stash inventory");
        let removed_items: Vec<_> = {
            let current = loot.inventory(index);
            removed.iter().filter_map(|&guid| current.items.iter().find(|i| i.guid == guid).cloned()).collect()
        };
        for item in &removed_items {
            loot.cancel_item_replenish(item);
        }
        for guid in removed {
            loot.replenish_timers.remove(&guid);
        }
        loot.replenish_timers.extend(probe.replenish_timers);
        self.shared_guids.set(UnitType::Item, probe.rng.guid_counter(UnitType::Item));
        loot.rng = probe.rng;
        *loot.inventory(index) = inventory;
        self.game.clients[index].refresh_inventory = true;
        *stash = draft.stash;
        for packet in direct {
            self.game.clients[index].queue_packet(&packet);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::tables::{ITEMS_STRIDE, ItemRow};

    #[test]
    fn stash_gold_transfers_are_whole_and_checked() {
        assert_eq!(balances(0, 10000, -10000, 1), Some((10000, 0)));
        assert_eq!(balances(1, 10000, -10000, 1), None);
        assert_eq!(balances(100, 2499900, 100, 1), Some((0, 2500000)));
        assert_eq!(balances(100, 2499901, 100, 1), None);
        for amount in [0, i32::MIN, i32::MAX, -101, 101] {
            assert_eq!(balances(100, 100, amount, 1), None);
        }
    }

    #[test]
    fn stash_grid_checks_every_cell_and_keeps_failed_reservations_empty() {
        let mut grid = Grid::default();
        assert!(grid.reserve((8, 8), (2, 2), (10, 10)));
        assert!(!grid.reserve((7, 7), (2, 2), (10, 10)));
        assert!(grid.reserve((7, 7), (2, 1), (10, 10)));
        assert!(!grid.reserve((9, 0), (2, 1), (10, 10)));
        assert!(!grid.reserve((0, 3), (2, 2), (10, 4)));
        assert!(grid.reserve((0, 2), (2, 2), (10, 4)));
        // Classic personal stash is 6x4.
        let mut classic = Grid::default();
        assert!(!classic.reserve((5, 0), (2, 1), (6, 4)));
        assert!(!classic.reserve((0, 3), (1, 2), (6, 4)));
        assert!(classic.reserve((4, 2), (2, 2), (6, 4)));
    }

    fn fixtures() -> ItemTables {
        let row = |code: &[u8; 4], w, h| {
            let mut bytes = vec![0; ITEMS_STRIDE];
            bytes[0x80..0x84].copy_from_slice(code);
            bytes[0x10f..=0x110].copy_from_slice(&[w, h]);
            ItemRow(bytes)
        };
        let mut tables = ItemTables::synthetic(vec![row(b"axe ", 2, 3), row(b"cap ", 2, 2), row(b"r01 ", 1, 1)], vec![], vec![]);
        tables.weapons = 1;
        tables.armor = 1;
        tables.load_native_items(&[0; 4]).unwrap();
        let mut source = |file: &str| {
            let rows = match file {
                "weapons.txt" => "code\tAdvancedStashStackable\r\naxe\t0\r\n",
                "armor.txt" => "code\tAdvancedStashStackable\r\ncap\t0\r\n",
                "misc.txt" => "code\tAdvancedStashStackable\r\nr01\t1\r\n",
                _ => "*comment\r\nrow\r\n",
            };
            Some(rows.as_bytes().to_vec())
        };
        let compiled = crate::data_tables::compile_native(&mut source, &|_| 0);
        tables.load_native_stash_flags(&mut |name| Ok(compiled.bins[name.rsplit('\\').next().unwrap()].clone())).unwrap();
        tables
    }

    fn stored(code: &[u8; 4], page: u8, x: u8) -> Record {
        use d2_items::layout::d2r_item::{CompactBody, CompactCoded, StoredPos};
        let mut r = Record::default();
        r.item.flags = 0x200010;
        r.item.stored = Some(StoredPos { body_loc: 0, page, x, y: 0 });
        r.item.compact =
            Some(CompactBody { coded: Some(CompactCoded { code: u32::from_le_bytes(*code), ..Default::default() }), ..Default::default() });
        set_stack_count(&mut r.item, (code == b"r01 ").then_some(0)).unwrap();
        r
    }

    #[test]
    fn stash_deposit_split_whole_and_sort() {
        let tables = fixtures();
        let mut draft = Draft {
            backpack: vec![stored(b"r01 ", 1, 0), stored(b"r01 ", 1, 1), stored(b"cap ", 1, 2)],
            personal: vec![stored(b"r01 ", 5, 0)],
            backpack_bounds: (10, 4),
            personal_bounds: (10, 10),
            stash: Stash::empty(),
            local_moves: Vec::new(),
        };
        assert!(draft.edit(&tables, Action::DepositAll).unwrap());
        assert_eq!(draft.backpack, [stored(b"cap ", 1, 2)]);
        assert_eq!(draft.personal.len(), 1);
        let personal = Slot { tab: Tab::Personal, x: 0, y: 0 };
        assert!(draft.edit(&tables, Action::Deposit { from: personal }).unwrap());
        let from = Slot::material(2);
        let to = Slot { tab: Tab::Shared(4), x: 9, y: 9 };
        assert!(!draft.edit(&tables, Action::Move { from: Slot::material(258), to, count: 1 }).unwrap());
        assert!(!draft.edit(&tables, Action::Move { from, to, count: 4 }).unwrap());
        assert!(draft.edit(&tables, Action::Move { from, to, count: 2 }).unwrap());
        assert_eq!(draft.stash.pages[4].items.len(), 2);
        assert_eq!(draft.stash.materials.projection().unwrap()[0].count, 1);
        assert!(draft.edit(&tables, Action::Move { from, to: personal, count: 0 }).unwrap());
        assert!(draft.stash.materials.items.is_empty());
        assert_eq!(draft.personal, [stored(b"r01 ", 5, 0)]);
        draft.personal.push(stored(b"axe ", 5, 3));
        assert!(draft.edit(&tables, Action::Sort { tab: Tab::Personal }).unwrap());
        assert_eq!(draft.personal, [stored(b"axe ", 5, 0), stored(b"r01 ", 5, 2)]);
    }

    #[test]
    fn stash_withdraw_only_page_rejects_writes_and_allows_removal() {
        use d2_save::{layout::d2r_stash::D2rStash, stash::sections};
        let tables = fixtures();
        let empty = Stash::empty_bytes();
        let parts = sections(&empty).unwrap();
        let mut tab = D2rStash::decode(parts[0]).unwrap();
        tab.header.withdraw_only = 1;
        let mut bytes = tab.encode();
        for part in &parts[1..] {
            bytes.extend_from_slice(part);
        }
        let stash = Stash::parse_native(&bytes, &TxtSaveTables::default()).unwrap();
        let mut draft = Draft {
            backpack: vec![],
            personal: vec![],
            backpack_bounds: (10, 4),
            personal_bounds: (10, 10),
            stash,
            local_moves: Vec::new(),
        };
        let tab = Tab::Shared(0);
        assert!(!draft.writable(tab));
        assert!(!draft.edit(&tables, Action::Sort { tab }).unwrap());
        draft.stash.pages[0].items.push(stored(b"cap ", 5, 0));
        let from = Slot { tab, x: 0, y: 0 };
        let to = Slot { tab: Tab::Personal, x: 8, y: 8 };
        assert!(draft.edit(&tables, Action::Move { from, to, count: 0 }).unwrap());
        assert!(draft.stash.pages[0].items.is_empty());
        assert_eq!(position(&draft.personal[0]).unwrap(), (8, 8));
    }

    #[test]
    fn stash_live_admission_rejection_and_checkpoint() {
        use crate::{
            character::{
                native_load::{
                    NativeAdmission, NativeTables,
                    tests::{initialized_warlock, native_paths},
                },
                native_write::write_native,
            },
            data_source::DataRoot,
            item::{affix::ModList, item_save_replenish_tests::make_item, skill_select::Hand},
            multi_peer::{ConnectionId, PeerIdentity},
            save_transfer::UploadGameSpec,
            session::{ApplicationLoad, egress_frames::queue_load_into},
        };
        use super::super::live_world_cmds::LiveHotkeys;
        use std::num::NonZeroU32;
        for path in native_paths() {
            let root = DataRoot::native_d2r(path);
            root.share_reads();
            let mut source = root.open(true).unwrap();
            if source.data_build().unwrap() != Some(95032) {
                continue;
            }
            let tables = NativeTables::read(&mut source).unwrap();
            let save = initialized_warlock();
            let name = save.name();
            let game = UploadGameSpec { char_name: &name, expansion: true, hardcore: true, difficulty: 0, ladder: false, is_bnet: false };
            let bytes = save.encode_native(tables.save_tables()).unwrap();
            let mut admission = NativeAdmission::from_network_save(&bytes, &game, 3, &tables).unwrap().unwrap();
            admission.enable_shared_stash(&tables).unwrap();
            let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else { panic!("native load") };
            let player = admission.live_player(NonZeroU32::MIN).unwrap();
            let mut world = LiveWorld::create(&root, &player, 1).unwrap();
            let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
            world.admit(peer, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
            world.game.clients[0].connection_state = super::super::STATE_IN_GAME;
            world.frame(1, Default::default()).unwrap();
            let original = world.save_state(peer);
            let data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
            let rune = make_item(&data.tables, 100, b"r01 ", mode::CONTAINER, 4, 0);
            let mut r = record(&native::snapshot(&data.tables, &rune).unwrap(), tables.save_tables()).unwrap();
            set_stack_count(&mut r.item, Some(2)).unwrap();
            let mut stash = Stash::empty();
            stash.materials.items.push(r.clone());
            world.validate_shared_stash(&player, &stash).unwrap();
            stash.materials.items.push(r);
            assert!(world.validate_shared_stash(&player, &stash).is_err());
            stash.materials.items.pop();
            let from = Slot::material(rune.class_id as u16);
            let to = Slot { tab: Tab::Personal, x: 9, y: 9 };
            let take = Action::Move { from, to, count: 1 };
            assert!(!world.apply_shared_stash(peer, &mut stash, take).unwrap());
            let act = &mut world.act_slot_mut(0).world;
            let object = act.objects.iter().find(|o| o.class == 0x10b).expect("town stash");
            let (guid, pos) = (object.guid, object.position);
            act.interact.resize(1, None);
            act.interact[0] = Some(guid);
            let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
            unit.pos = (pos[0], pos[1]);
            let original_mode = unit.mode;
            unit.mode = pmode::DEAD;
            assert!(!world.apply_shared_stash(peer, &mut stash, take).unwrap());
            world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap().mode = original_mode;
            assert!(world.apply_shared_stash(peer, &mut stash, take).unwrap());
            let before = stash.clone();
            let counter = world.shared_guids.last(UnitType::Item);
            assert!(!world.apply_shared_stash(peer, &mut stash, take).unwrap());
            assert_eq!(stash, before);
            assert_eq!(world.shared_guids.last(UnitType::Item), counter);
            assert!(world.apply_shared_stash(peer, &mut stash, Action::Gold { tab: Tab::Personal, amount: -100 }).unwrap());
            assert!(world.apply_shared_stash(peer, &mut stash, Action::Gold { tab: Tab::Shared(4), amount: 100 }).unwrap());
            assert_eq!(stash.pages[4].gold, 100);
            let bytes = write_native(admission.save(), &original, &world.save_state(peer), 0, tables.save_tables()).unwrap();
            let next = NativeAdmission::from_network_save(&bytes, &game, 3, &tables).unwrap().unwrap();
            assert_eq!(position(&next.save().items.player.items[0]).unwrap(), (9, 9));
            let mut full = stash.clone();
            set_stack_count(&mut full.materials.items[0].item, Some(100)).unwrap();
            assert!(world.validate_shared_stash(&player, &full).is_err());
            set_stack_count(&mut full.materials.items[0].item, Some(99)).unwrap();
            let before = full.clone();
            assert!(!world.apply_shared_stash(peer, &mut full, Action::Deposit { from: to }).unwrap());
            assert_eq!(full, before);
            assert!(world.apply_shared_stash(peer, &mut stash, Action::Deposit { from: to }).unwrap());
            assert_eq!(stash.materials.projection().unwrap()[0].count, 2);

            let mut claw = crate::character::native_items::tests::mosaic::equipped_claws(&data, tables.save_tables(), 2).items.remove(0);
            claw.item.mode = 0;
            claw.item.stored.as_mut().unwrap().body_loc = 0;
            place(&mut claw, Tab::Shared(2), 0, 0).unwrap();
            stash.pages[2].items.push(claw.clone());
            let shared = Slot { tab: Tab::Shared(2), x: 0, y: 0 };
            let pack = Slot { tab: Tab::Backpack, x: 0, y: 0 };
            let owner = world.game.clients[0].guid;
            use crate::item::{pickup::{UNIT_ITEM, UNIT_PLAYER}, serialize::action};
            use d2_gs::d2gs_messages::ServerMessage;
            let updates = |loot: &mut Loot| {
                loot.updated_item_messages(0, owner).into_iter().map(|message| match message {
                    ServerMessage::ItemWorld(p) => (p.action, p.item_id, None),
                    ServerMessage::ItemOwned(p) => (p.action, p.item_id, Some((p.owner_type, p.owner_id))),
                    _ => panic!("expected an item update"),
                }).collect::<Vec<_>>()
            };
            world.area.st.loot.as_mut().unwrap().finish_item_updates();
            assert!(world.apply_shared_stash(peer, &mut stash, Action::Move { from: shared, to: pack, count: 0 }).unwrap());
            let loot = world.area.st.loot.as_mut().unwrap();
            let weapon = loot.inventory(0).items.iter().find(|i| !i.socketed.is_empty()).unwrap();
            let parent = weapon.guid;
            let mut messages = vec![(action::PUT_IN_CONTAINER, parent, None)];
            messages.extend(weapon.socketed.iter().map(|child| (action::ITEM_IN_SOCKET, child.guid, Some((UNIT_ITEM, parent)))));
            assert_eq!(messages.len(), 4);
            assert_eq!(updates(loot), messages);
            loot.finish_item_updates();

            // A plain lift keeps the socket tree with the cursor item.
            let mut lift = Loot::new(Arc::clone(&data), 1);
            lift.inventories.push(loot.inventory(0).clone());
            lift.take_item_to_cursor(0, parent, true, false, false).unwrap();
            messages[0] = (action::REMOVE_FROM_CONTAINER, parent, Some((UNIT_PLAYER, owner)));
            assert_eq!(updates(&mut lift), messages);

            // A deposit removes the parent and all three children from play.
            assert!(world.apply_shared_stash(peer, &mut stash, Action::Move { from: pack, to: shared, count: 0 }).unwrap());
            assert_eq!(updates(world.area.st.loot.as_mut().unwrap()), [messages[0]]);
            assert_eq!(stash.pages[2].items, [claw]);

            // Rearranging a carried scroll does not deplete its selected skill.
            let mut inv = world.area.st.loot.as_mut().unwrap().inventory(0).clone();
            let mut scroll = make_item(&data.tables, 400, b"tsc ", mode::CONTAINER, 0, 0);
            scroll.suffixes[0] = data.tables.affix.book_skills.iter().position(|&(id, _)| id == 219).unwrap() as u16;
            inv.skills = vec![(219, 1)];
            inv.hands.right = Hand { skill: 219, owner: u32::MAX };
            inv.items.push(scroll);
            let across = Slot { x: 8, ..pack };
            let mut moved = Draft {
                backpack: vec![],
                personal: vec![],
                backpack_bounds: (10, 4),
                personal_bounds: (10, 10),
                stash: Stash::empty(),
                local_moves: vec![(pack, across)],
            };
            moved.reposition(&mut inv, &data).unwrap();
            assert_eq!(inv.skills, [(219, 1)]);
            assert_eq!(inv.hands.right.skill, 219);
            moved.local_moves = vec![(across, to)];
            moved.reposition(&mut inv, &data).unwrap();
            assert_eq!(inv.skills, [(219, 0)]);
            assert_eq!(inv.hands.right.skill, 0);
            moved.local_moves = vec![(to, pack)];
            moved.reposition(&mut inv, &data).unwrap();
            assert_eq!(inv.skills, [(219, 1)]);

            // Two stored rings grant the same charged skill. A sort can move an item
            // into a cell another moved item still occupies in the original inventory.
            for (id, x) in [(300, 7), (301, 0)] {
                let mut ring = make_item(&data.tables, id, b"rin ", mode::CONTAINER, 4, 0);
                let mut stats = ModList { flags: 0x40, ..Default::default() };
                stats.set(204, (54 << 6) | 1, 0x1403);
                ring.mods.push(stats);
                let saved = native::snapshot(&data.tables, &ring).unwrap();
                stash.pages[0].items.push(record(&saved, tables.save_tables()).unwrap());
                let from = Slot { tab: Tab::Shared(0), x: 0, y: 0 };
                assert!(world.apply_shared_stash(peer, &mut stash, Action::Move { from, to: Slot { x, ..pack }, count: 0 }).unwrap());
            }
            let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
            let owners = [inv.items[0].guid, inv.items[1].guid];
            let mut keys = [0; 64];
            keys[..8].copy_from_slice(&[54, 0, 2, 0, 54, 0x80, 1, 0]);
            world.slots[0].as_mut().unwrap().hotkeys = LiveHotkeys::from_saved_image(&keys, Some(&inv.items));
            inv.hands.right = Hand { skill: 54, owner: owners[1] };
            inv.hands.switch_left = Hand { skill: 54, owner: owners[0] };
            let counter = world.shared_guids.last(UnitType::Item);
            let second = Slot { x: 1, ..pack };
            for action in [
                Action::Sort { tab: Tab::Backpack },
                Action::Move { from: second, to, count: 0 },
                Action::Move { from: pack, to: Slot { x: 8, ..to }, count: 0 },
                Action::Sort { tab: Tab::Personal },
                Action::Move { from: Slot { tab: Tab::Personal, ..pack }, to: second, count: 0 },
            ] {
                assert!(world.apply_shared_stash(peer, &mut stash, action).unwrap());
                assert_eq!(world.shared_guids.last(UnitType::Item), counter);
                let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
                assert_eq!([inv.items[0].guid, inv.items[1].guid], owners);
                assert_eq!([inv.hands.right.owner, inv.hands.switch_left.owner], [owners[1], owners[0]]);
                assert_eq!(world.save_state(peer).hotkeys, Some(keys));
            }
            let bytes = write_native(admission.save(), &original, &world.save_state(peer), 0, tables.save_tables()).unwrap();
            let mut rejoin = NativeAdmission::from_network_save(&bytes, &game, 3, &tables).unwrap().unwrap();
            rejoin.enable_shared_stash(&tables).unwrap();
            let h = &rejoin.save().head.header;
            assert_eq!([h.skill_keys[0].key, h.skill_keys[1].key], [2, 1]);
            assert_eq!([h.selected_skills[1].item_index, h.selected_skills[2].item_index], [2, 1]);
            let ApplicationLoad::ReadyGrouped(load) = rejoin.load_for_peer(NonZeroU32::MIN).unwrap() else { panic!("native reload") };
            let player = rejoin.live_player(NonZeroU32::MIN).unwrap();
            let mut fresh = LiveWorld::create(&root, &player, 1).unwrap();
            fresh.admit(peer, player.client.clone(), &player, &load, rejoin.load_priming_at(), &queue_load_into).unwrap();
            let items = &fresh.area.st.loot.as_mut().unwrap().inventory(0).items;
            let keys = &fresh.slots[0].as_ref().unwrap().hotkeys.slots;
            assert_eq!([keys[0].item_guid, keys[1].item_guid], [items[1].guid, items[0].guid]);
            assert_eq!((items[0].page, items[0].pos, items[0].init_seed), (0, (1, 0), 0x1234_5678 ^ 300));
            assert_eq!((items[1].page, items[1].pos, items[1].init_seed), (4, (1, 0), 0x1234_5678 ^ 301));
        }
    }

    #[test]
    fn stash_supports_classic_and_expansion_editions_with_edition_grid_bounds() {
        use crate::{
            character::native_load::{
                NativeAdmission, NativeTables,
                tests::{initialized_warlock, native_paths},
            },
            data_source::DataRoot,
            item::item_save_replenish_tests::make_item,
            multi_peer::{ConnectionId, PeerIdentity},
            save_transfer::UploadGameSpec,
            session::{ApplicationLoad, egress_frames::queue_load_into},
        };
        use d2_save::layout::d2r_head::HeaderLadder;
        use std::num::NonZeroU32;
        for path in native_paths() {
            let probe = DataRoot::native_d2r(path.clone());
            if !probe.open(true).is_ok_and(|mut s| s.data_build().ok().flatten() == Some(95032)) {
                continue;
            }
            for (edition, expansion) in [(1u8, false), (2, true)] {
                let root = DataRoot::native_d2r(path.clone()).for_native_edition(edition);
                root.share_reads();
                let mut source = root.open(expansion).unwrap();
                let tables = NativeTables::read(&mut source).unwrap();
                let mut save = initialized_warlock();
                save.head.header.class = 0; // Amazon (valid in Classic and Expansion)
                if let HeaderLadder::LadderV104(ladder) = &mut save.head.header.ladder {
                    ladder.game_version = edition;
                }
                if !expansion {
                    save.head.header.status &= !0x20;
                    save.items.tail = None;
                } else if let Some(tail) = &mut save.items.tail {
                    tail.demon = None;
                }
                let name = save.name();
                let game = UploadGameSpec {
                    char_name: &name,
                    expansion,
                    hardcore: true,
                    difficulty: 0,
                    ladder: false,
                    is_bnet: false,
                };
                let bytes = save.encode_native(tables.save_tables()).unwrap();
                let mut admission = NativeAdmission::from_network_save(&bytes, &game, edition, &tables).unwrap().unwrap();
                admission.enable_shared_stash(&tables).unwrap();
                let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else {
                    panic!("native load")
                };
                let player = admission.live_player(NonZeroU32::MIN).unwrap();
                let mut world = LiveWorld::create(&root, &player, 1).unwrap();
                let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
                world.admit(peer, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
                world.game.clients[0].connection_state = super::super::STATE_IN_GAME;
                world.frame(1, Default::default()).unwrap();
                let act = &mut world.act_slot_mut(0).world;
                let object = act.objects.iter().find(|o| o.class == 0x10b).expect("town stash");
                let (guid, pos) = (object.guid, object.position);
                act.interact.resize(1, None);
                act.interact[0] = Some(guid);
                world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap().pos = (pos[0], pos[1]);

                let data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
                let ring = make_item(&data.tables, 200, b"rin ", mode::CONTAINER, 4, 0);
                let mut rec = record(&native::snapshot(&data.tables, &ring).unwrap(), tables.save_tables()).unwrap();
                place(&mut rec, Tab::Shared(0), 9, 9).unwrap();
                let mut stash = Stash::empty();
                stash.pages[0].items.push(rec);
                world.validate_shared_stash(&player, &stash).unwrap();

                let shared_corner = Slot { tab: Tab::Shared(0), x: 9, y: 9 };
                let big_corner = Slot { tab: Tab::Personal, x: 9, y: 9 };
                let classic_corner = Slot { tab: Tab::Personal, x: 5, y: 3 };
                if !expansion {
                    // Classic personal stash is 6x4: (9, 9) must be rejected while (5, 3) succeeds.
                    assert!(!world.apply_shared_stash(peer, &mut stash, Action::Move { from: shared_corner, to: big_corner, count: 0 }).unwrap());
                    assert!(world.apply_shared_stash(peer, &mut stash, Action::Move { from: shared_corner, to: classic_corner, count: 0 }).unwrap());
                } else {
                    // Expansion personal stash is 10x10: (9, 9) succeeds.
                    assert!(world.apply_shared_stash(peer, &mut stash, Action::Move { from: shared_corner, to: big_corner, count: 0 }).unwrap());
                }
                // Shared stash gold transfer works in both Classic and Expansion.
                assert!(world.apply_shared_stash(peer, &mut stash, Action::Gold { tab: Tab::Personal, amount: -100 }).unwrap());
                assert!(world.apply_shared_stash(peer, &mut stash, Action::Gold { tab: Tab::Shared(0), amount: 100 }).unwrap());
                assert_eq!(stash.pages[0].gold, 100);
                // Base tables have no AdvancedStashStackable items, so DepositAll is refused.
                assert!(!world.apply_shared_stash(peer, &mut stash, Action::DepositAll).unwrap());
            }
        }
    }
}
