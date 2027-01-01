//! Native item sections for live admission and writeback. The game owns item units and
//! snapshots, while the shared save layouts own the bit stream and the edition-specific tail.

use std::{io, sync::Arc};

use d2_gs::d2gs_messages::ServerMessage;
use d2_items::{
    d2r_item_codec::{d2r_from_item, item_from_d2r},
    item_codec::{MODE_SOCKETED, MODE_STORED},
};
use d2_save::{
    character::SavedItem,
    d2r::D2rSave,
    layout::{
        d2r_head::Merc,
        d2r_item_lists::{Corpse, GolemSection, ItemList, Record},
    },
};
use d2_tables::SaveTables;

use super::live_world::{LivePlayer, LiveSave};
use crate::{
    item::{
        generate::{Item, mode},
        ground::Loot,
        native,
        pickup::Inventory,
        tables::ItemTables,
    },
    monster::live::{
        Area,
        combat::{
            bound_demon::BoundDemonSave,
            merc_load::{MercSaveData, SKILL_IRON_GOLEM},
        },
    },
};

const VERSION: u32 = 105;
const MERC_DEAD: u32 = 1 << 16;

fn invalid(reason: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_string())
}

#[derive(Clone, Debug)]
pub(crate) struct NativeItems {
    pub(super) stash_source: Option<(Arc<d2_tables::TxtSaveTables>, Arc<D2rSave>)>,
    edition: u8,
    class: u8,
    player: Vec<SavedItem>,
    corpse: Option<Vec<SavedItem>>,
    mercenary: bool,
    equipment: Vec<SavedItem>,
    golem: Option<SavedItem>,
    pub(super) demon: Option<BoundDemonSave>,
}

pub(super) fn read_record(record: &Record, filler: bool, tables: &dyn SaveTables) -> io::Result<SavedItem> {
    let (item, d2r) = item_from_d2r(&record.item, tables).map_err(invalid)?;
    let pad_bits = record.item.pad_bits;
    if (item.mode == MODE_SOCKETED) != filler
        || (filler && !record.socketed.is_empty())
        || item.ext.as_ref().map_or(0, |e| e.n_socketed as usize) != record.socketed.len()
    {
        return Err(invalid("invalid native socket tree"));
    }
    if item.mode == MODE_STORED && !matches!(item.page, 1 | 4 | 5) {
        return Err(invalid("native item outside backpack, cube or stash"));
    }
    if d2r_from_item(&item, &d2r, pad_bits, VERSION, tables).map_err(invalid)? != record.item {
        return Err(invalid("native item cannot be represented losslessly"));
    }
    let socketed = record.socketed.iter().map(|r| read_record(r, true, tables)).collect::<io::Result<_>>()?;
    Ok(SavedItem { item, pad_bits, d2r, socketed })
}

pub(crate) fn load(save: &D2rSave, tables: &dyn SaveTables) -> io::Result<NativeItems> {
    if save.version() != VERSION
        || save.items.corpses.corpses.len() > 1
        || usize::from(save.items.corpses.count) != save.items.corpses.corpses.len()
    {
        return Err(invalid("expected a v105 save with at most one corpse"));
    }
    let list = |list: &ItemList| -> io::Result<Vec<SavedItem>> {
        if usize::from(list.count) != list.items.len() {
            return Err(invalid("native item count mismatch"));
        }
        list.items.iter().map(|r| read_record(r, false, tables)).collect()
    };
    let tail = save.items.tail.as_ref();
    let equipment = tail.and_then(|t| t.mercenary.items.as_ref());
    if save.expansion() != tail.is_some() || (save.expansion() && save.has_mercenary()) != equipment.is_some() {
        return Err(invalid("native item sections disagree with character header"));
    }
    Ok(NativeItems {
        stash_source: None,
        edition: save.game_version(),
        class: save.class(),
        player: list(&save.items.player)?,
        corpse: save.items.corpses.corpses.first().map(|body| list(&body.items)).transpose()?,
        mercenary: save.has_mercenary(),
        equipment: equipment.map(list).transpose()?.unwrap_or_default(),
        golem: tail.and_then(|t| t.golem.item.as_ref()).map(|r| read_record(r, false, tables)).transpose()?,
        demon: tail
            .and_then(|t| t.demon.as_ref())
            .and_then(|section| section.demon.as_ref())
            .and_then(|demon| BoundDemonSave::from_d2s(demon, tables)),
    })
}

impl NativeItems {
    /// Check every placement in an isolated item area before allocating shared GUIDs,
    /// advancing the game's random stream or announcing the player to other clients.
    pub(super) fn preflight(&self, area: &Area, player: &LivePlayer, class: u8) -> io::Result<()> {
        if self.class != class || (self.edition != 1) != area.st.rules.expansion || player.expansion != area.st.rules.expansion {
            return Err(invalid("native inventory owner or expansion mismatch"));
        }
        if self.mercenary != player.hireling.is_some()
            || (player.expansion
                && player
                    .hireling
                    .as_ref()
                    .is_some_and(|saved| area.plan_hireling(saved, player.act).is_none_or(|plan| plan.level.is_none())))
        {
            return Err(invalid("native hireling cannot be restored"));
        }
        if self.golem.is_some() && !player.skills.iter().any(|&(id, level)| id == SKILL_IRON_GOLEM && level > 0) {
            return Err(invalid("native golem item without Iron Golem skill"));
        }
        let data = &area.st.loot.as_ref().ok_or_else(|| invalid("missing native loot tables"))?.data;
        let mut probe = Loot::new(Arc::clone(data), 1);
        self.restore_player(&mut probe, 0, player.gold, 1)?;
        self.restore_corpse(&mut probe, 0, 2)?;
        self.restore_merc(&mut probe, 0, 3)?;
        self.restore_golem(&mut probe)?;
        Ok(())
    }

    fn restore_list(&self, loot: &mut Loot, client: usize, gold: i32, owner: u32, records: &[SavedItem]) -> io::Result<()> {
        loot.set_native_inventory_owner(client, self.class, self.edition).ok_or_else(|| invalid("missing native inventory grid"))?;
        loot.inventory(client).native = true;
        let data = Arc::clone(&loot.data);
        let trees: Vec<_> = records.iter().map(SavedItem::tree).collect();
        let reported = loot.unported.len();
        let restored = loot.restore_loaded(client, &trees, gold, owner);
        if loot.unported.len() != reported || restored.len() != records.len() {
            return Err(invalid("incomplete native inventory placement"));
        }
        native::bind(&data.tables, &mut loot.inventory(client).items, records).map_err(invalid)
    }

    pub(super) fn restore_player(&self, loot: &mut Loot, client: usize, gold: i32, owner: u32) -> io::Result<Vec<ServerMessage>> {
        self.restore_worn(loot, client, gold, owner, None)
    }

    /// Restore the items, settling the equipment of a known wearer before the first owner update.
    pub(super) fn restore_worn(&self, loot: &mut Loot, client: usize, gold: i32, owner: u32, wearer: Option<&crate::item::equip::Wearer>) -> io::Result<Vec<ServerMessage>> {
        self.restore_list(loot, client, gold, owner, &self.player)?;
        if let Some(wearer) = wearer {
            crate::item::stats::recheck_saved_equipment(loot, client, wearer);
        }
        let reported = loot.unported.len();
        let messages = loot.updated_item_messages(client, owner);
        if loot.unported.len() != reported {
            return Err(invalid("native inventory cannot be sent to the player"));
        }
        loot.finish_item_updates();
        Ok(messages)
    }

    pub(super) fn has_corpse(&self) -> bool {
        self.corpse.is_some()
    }

    pub(super) fn restore_corpse(&self, loot: &mut Loot, client: usize, guid: u32) -> io::Result<Vec<Vec<u8>>> {
        let Some(records) = &self.corpse else { return Ok(Vec::new()) };
        let mut body = Inventory::default();
        body.client = client;
        body.player_guid = guid;
        body.skills = crate::item::stack::DEFAULT_ITEM_SKILLS.to_vec();
        let player = std::mem::replace(loot.inventory(client), body);
        let result = self.restore_list(loot, client, 0, guid, records);
        let body = std::mem::replace(loot.inventory(client), player);
        result?;
        Ok(loot.register_loaded_body(client, guid, body))
    }

    pub(super) fn restore_merc(&self, loot: &mut Loot, client: usize, guid: u32) -> io::Result<()> {
        if self.equipment.is_empty() {
            return Ok(());
        }
        let trees: Vec<_> = self.equipment.iter().map(SavedItem::tree).collect();
        let reported = loot.unported.len();
        loot.restore_hireling_items(client, guid, &trees, None);
        if loot.unported.len() != reported {
            return Err(invalid("incomplete native hireling placement"));
        }
        let merc = loot.hirelings.iter_mut().find(|h| h.guid == guid).ok_or_else(|| invalid("missing native hireling"))?;
        native::bind(&loot.data.tables, &mut merc.inventory.items, &self.equipment).map_err(invalid)
    }

    pub(super) fn restore_golem(&self, loot: &mut Loot) -> io::Result<Option<u32>> {
        let Some(saved) = &self.golem else { return Ok(None) };
        let guid = loot.restore_golem_item(&saved.tree(), (0, 0), None).ok_or_else(|| invalid("invalid native golem item"))?;
        let root = loot.items.iter_mut().find(|g| g.item.guid == guid).ok_or_else(|| invalid("missing native golem item"))?;
        let bound = native::bind(&loot.data.tables, std::slice::from_mut(&mut root.item), std::slice::from_ref(saved));
        if let Err(error) = bound {
            loot.discard_unplaced_item(guid);
            return Err(invalid(error));
        }
        Ok(Some(guid))
    }

    pub(super) fn pets_restored(&self, area: &Area, client: usize) -> bool {
        (!self.mercenary || self.edition == 1 || area.merc_save_data(client).is_some())
            && (self.golem.is_none() || area.golem_save_item(client).is_some())
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Body {
    guid: u32,
    x: u32,
    y: u32,
    items: Vec<SavedItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Snapshot {
    player: Vec<SavedItem>,
    corpse: Option<Body>,
    merc: Option<MercSaveData>,
    equipment: Vec<SavedItem>,
    golem: Option<SavedItem>,
}

fn inventory(tables: &ItemTables, items: &[Item]) -> Result<Vec<SavedItem>, String> {
    items
        .iter()
        .map(|item| {
            if !matches!(item.mode, mode::CONTAINER | mode::EQUIPMENT | mode::CURSOR | mode::BELT)
                || (item.mode == mode::CONTAINER && !matches!(item.page, 0 | 3 | 4))
            {
                return Err("unrepresentable native inventory placement".into());
            }
            native::snapshot(tables, item)
        })
        .collect()
}

pub(super) fn capture(area: &Area, client: usize, player: &[Item], body: Option<(u32, (i32, i32))>) -> Result<Snapshot, String> {
    let loot = area.st.loot.as_ref().ok_or("missing native item state")?;
    let tables = &loot.data.tables;
    if !loot.inventories.iter().any(|inv| inv.client == client && inv.native && !inv.trade.native_restore_failed) {
        return Err("native inventory is missing or incomplete".into());
    }
    if body.is_none() && loot.corpses.iter().any(|b| b.owner_client == client && !b.inventory.items.is_empty()) {
        return Err("native corpse has no live placement".into());
    }
    let corpse = if let Some((guid, (x, y))) = body {
        let body = loot.corpses.iter().find(|body| body.guid == guid).ok_or("missing native corpse inventory")?;
        let items = native::ordered(&body.inventory.items, body.inventory.primary_weapon);
        Some(Body { guid, x: x as u32, y: y as u32, items: inventory(tables, &items)? })
    } else {
        None
    };
    let merc = area.merc_save_data(client);
    if loot.hirelings.iter().any(|h| h.owner_client == client && !h.inventory.items.is_empty() && merc.is_none_or(|m| m.guid != h.guid)) {
        return Err("native equipment has no live hireling".into());
    }
    let equipment = if let Some(h) = merc.and_then(|m| loot.hirelings.iter().find(|h| h.guid == m.guid)) {
        inventory(tables, &native::ordered(&h.inventory.items, h.inventory.primary_weapon))?
    } else {
        Vec::new()
    };
    Ok(Snapshot {
        player: inventory(tables, player)?,
        corpse,
        merc,
        equipment,
        golem: area.golem_save_item(client).map(|item| native::snapshot(tables, item)).transpose()?,
    })
}

pub(super) fn record(saved: &SavedItem, tables: &dyn SaveTables) -> io::Result<Record> {
    let item = d2r_from_item(&saved.item, &saved.d2r, saved.pad_bits, VERSION, tables).map_err(invalid)?;
    let (decoded, data) = item_from_d2r(&item, tables).map_err(invalid)?;
    if decoded != saved.item || data != saved.d2r {
        return Err(invalid(format!("native item {} loses fields or exceeds a field width", saved.item.code_str())));
    }
    let socketed = saved.socketed.iter().map(|s| record(s, tables)).collect::<io::Result<_>>()?;
    Ok(Record { item, socketed })
}

pub(super) fn list(items: &[SavedItem], tables: &dyn SaveTables) -> io::Result<ItemList> {
    let count = u16::try_from(items.len()).map_err(invalid)?;
    let items = items.iter().map(|item| record(item, tables)).collect::<io::Result<_>>()?;
    Ok(ItemList { count, items })
}

fn snapshot(live: &LiveSave) -> io::Result<&Snapshot> {
    live.native_items.as_ref().ok_or_else(|| invalid("missing native inventory snapshot"))?.as_ref().map_err(invalid)
}

/// Refuse an incomplete inventory before retaining the live admission baseline.
pub fn validate(live: &LiveSave) -> io::Result<()> {
    snapshot(live).map(|_| ())
}

/// Write only changed sections. Preserve the loaded body's position and unknown word when
/// it was relocated to town on admission, and retain every unrelated hireling flag.
pub(crate) fn apply(save: &mut D2rSave, baseline: &LiveSave, live: &LiveSave, tables: &dyn SaveTables) -> io::Result<()> {
    if save.version() != VERSION {
        return Err(invalid("expected a v105 save"));
    }
    if live.carried.is_some() || live.corpse.is_some() || live.pets.is_some() {
        return Err(invalid("classic item sections on a native character"));
    }
    if baseline.native_items.is_none() && live.native_items.is_none() {
        return Ok(());
    }
    let (before, now) = (snapshot(baseline)?, snapshot(live)?);
    if before == now {
        return Ok(());
    }
    let mut next = save.clone();
    if now.player != before.player {
        next.items.player = list(&now.player, tables)?;
    }
    if now.corpse != before.corpse {
        let bodies = &mut next.items.corpses;
        let old = bodies.corpses.pop();
        if let Some(body) = &now.corpse {
            let mut out = if before.corpse.as_ref().is_some_and(|b| b.guid == body.guid) {
                old.ok_or_else(|| invalid("missing original native corpse"))?
            } else {
                Corpse { x: body.x, y: body.y, ..Corpse::default() }
            };
            out.items = list(&body.items, tables)?;
            bodies.corpses.push(out);
        }
        bodies.count = bodies.corpses.len() as u16;
    }
    if now.merc != before.merc {
        let header = &mut next.head.header.merc;
        *header = match now.merc {
            Some(m) => Merc {
                flags: (header.flags & !MERC_DEAD) | if m.dead { MERC_DEAD } else { 0 },
                seed: m.seed,
                name: m.name_index,
                hireling_id: m.hireling_id,
                experience: m.experience,
            },
            None => Merc::default(),
        };
        if next.has_mercenary() != now.merc.is_some() {
            return Err(invalid("unrepresentable native hireling header"));
        }
    }
    if let Some(tail) = next.items.tail.as_mut() {
        if now.merc.is_some() != before.merc.is_some() || now.equipment != before.equipment {
            tail.mercenary.items = now.merc.map(|_| list(&now.equipment, tables)).transpose()?;
        }
        if now.golem != before.golem {
            tail.golem = GolemSection {
                present: u8::from(now.golem.is_some()),
                item: now.golem.as_ref().map(|item| record(item, tables)).transpose()?,
            };
        }
    } else if !now.equipment.is_empty() || now.golem.is_some() {
        return Err(invalid("expansion items without native expansion tail"));
    }
    next.encode_native(tables).map_err(invalid)?;
    *save = next;
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
