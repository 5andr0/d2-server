//! Chat delivery, object activation, quest item hints, hireling commands, forced updates and item
//! transformation.

use crate::egress::{
    frame::{self, STATE_IN_GAME, relation},
    writers::{self, ChatStart, EventMessage},
};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{
    LiveWorld, PLAYER_UNIT_TYPE, STAT_EXPERIENCE, STAT_GOLD, STAT_HITPOINTS, STAT_LEVEL,
    STAT_MANA, STAT_MAXHP, STAT_MAXMANA, STAT_MAXSTAMINA, live_party,
};
use crate::{
    item::{
        drop::quality,
        generate::{self, GenContext, ItemUnits, flag as item_flag, mode as item_mode, stat as item_stat},
        pickup::{
            PAGE_INVENTORY, Status, UNIT_ITEM, UNIT_PLAYER, UPDATE_PUT_IN_CONTAINER,
            find_grid_position, grid_cells,
        },
        serialize,
    },
    monster::{
        ai::{UNIT_MONSTER, UnitId},
        live::combat::{cstat, merc_load::PETTYPE_HIREABLE},
    },
    quest::{a1q4, a2q6},
    seed::Seed,
    world::portal::UNIT_OBJECT,
};

/// Exclusive upper bound for unit types.
const UNIT_COUNT: u32 = 6;
/// Missile target type.
const UNIT_MISSILE: u32 = 3;
/// Interaction range for objects and quest items in subtiles.
const SHORT_INTERACT_RANGE: i32 = 10;
/// Hireling command range in subtiles.
const MERC_INTERACT_RANGE: i32 = 0x32;
/// Occupied footprint bits for players (0x0080), monsters (0x0100) and corpses (0x8000).
const OBJECT_COLLISION_MASK: u16 = 0x8180;
/// Sound for a successful item transformation.
const SOUND_TRANSMOGRIFY: u16 = 4;
/// Hireling acknowledgment sound for the owner.
const SOUND_MERC_COMMAND: u16 = 15;
/// Item row offsets for replacement type (0xC8), transformation flag (0x139) and minimum and
/// maximum quantities (0x13A and 0x13B).
const ITEMS_TXT_TMOG_TYPE: usize = 0xC8;
const ITEMS_TXT_TRANSMOGRIFY: usize = 0x139;
const ITEMS_TXT_TMOG_MIN: usize = 0x13A;
const ITEMS_TXT_TMOG_MAX: usize = 0x13B;
/// Item codes that reveal quest hints.
const CODE_INIFUSS_TRANSLATED: u32 = u32::from_le_bytes(*b"bkd ");
const CODE_HORADRIC_TOMB_SCROLL: u32 = u32::from_le_bytes(*b"trs ");
/// Whisper failure events in 0x5A.
const EVENT_WHISPER_NOT_IN_GAME: u8 = 0x04;
const EVENT_WHISPER_SQUELCHED: u8 = 0x0D;
/// Chat message types in 0x26.
const CHAT_PUBLIC: u8 = 0x01;
const CHAT_WHISPER: u8 = 0x02;
const CHAT_SYSTEM: u8 = 0x04;
const CHAT_WHISPER_ECHO: u8 = 0x06;
/// Chat message subtype in 0x26.
const CHAT_SUBTYPE_STANDARD: u8 = 0x02;
/// Gold text color for server chat notifications.
const CHAT_COLOR_SYSTEM: u8 = 0x04;
/// Expansion and classic item formats.
const ITEM_FORMAT_EXPANSION: u16 = 0x65;
const ITEM_FORMAT_CLASSIC: u16 = 2;

/// Check the maximum distance on either coordinate axis.
fn coords_in_range(player_pos: [i32; 2], target_pos: [i32; 2], range: i32) -> bool {
    (player_pos[0].wrapping_sub(target_pos[0])).abs() <= range
        && (player_pos[1].wrapping_sub(target_pos[1])).abs() <= range
}

/// Keep only bytes before the first NUL.
fn c_str_bytes(bytes: &[u8]) -> &[u8] {
    bytes
        .iter()
        .position(|&b| b == 0)
        .map_or(bytes, |end| &bytes[..end])
}

/// Build a 16-byte name buffer with space for a terminating NUL.
fn fixed_name16(src: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    let len = src.len().min(15);
    out[..len].copy_from_slice(&src[..len]);
    out
}

/// Clear the spell icon using the eight-byte 0x3F packet.
fn clear_transmogrify_icon_packet() -> [u8; 8] {
    [0x3F, 0xFF, 0, 0, 0, 0, 0xFF, 0xFF]
}

/// Adapter so `generate::create_item_instance` can allocate unit/item seeds and GUIDs from `Loot`.
struct LootUnitFactory<'a> {
    loot: &'a mut crate::item::ground::Loot,
}

impl ItemUnits for LootUnitFactory<'_> {
    fn create_item_unit(&mut self) -> (u32, Seed, Seed) {
        self.loot.create_item_unit()
    }

    fn unique_spawn(&mut self) -> Option<&mut [u32]> {
        Some(&mut self.loot.unique_spawn)
    }
}

/// Check whether an item of size `(inv_w, inv_h)` fits at `(x, y)` in inventory.
fn fits_at(cells: &[bool], grid_w: usize, grid_h: usize, x: i32, y: i32, inv_w: usize, inv_h: usize) -> bool {
    if x < 0 || y < 0 || inv_w == 0 || inv_h == 0 {
        return false;
    }
    let (x, y) = (x as usize, y as usize);
    if x + inv_w > grid_w || y + inv_h > grid_h {
        return false;
    }
    for dy in 0..inv_h {
        for dx in 0..inv_w {
            if cells[(y + dy) * grid_w + (x + dx)] {
                return false;
            }
        }
    }
    true
}

impl LiveWorld {
    /// Whether this player is interacting with a live player other than `other_idx`.
    fn is_interacting_with_other_player(&self, unit_idx: usize, other_idx: usize) -> bool {
        let Some(loot) = self.area.st.loot.as_ref() else { return false };
        let Some(inv) = loot.inventories.iter().find(|i| i.client == unit_idx) else { return false };
        let Some((UNIT_PLAYER, target_guid)) = inv.interact else { return false };
        let other_guid = self.game.clients[other_idx].guid;
        if target_guid == other_guid {
            return false;
        }
        self.game
            .clients
            .iter()
            .any(|c| c.unit.is_some() && c.guid == target_guid)
    }

    /// Chat carries a message ID, locale and NUL-terminated message and target. Messages must fit
    /// in 255 bytes. An empty target broadcasts to eligible players, respecting mute, squelch and
    /// private interactions.
    ///
    /// Match whispers by name without case sensitivity. Echo delivered whispers to the sender with
    /// 0x26 type 6, or report a blocked (0x0D) or absent (4) recipient with 0x5A.
    pub(super) fn chat_message(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() < 4 {
            return Status::BadData;
        }
        let msg_region = &packet[3..];
        let msg_len = msg_region.iter().position(|&b| b == 0).unwrap_or(msg_region.len());
        if msg_len >= 0x100 || msg_len + 4 >= packet.len() {
            return Status::BadData;
        }
        let message = &packet[3..3 + msg_len];
        let target_region = &packet[4 + msg_len..];
        let raw_target_len = target_region.iter().position(|&b| b == 0).unwrap_or(target_region.len());
        let target = &target_region[..raw_target_len.min(15)];

        // Silently discard messages containing 0xFF.
        if message.contains(&0xFF) {
            return Status::Ok;
        }

        let locale = packet[2];
        let sender_name = c_str_bytes(&self.game.clients[index].char_name).to_vec();
        let sender_level = self
            .area
            .st
            .units
            .iter()
            .find(|u| u.client == Some(index))
            .map(|u| u.stat(STAT_LEVEL))
            .unwrap_or_else(|| i32::from(self.game.clients[index].level)) as u8;

        let is_whisper = (1..=15).contains(&target.len());
        if !is_whisper
            && (self.try_players_chat_command(index, message) || self.try_dev_chat_command(index, message))
        {
            return Status::Ok;
        }
        let msg_type = if is_whisper { CHAT_WHISPER } else { CHAT_PUBLIC };

        let Ok(pkt) = writers::chat_start(&ChatStart {
            message_type: msg_type,
            language: locale,
            sub_type: CHAT_SUBTYPE_STANDARD,
            guid: 0,
            message_color: 0,
            color: sender_level,
            name: &sender_name,
            message,
        }) else {
            return Status::BadData;
        };

        let client_count = self.game.clients.len();
        if is_whisper {
            let mut delivered = false;
            let mut squelched = false;
            for recipient in 0..client_count {
                if self.game.clients[recipient].connection_state != STATE_IN_GAME {
                    continue;
                }
                let rec_name = c_str_bytes(&self.game.clients[recipient].char_name);
                if !rec_name.eq_ignore_ascii_case(target) {
                    continue;
                }
                if self.game.clients[recipient].unit.is_some() {
                    if live_party::flags_masked(&self.game, recipient, index, relation::HOVER_BLOCK_VIEWER) != 0
                        || live_party::flags_masked(&self.game, index, recipient, relation::HOVER_BLOCK_OWNER) != 0
                    {
                        squelched = true;
                        continue;
                    }
                }
                delivered = true;
                self.game.clients[recipient].queue_packet(&pkt);
            }
            if squelched {
                let event = EventMessage {
                    message_type: EVENT_WHISPER_SQUELCHED,
                    name1: fixed_name16(target),
                    ..EventMessage::default()
                };
                if let Ok(bytes) = writers::system_message(&event) {
                    self.game.clients[index].queue_packet(&bytes);
                }
            } else if delivered {
                if let Ok(echo) = writers::chat_start(&ChatStart {
                    message_type: CHAT_WHISPER_ECHO,
                    language: 0,
                    sub_type: CHAT_SUBTYPE_STANDARD,
                    guid: 0,
                    message_color: 0,
                    color: 0,
                    name: target,
                    message,
                }) {
                    self.game.clients[index].queue_packet(&echo);
                }
            } else {
                let event = EventMessage {
                    message_type: EVENT_WHISPER_NOT_IN_GAME,
                    name1: fixed_name16(target),
                    ..EventMessage::default()
                };
                if let Ok(bytes) = writers::system_message(&event) {
                    self.game.clients[index].queue_packet(&bytes);
                }
            }
        } else {
            // Broadcast only to clients in game.
            for recipient in 0..client_count {
                if self.game.clients[recipient].connection_state != STATE_IN_GAME {
                    continue;
                }
                if recipient != index && self.game.clients[recipient].unit.is_some() {
                    if live_party::flags_masked(&self.game, recipient, index, relation::HOVER_BLOCK_VIEWER) != 0 {
                        continue;
                    }
                    if live_party::flags_masked(&self.game, index, recipient, relation::HOVER_BLOCK_OWNER) != 0 {
                        continue;
                    }
                    if self.is_interacting_with_other_player(index, recipient)
                        || self.is_interacting_with_other_player(recipient, index)
                    {
                        continue;
                    }
                }
                self.game.clients[recipient].queue_packet(&pkt);
            }
        }
        Status::Ok
    }

    /// Send a server system chat notice (`0x26`, type `0x04`) to one client or all in-game clients.
    pub(super) fn send_system_chat(&mut self, recipient: Option<usize>, message: &[u8]) {
        let Ok(pkt) = writers::chat_start(&ChatStart {
            message_type: CHAT_SYSTEM,
            language: 0,
            sub_type: CHAT_SUBTYPE_STANDARD,
            guid: 0,
            message_color: CHAT_COLOR_SYSTEM,
            color: 0,
            name: b"",
            message,
        }) else {
            return;
        };
        match recipient {
            Some(index) => {
                if let Some(client) = self.game.clients.get_mut(index) {
                    client.queue_packet(&pkt);
                }
            }
            None => {
                for client in &mut self.game.clients {
                    if client.connection_state == STATE_IN_GAME {
                        client.queue_packet(&pkt);
                    }
                }
            }
        }
    }

    /// Handle `/players <1..=8|auto|reset|0>` public chat commands across all game modes.
    fn try_players_chat_command(&mut self, index: usize, raw: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(raw) else {
            return false;
        };
        let trimmed = text.trim();
        let Some(rest) = trimmed
            .strip_prefix("/players")
            .or_else(|| {
                trimmed
                    .get(..8)
                    .filter(|head| head.eq_ignore_ascii_case("/players"))
                    .map(|_| &trimmed[8..])
            })
        else {
            return false;
        };
        if !rest.is_empty() && !rest.starts_with(|c: char| c.is_ascii_whitespace() || c.is_ascii_digit()) {
            return false;
        }
        let arg = rest.trim();
        if arg.is_empty() {
            let (custom, effective) = self.difficulty_scaling();
            let notice = match custom {
                Some(n) => format!("Players set to {n}."),
                None => format!("Players set to auto (currently {effective})."),
            };
            self.send_system_chat(Some(index), notice.as_bytes());
            return true;
        }
        if arg == "0" || arg.eq_ignore_ascii_case("auto") || arg.eq_ignore_ascii_case("reset") {
            self.set_difficulty_scaling(None, true);
            return true;
        }
        if let Ok(n) = arg.parse::<u8>()
            && (1..=8).contains(&n)
        {
            self.set_difficulty_scaling(Some(n), true);
            return true;
        }
        self.send_system_chat(Some(index), b"Usage: /players <1-8|auto|reset|0>");
        true
    }

    fn try_dev_chat_command(&mut self, index: usize, raw: &[u8]) -> bool {
        enum DevCmd {
            God,
            Gold,
            Heal,
            Level,
            Respec,
            KillAll,
            Help,
        }
        let Ok(text) = std::str::from_utf8(raw) else {
            return false;
        };
        let trimmed = text.trim();
        if !trimmed.starts_with('/') {
            return false;
        }
        let (cmd, rest) = match trimmed.find(|c: char| c.is_ascii_whitespace()) {
            Some(pos) => (&trimmed[..pos], trimmed[pos..].trim()),
            None => (trimmed, ""),
        };
        let parsed = if cmd.eq_ignore_ascii_case("/god") || cmd.eq_ignore_ascii_case("/godmode") {
            DevCmd::God
        } else if cmd.eq_ignore_ascii_case("/gold") {
            DevCmd::Gold
        } else if cmd.eq_ignore_ascii_case("/heal") {
            DevCmd::Heal
        } else if cmd.eq_ignore_ascii_case("/level") {
            DevCmd::Level
        } else if cmd.eq_ignore_ascii_case("/respec") {
            DevCmd::Respec
        } else if cmd.eq_ignore_ascii_case("/killall") {
            DevCmd::KillAll
        } else if cmd.eq_ignore_ascii_case("/devhelp") || cmd.eq_ignore_ascii_case("/debug") {
            DevCmd::Help
        } else {
            return false;
        };
        if !self.dev_chat_commands_allowed() {
            self.send_system_chat(Some(index), b"Dev commands are disabled.");
            return true;
        }
        let sender_guid = self.game.clients.get(index).map(|c| c.guid);
        if sender_guid.is_none() || self.seated_host() != sender_guid {
            self.send_system_chat(Some(index), b"Only the session host may use dev commands.");
            return true;
        }
        match parsed {
            DevCmd::God => self.dev_cmd_god(index, rest),
            DevCmd::Gold => self.dev_cmd_gold(index, rest),
            DevCmd::Heal => self.dev_cmd_heal(index, rest),
            DevCmd::Level => self.dev_cmd_level(index, rest),
            DevCmd::Respec => self.dev_cmd_respec(index, rest),
            DevCmd::KillAll => self.dev_cmd_killall(index, rest),
            DevCmd::Help => self.send_system_chat(
                Some(index),
                b"Dev commands: /god, /gold [amount], /heal, /level <n>, /respec, /killall",
            ),
        }
        true
    }

    fn full_heal_player(&mut self, index: usize) -> bool {
        let Some(unit_id) = self.player_unit_id(index) else {
            return false;
        };
        if matches!(
            self.area.st.units[unit_id as usize].mode,
            super::pmode::DEATH | super::pmode::DEAD
        ) {
            return false;
        }
        let cured = self.area.with_ctx(|ctx| ctx.cure_harmful_states(unit_id));
        let (max_hp, max_mana, max_stamina) = {
            let unit = &mut self.area.st.units[unit_id as usize];
            let max_hp = unit.stat(STAT_MAXHP).max(0);
            let max_mana = unit.stat(STAT_MAXMANA).max(0);
            let max_stamina = unit.stat(STAT_MAXSTAMINA).max(0);
            for (stat_id, max) in [
                (STAT_HITPOINTS, max_hp),
                (STAT_MANA, max_mana),
                (cstat::STAMINA, max_stamina),
            ] {
                let bonus = unit
                    .stat(stat_id)
                    .wrapping_sub(unit.base_stats().get(&stat_id).copied().unwrap_or(0));
                unit.set(stat_id, max.wrapping_sub(bonus));
            }
            (max_hp, max_mana, max_stamina)
        };
        self.area.sync_players_out(&mut self.game);
        if let Some(client) = self.game.clients.get_mut(index) {
            for (stat_id, value) in [
                (STAT_HITPOINTS, max_hp),
                (STAT_MANA, max_mana),
                (cstat::STAMINA, max_stamina),
            ] {
                if let Ok(pkt) = writers::set_attribute(stat_id as u16, value as u32) {
                    client.queue_packet(&pkt);
                }
            }
        }
        if cured {
            frame::link_unit(&mut self.game, index);
        }
        true
    }

    fn dev_cmd_god(&mut self, index: usize, rest: &str) {
        let Some(unit_id) = self.player_unit_id(index) else {
            return;
        };
        let current = self.area.st.units[unit_id as usize].god_mode;
        let next = if rest.is_empty() {
            !current
        } else if rest.eq_ignore_ascii_case("on") {
            true
        } else if rest.eq_ignore_ascii_case("off") {
            false
        } else {
            self.send_system_chat(Some(index), b"Usage: /god [on|off]");
            return;
        };
        self.area.st.units[unit_id as usize].god_mode = next;
        if let Some(vitals) = self.game.clients.get_mut(index).and_then(|c| c.unit.as_mut()) {
            vitals.god_mode = next;
        }
        if next {
            let _ = self.full_heal_player(index);
            self.send_system_chat(Some(index), b"God mode ON");
        } else {
            self.send_system_chat(Some(index), b"God mode OFF");
        }
    }

    fn dev_cmd_gold(&mut self, index: usize, rest: &str) {
        const GOLD_PER_LEVEL: i32 = 10_000;
        let Some(unit_id) = self.player_unit_id(index) else {
            return;
        };
        let level = self.area.st.units[unit_id as usize].stat(STAT_LEVEL).max(1);
        let cap = level.saturating_mul(GOLD_PER_LEVEL);
        let Some(current) = self
            .area
            .st
            .loot
            .as_mut()
            .map(|loot| loot.inventory(index).gold.clamp(0, cap))
        else {
            return;
        };
        let (new_gold, notice) = if rest.is_empty() {
            (cap, format!("Gold set to {cap} (max {cap})."))
        } else {
            let Ok(amount) = rest.parse::<i64>() else {
                self.send_system_chat(Some(index), b"Usage: /gold [amount]");
                return;
            };
            if amount <= 0 {
                self.send_system_chat(Some(index), b"Usage: /gold [amount]");
                return;
            }
            let requested = i64::from(current).saturating_add(amount);
            let clamped = requested > i64::from(cap);
            let new_gold = requested.min(i64::from(cap)) as i32;
            let notice = if clamped {
                format!("Gold: {new_gold} (clamped to cap {cap}).")
            } else {
                format!("Gold: {new_gold}.")
            };
            (new_gold, notice)
        };
        if let Some(loot) = self.area.st.loot.as_mut() {
            loot.inventory(index).gold = new_gold;
        }
        self.area.sync_vitals_gold(&mut self.game);
        if let Some(client) = self.game.clients.get_mut(index) {
            client.basics.gold = new_gold as u32;
            if let Ok(pkt) = writers::set_attribute(STAT_GOLD as u16, new_gold as u32) {
                client.queue_packet(&pkt);
            }
        }
        self.send_system_chat(Some(index), notice.as_bytes());
    }

    fn dev_cmd_heal(&mut self, index: usize, rest: &str) {
        if !rest.is_empty() {
            self.send_system_chat(Some(index), b"Usage: /heal");
            return;
        }
        if self.full_heal_player(index) {
            self.send_system_chat(Some(index), b"Full heal.");
        } else {
            self.send_system_chat(Some(index), b"Cannot heal while dead.");
        }
    }

    fn dev_cmd_level(&mut self, index: usize, rest: &str) {
        let Some(unit_id) = self.player_unit_id(index) else {
            return;
        };
        let Ok(target) = rest.parse::<i32>() else {
            self.send_system_chat(Some(index), b"Usage: /level <n>");
            return;
        };
        let class = self.area.st.units[unit_id as usize].class;
        let current = self.area.st.units[unit_id as usize].stat(STAT_LEVEL);
        let max_level = self.area.st.rules.experience.max_level(class);
        if target < 1 || target > max_level {
            let notice = format!("Level must be between 1 and {max_level}.");
            self.send_system_chat(Some(index), notice.as_bytes());
            return;
        }
        if target <= current {
            let notice = format!("Character is already level {current}; target must be higher.");
            self.send_system_chat(Some(index), notice.as_bytes());
            return;
        }
        loop {
            let level = self.area.st.units[unit_id as usize].stat(STAT_LEVEL);
            if level >= target {
                break;
            }
            let exp_before = self.area.st.units[unit_id as usize].stat(STAT_EXPERIENCE) as u32;
            let next_threshold = self.area.st.rules.experience.line_level(class, level);
            let needed = next_threshold.saturating_sub(exp_before);
            if needed == 0 {
                break;
            }
            self.area
                .with_game_ctx(Some(&mut self.game), |ctx| ctx.apply_ancients_experience(index, needed));
            let level_after = self.area.st.units[unit_id as usize].stat(STAT_LEVEL);
            let exp_after = self.area.st.units[unit_id as usize].stat(STAT_EXPERIENCE) as u32;
            if level_after == level && exp_after == exp_before {
                break;
            }
        }
        self.area.sync_players_out(&mut self.game);
        let actual = self.area.st.units[unit_id as usize].stat(STAT_LEVEL);
        let notice = format!("Level set to {actual}.");
        self.send_system_chat(Some(index), notice.as_bytes());
    }

    fn dev_cmd_respec(&mut self, index: usize, rest: &str) {
        if !rest.is_empty() {
            self.send_system_chat(Some(index), b"Usage: /respec");
            return;
        }
        if self.player_unit_id(index).is_none() || self.npc.tables.is_none() {
            self.send_system_chat(Some(index), b"Cannot reset character right now.");
            return;
        }
        self.respec_player(index);
        self.send_system_chat(Some(index), b"Character stats and skills reset.");
    }

    fn dev_cmd_killall(&mut self, index: usize, rest: &str) {
        if !rest.is_empty() {
            self.send_system_chat(Some(index), b"Usage: /killall");
            return;
        }
        let Some(player_unit) = self.player_unit_id(index) else {
            return;
        };
        let Some(player_room) = self
            .slots
            .get(index)
            .and_then(Option::as_ref)
            .and_then(|s| s.walker.path.room)
            .or_else(|| self.game.clients[index].room.map(|r| r as usize))
        else {
            self.send_system_chat(Some(index), b"Killed 0 monsters.");
            return;
        };
        let act = usize::from(self.client_act(index));
        let rooms: Vec<u32> = if let Some(slot) = self.acts[act].as_ref()
            && let Some(player_level) = self.room_level(player_room)
        {
            slot.world
                .act
                .iter()
                .copied()
                .filter(|&r| slot.world.rooms[r].level == player_level)
                .map(|r| slot.world.global_room(r) as u32)
                .collect()
        } else if let Some(player_level) = self.area.st.ai.rooms.get(&(player_room as u32)).map(|r| r.level) {
            self.area
                .st
                .ai
                .rooms
                .iter()
                .filter(|(_, info)| info.level == player_level)
                .map(|(&room, _)| room)
                .collect()
        } else {
            vec![player_room as u32]
        };
        let killed = self
            .area
            .with_game_ctx(Some(&mut self.game), |ctx| ctx.kill_hostile_level_monsters(rooms, player_unit));
        self.area.sync_players_out(&mut self.game);
        let notice = format!("Killed {killed} monsters.");
        self.send_system_chat(Some(index), notice.as_bytes());
    }

    /// Carried items are always in reach. Other targets must exist in the same act and fall within
    /// range on both axes. An act mismatch is invalid data, while missing or distant units are
    /// invalid targets.
    fn close_enough_to_interact(&self, index: usize, unit_type: u32, guid: u32, range: i32) -> Status {
        let Some(slot) = self.slots.get(index).and_then(Option::as_ref) else {
            return Status::BadTarget;
        };
        let player_pos = slot.walker.path.subtile().map(i32::from);
        let player_act = self.client_act(index);

        if unit_type == u32::from(UNIT_ITEM) {
            if let Some(loot) = self.area.st.loot.as_ref() {
                if loot
                    .inventories
                    .iter()
                    .find(|i| i.client == index)
                    .is_some_and(|inv| inv.items.iter().any(|it| it.guid == guid))
                {
                    return Status::Ok;
                }
            }
        }

        let Some((target_act, target_pos)) = self.find_unit_act_and_pos(unit_type, guid) else {
            return Status::BadTarget;
        };
        if target_act != player_act {
            return Status::BadData;
        }
        if !coords_in_range(player_pos, target_pos, range) {
            return Status::BadTarget;
        }
        Status::Ok
    }

    /// Resolve the act and position of a unit, corpse, item or warp across loaded acts.
    fn find_unit_act_and_pos(&self, unit_type: u32, guid: u32) -> Option<(u8, [i32; 2])> {
        let room_act = |room: Option<u32>, fallback_act: u8| -> u8 {
            if let Some(r) = room
                && !self.area.st.map.room_acts.is_empty()
            {
                return self.area.st.map.room_act(r as usize);
            }
            fallback_act
        };
        match unit_type {
            0 => {
                // Live player or dead body.
                if let Some(body) = self.area.st.combat.corpses.iter().find(|c| c.guid == guid) {
                    let act = room_act(body.room, 0);
                    return Some((act, [body.pos.0, body.pos.1]));
                }
                let c_idx = self
                    .game
                    .clients
                    .iter()
                    .position(|c| c.unit.is_some() && c.guid == guid)?;
                let pos = self
                    .slots
                    .get(c_idx)
                    .and_then(Option::as_ref)
                    .map(|s| s.walker.path.subtile().map(i32::from))
                    .or_else(|| {
                        self.area
                            .st
                            .units
                            .iter()
                            .find(|u| u.kind == 0 && u.guid == guid)
                            .map(|u| [u.pos.0, u.pos.1])
                    })?;
                Some((self.client_act(c_idx), pos))
            }
            1 => {
                let u = self.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid)?;
                let act = room_act(u.room, self.client_acts.first().copied().unwrap_or(0));
                Some((act, [u.pos.0, u.pos.1]))
            }
            2 => {
                for act_slot in self.acts.iter().flatten() {
                    if let Some(obj) = act_slot.world.object(guid) {
                        return Some((act_slot.act, obj.position));
                    }
                }
                None
            }
            4 => {
                let loot = self.area.st.loot.as_ref()?;
                if let Some(g) = loot.items.iter().find(|g| g.item.guid == guid && g.item.mode == item_mode::GROUND) {
                    let act = room_act(g.room, 0);
                    return Some((act, [g.item.pos.0, g.item.pos.1]));
                }
                for inv in &loot.inventories {
                    if inv.items.iter().any(|it| it.guid == guid) {
                        let c_idx = inv.client;
                        let pos = self
                            .slots
                            .get(c_idx)
                            .and_then(Option::as_ref)
                            .map(|s| s.walker.path.subtile().map(i32::from))
                            .unwrap_or([0, 0]);
                        return Some((self.client_act(c_idx), pos));
                    }
                }
                None
            }
            5 => {
                for act_slot in self.acts.iter().flatten() {
                    if let Some(w) = act_slot.world.warps.iter().find(|w| w.guid == guid) {
                        return Some((act_slot.act, w.position));
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Validate a five-byte activation request within ten subtiles. Occupancy of the object's
    /// footprint controls transitions between modes 2 and 5. Send 0x0E on a change.
    pub(super) fn activate_object(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("5 bytes"));
        let status = self.close_enough_to_interact(index, u32::from(UNIT_OBJECT), guid, SHORT_INTERACT_RANGE);
        if status != Status::Ok {
            return status;
        }
        let act = self.client_act(index);
        let Some((global_room, [x, y], [sx, sy], mode)) = self.act_slot(act).world.object(guid).map(|obj| {
            (
                self.act_slot(act).world.global_room(obj.room),
                obj.position,
                obj.shape.size.map(|v| v.max(0) as u32),
                obj.mode,
            )
        }) else {
            return Status::BadTarget;
        };
        match mode {
            // Check collision without changing neutral mode.
            0 => {
                let _ = self
                    .area
                    .map()
                    .check_vector(Some(global_room), x, y, sx, sy, OBJECT_COLLISION_MASK);
            }
            // Synchronize modes 2 and 5 with footprint collision (0x8180).
            2 | 5 => {
                let hit = self
                    .area
                    .map()
                    .check_vector(Some(global_room), x, y, sx, sy, OBJECT_COLLISION_MASK);
                if hit == 0 {
                    if mode != 2 {
                        self.act_slot_mut(act).world.change_object_mode(guid, 2);
                    }
                } else if mode != 5 {
                    self.act_slot_mut(act).world.change_object_mode(guid, 5);
                }
            }
            _ => {}
        }
        Status::Ok
    }

    /// Validate a five-byte quest item request. Only held items reveal the stone order (`bkd `,
    /// 0x50 type 4) or tomb level (`trs `, type 0x0D).
    pub(super) fn quest_item_pickup(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("5 bytes"));
        let held_code = self
            .area
            .st
            .loot
            .as_ref()
            .and_then(|l| l.inventories.iter().find(|i| i.client == index))
            .and_then(|inv| inv.items.iter().find(|it| it.guid == guid))
            .map(|it| it.code);
        if held_code.is_none() {
            // Not held by this player: validate item exists, same act, Chebyshev <= 10.
            let status = self.close_enough_to_interact(index, u32::from(UNIT_ITEM), guid, SHORT_INTERACT_RANGE);
            if status != Status::Ok {
                return status;
            }
            // Only the holder receives quest information.
            return Status::Ok;
        }
        let code = held_code.expect("checked above");
        if code != CODE_INIFUSS_TRANSLATED && code != CODE_HORADRIC_TOMB_SCROLL {
            return Status::Ok;
        }
        let drained = if let Some(quests) = self.area.quests_mut()
            && let Some(player) = quests.player_by_client(index)
        {
            if code == CODE_INIFUSS_TRANSLATED {
                a1q4::send_stones_order(quests, player);
            } else {
                a2q6::send_tomb_level_info(quests, player);
            }
            quests.drain()
        } else {
            Vec::new()
        };
        for (to, bytes) in drained {
            if let Some(client) = self.game.clients.get_mut(to) {
                client.queue_packet(&bytes);
            }
        }
        Status::Ok
    }

    /// Read the hireling GUID, target GUID and target type from bytes 1..5, 5..9 and 9..13. Replace
    /// the owner's hireling commands with command 0x0C for that target and play sound 15 for the
    /// owner.
    pub(super) fn npc_interact_merc(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 0x0D {
            return Status::BadParams;
        }
        let merc_guid = u32::from_le_bytes(packet[1..5].try_into().expect("13 bytes"));
        let target_guid = u32::from_le_bytes(packet[5..9].try_into().expect("13 bytes"));
        let unit_type = u32::from_le_bytes(packet[9..13].try_into().expect("13 bytes"));
        if unit_type >= UNIT_COUNT {
            return Status::BadData;
        }
        let status = self.close_enough_to_interact(index, unit_type, target_guid, MERC_INTERACT_RANGE);
        if status != Status::Ok {
            return status;
        }
        // Verify ownership before directing the hireling at the target.
        let Some(player_unit) = self.area.st.units.iter().position(|u| u.client == Some(index)) else {
            return Status::BadTarget;
        };
        let owned_merc_guid = self
            .area
            .st
            .combat
            .summon
            .pets
            .get(&(player_unit as UnitId))
            .and_then(|lists| lists.get(PETTYPE_HIREABLE as usize))
            .and_then(|l| l.pets.first().copied());
        if owned_merc_guid != Some(merc_guid) {
            return Status::BadTarget;
        }
        let Some(merc_id) = self
            .area
            .st
            .units
            .iter()
            .position(|u| u.kind == UNIT_MONSTER && u.guid == merc_guid)
        else {
            return Status::BadTarget;
        };
        self.area
            .st
            .ai
            .replace_cmd(merc_id as UnitId, [0x0C, target_guid as i32, unit_type as i32, 0, 0]);
        let mut sound_pkt = vec![0x2C, UNIT_MONSTER as u8];
        sound_pkt.extend_from_slice(&merc_guid.to_le_bytes());
        sound_pkt.extend_from_slice(&SOUND_MERC_COMMAND.to_le_bytes());
        self.game.clients[index].queue_packet(&sound_pkt);
        Status::Ok
    }

    /// Whether the source is in the requester's room or one of its neighbors.
    fn in_neighbored_rooms(&self, index: usize, src_room: u32) -> bool {
        let client = &self.game.clients[index];
        let Some(own_room) = client.room else { return false };
        if own_room == src_room {
            return true;
        }
        if client.adjacent_rooms.contains(&src_room) {
            return true;
        }
        // Fall back to the act world's room adjacency if the egress adjacent_rooms mirror is empty.
        let act = self.client_act(index);
        if let Some(act_slot) = self.acts[usize::from(act)].as_ref()
            && let (Some(own_local), Some(src_local)) = (
                act_slot.world.local_room(own_room as usize),
                act_slot.world.local_room(src_room as usize),
            )
        {
            return act_slot.world.adjacent(own_local).contains(&src_local);
        }
        false
    }

    /// A nine-byte update request must name an existing unit in the same or a neighboring room.
    /// Players may request only themselves. Observers receive a reassignment with fade (0x15) for
    /// players and monsters. Other unit types queue an update without repeating their
    /// initialization.
    pub(super) fn force_unit_update(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let unit_type = u32::from_le_bytes(packet[1..5].try_into().expect("9 bytes"));
        let guid = u32::from_le_bytes(packet[5..9].try_into().expect("9 bytes"));
        if unit_type >= UNIT_COUNT {
            return Status::BadData;
        }
        match unit_type {
            0 => {
                // Reject any player GUID other than the requester's before checking existence.
                if self.game.clients[index].guid != guid {
                    return Status::BadParams;
                }
                let Some(room) = self.game.clients[index].room else {
                    return Status::BadTarget;
                };
                let [x, y] = self
                    .slots
                    .get(index)
                    .and_then(Option::as_ref)
                    .map(|s| s.walker.path.subtile())
                    .or_else(|| {
                        self.game.clients[index]
                            .unit
                            .map(|u| [u.position.0 as u16, u.position.1 as u16])
                    })
                    .unwrap_or([0, 0]);
                let reassign = ServerMessage::Reassign(s2c::Reassign {
                    unit_type: PLAYER_UNIT_TYPE,
                    unit_id: guid,
                    x,
                    y,
                    reassign: 1,
                })
                .encode();
                for viewer in 0..self.game.clients.len() {
                    if self.game.clients[viewer].connection_state == STATE_IN_GAME
                        && self.in_neighbored_rooms(viewer, room)
                    {
                        self.game.clients[viewer].queue_packet(&reassign);
                    }
                }
                Status::Ok
            }
            1 => {
                let Some((room, pos)) = self
                    .area
                    .st
                    .units
                    .iter()
                    .find(|u| u.kind == UNIT_MONSTER && u.guid == guid)
                    .map(|u| (u.room, u.pos))
                else {
                    return Status::BadTarget;
                };
                let Some(room) = room else { return Status::BadTarget };
                if !self.in_neighbored_rooms(index, room) {
                    return Status::BadTarget;
                }
                let reassign = ServerMessage::Reassign(s2c::Reassign {
                    unit_type: UNIT_MONSTER as u8,
                    unit_id: guid,
                    x: pos.0 as u16,
                    y: pos.1 as u16,
                    reassign: 1,
                })
                .encode();
                for viewer in 0..self.game.clients.len() {
                    if self.game.clients[viewer].connection_state == STATE_IN_GAME
                        && self.in_neighbored_rooms(viewer, room)
                    {
                        self.game.clients[viewer].queue_packet(&reassign);
                    }
                }
                Status::Ok
            }
            2 => {
                let mut found_room = None;
                for act_slot in self.acts.iter().flatten() {
                    if let Some(obj) = act_slot.world.object(guid) {
                        found_room = Some(act_slot.world.global_room(obj.room) as u32);
                        break;
                    }
                }
                let Some(room) = found_room else { return Status::BadTarget };
                if !self.in_neighbored_rooms(index, room) {
                    return Status::BadTarget;
                }
                Status::Ok
            }
            UNIT_MISSILE => Status::BadTarget,
            4 => {
                let Some(loot) = self.area.st.loot.as_ref() else {
                    return Status::BadTarget;
                };
                let Some(room) = loot
                    .items
                    .iter()
                    .find(|g| g.item.guid == guid && g.item.mode == item_mode::GROUND)
                    .and_then(|g| g.room)
                else {
                    return Status::BadTarget;
                };
                if !self.in_neighbored_rooms(index, room) {
                    return Status::BadTarget;
                }
                Status::Ok
            }
            5 => {
                let mut found_room = None;
                for act_slot in self.acts.iter().flatten() {
                    if let Some(w) = act_slot.world.warps.iter().find(|w| w.guid == guid) {
                        found_room = Some(act_slot.world.global_room(w.room) as u32);
                        break;
                    }
                }
                let Some(room) = found_room else { return Status::BadTarget };
                if !self.in_neighbored_rooms(index, room) {
                    return Status::BadTarget;
                }
                Status::Ok
            }
            _ => Status::BadData,
        }
    }

    /// A five-byte transformation request uses 0xFFFFFFFF to cancel. Consume an eligible stored
    /// item (0x9D action 5), create a normal-quality replacement with the configured quantity and
    /// play sound 4. Prefer the original slot, then free inventory space, then the ground. Always
    /// clear the spell icon (0x3F).
    pub(super) fn transmogrify_item(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let item_guid = u32::from_le_bytes(packet[1..5].try_into().expect("5 bytes"));
        if item_guid != u32::MAX {
            let exists = self.area.st.loot.as_ref().is_some_and(|l| {
                l.items.iter().any(|g| g.item.guid == item_guid)
                    || l.inventories.iter().any(|inv| inv.items.iter().any(|it| it.guid == item_guid))
            });
            if !exists {
                return Status::BadTarget;
            }
        }

        let transmogrified = if item_guid != u32::MAX {
            self.item_mode_transmorgify(index, item_guid)
        } else {
            false
        };

        let player_guid = self.game.clients[index].guid;
        if transmogrified {
            let mut sound_pkt = vec![0x2C, PLAYER_UNIT_TYPE];
            sound_pkt.extend_from_slice(&player_guid.to_le_bytes());
            sound_pkt.extend_from_slice(&SOUND_TRANSMOGRIFY.to_le_bytes());
            self.game.clients[index].queue_packet(&sound_pkt);
        }
        // Clear the spell icon even on cancellation.
        self.game.clients[index].queue_packet(&clear_transmogrify_icon_packet());
        Status::Ok
    }

    /// Replace a stored item using its transformation settings.
    fn item_mode_transmorgify(&mut self, index: usize, item_guid: u32) -> bool {
        let player_guid = self.game.clients[index].guid;
        let player_class = i32::from(self.game.clients[index].class);
        let player_pos = self
            .slots
            .get(index)
            .and_then(Option::as_ref)
            .map(|s| {
                let p = s.walker.path.subtile();
                (i32::from(p[0]), i32::from(p[1]))
            })
            .unwrap_or((0, 0));
        let player_room = self.game.clients[index].room;
        let expansion = self.expansion;
        let difficulty = self.difficulty;
        let closed_non_ladder = self.area.st.closed_non_ladder();
        let frame = self.game.frame;

        let Some(loot) = self.area.st.loot.as_mut() else {
            return false;
        };
        let data = std::sync::Arc::clone(&loot.data);
        let tables = &data.tables;

        // Require a stored item in this player's inventory.
        let Some((pos_idx, mut old_item)) = loot
            .inventories
            .iter()
            .find(|inv| inv.client == index)
            .and_then(|inv| inv.items.iter().enumerate().find(|(_, it)| it.guid == item_guid))
            .map(|(i, it)| (i, it.clone()))
        else {
            return false;
        };
        if old_item.mode != item_mode::CONTAINER {
            return false;
        }
        let Some(row) = tables.item(old_item.class_id) else {
            return false;
        };
        if row.0.len() <= ITEMS_TXT_TMOG_MAX || row.0[ITEMS_TXT_TRANSMOGRIFY] == 0 {
            return false;
        }
        let tmog_code = u32::from_le_bytes(
            row.0[ITEMS_TXT_TMOG_TYPE..ITEMS_TXT_TMOG_TYPE + 4]
                .try_into()
                .expect("4 bytes"),
        );
        let Some(tmog_class_id) = tables.class_from_code(tmog_code) else {
            return false;
        };
        let tmog_min = row.0[ITEMS_TXT_TMOG_MIN];
        let tmog_max = row.0[ITEMS_TXT_TMOG_MAX];

        // The consumed item reports its last withdrawal page at its current cell.
        old_item.page = old_item.previous_page;
        let remove_pkt = serialize::item_unit_packet(
            tables,
            &old_item,
            5,
            item_flag::REMOVED,
            (UNIT_PLAYER, player_guid),
        );
        {
            let inv = loot.inventory(index);
            let removed = inv.items.remove(pos_idx);
            inv.updates.retain(|&(g, _)| g != item_guid);
            if let Some(pkt) = remove_pkt {
                inv.direct.push(pkt);
            }
            loot.cancel_item_replenish(&removed);
        }

        // Create the replacement from its configured item type.
        let ctx = GenContext {
            class_id: tmog_class_id,
            quality: quality::NORMAL,
            file_index: 2,
            flags: 0,
            item_level: old_item.item_level,
            pos: old_item.pos,
            item_format: if expansion { ITEM_FORMAT_EXPANSION } else { ITEM_FORMAT_CLASSIC },
            expansion,
            difficulty,
            closed_non_ladder,
            source_class: None,
            source_is_player: false,
        };
        let created = {
            let mut factory = LootUnitFactory { loot };
            generate::create_item_instance(tables, &mut factory, &ctx)
        };
        let Some(mut new_item) = created else {
            return false;
        };

        // Roll quantity using the player's seed.
        if tmog_min == 0 || tmog_max == 0 {
            new_item.set(item_stat::QUANTITY, 0);
        } else {
            let diff = u32::from(tmog_max).wrapping_sub(u32::from(tmog_min));
            let rand_qty = self
                .area
                .st
                .units
                .iter_mut()
                .find(|u| u.client == Some(index))
                .map_or(0, |u| u.seed.draw_below(diff as i32));
            new_item.set(item_stat::QUANTITY, (rand_qty as i32).wrapping_add(i32::from(tmog_min)));
        }

        // Try the original slot, any free inventory cell, then the ground.
        let new_row = tables.item(tmog_class_id).expect("tmog item row");
        let (inv_w, inv_h) = (usize::from(new_row.inv_width()), usize::from(new_row.inv_height()));
        let grid_dims = loot.inventory(index).page_grid(tables, player_class, PAGE_INVENTORY)
            .map(|(w, h)| (usize::from(w), usize::from(h)));
        let placed_pos = grid_dims.and_then(|(gw, gh)| {
            let inv = loot.inventory(index);
            let cells = grid_cells(tables, inv, gw, gh);
            if fits_at(&cells, gw, gh, old_item.pos.0, old_item.pos.1, inv_w, inv_h) {
                Some(old_item.pos)
            } else {
                find_grid_position(&cells, gw, gh, inv_w, inv_h).map(|(x, y)| (x as i32, y as i32))
            }
        });

        match placed_pos {
            Some(pos) => {
                new_item.mode = item_mode::CONTAINER;
                new_item.page = PAGE_INVENTORY;
                new_item.body_loc = 0;
                new_item.pos = pos;
                let new_guid = new_item.guid;
                let placed = new_item.clone();
                let inv = loot.inventory(index);
                inv.class_id = Some(player_class);
                inv.items.push(new_item);
                inv.upsert(new_guid, UPDATE_PUT_IN_CONTAINER);
                if new_row.quest() {
                    loot.quest_item_events.push(crate::item::ground::QuestItemEvent {
                        client: Some(index),
                        body: None,
                        picked_up: true,
                        guid: placed.guid,
                        class_id: placed.class_id,
                        code: placed.code,
                        quest_id: new_row.quest_id(),
                        mode: placed.mode,
                        room: None,
                        pos: placed.pos,
                    });
                }
                loot.refresh_item_replenish(&placed, frame);
            }
            None => {
                let dropped = new_item.clone();
                if loot.drop_item_by(&mut self.area.st.map, Some(index), new_item, player_pos, player_room, frame).is_some() {
                    loot.refresh_item_replenish(&dropped, frame);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        character::live_world::LivePlayer,
        item::generate::Item,
    };
    use d2_save::save_header::SavedHireling;
    use crate::{
        egress::{frame::Client, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };
    use std::collections::BTreeMap;
    use std::path::Path;

    fn test_data() -> Option<std::path::PathBuf> {
        std::env::var_os("D2_SERVER_TEST_DATA").map(std::path::PathBuf::from)
    }

    fn make_player(guid: u32, name: &[u8], class: u8, hardcore: bool, level: u16, with_merc: bool) -> (Client, LivePlayer) {
        let client = Client {
            guid,
            class,
            char_name: name.to_vec(),
            level,
            hardcore,
            unit: Some(PlayerVitals {
                hitpoints: 200 << 8,
                max_life: 200 << 8,
                mana: 100 << 8,
                max_mana: 100 << 8,
                stamina: 90 << 8,
                max_stamina: 90 << 8,
                ..PlayerVitals::default()
            }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
        let player = LivePlayer {
            native_items: None,
            client: client.clone(),
            strength: 40,
            dexterity: 25,
            vitality: 25,
            energy: 25,
            armor_class: 5,
            stat_points: 0,
            new_skills: 0,
            gold_bank: 0,
            saved_stats: Vec::new(),
            spoken: 0,
            intro2: 0,
            items: None,
            gold: 500,
            expansion: true,
            difficulty: 0,
            ladder: false,
            quest_record: [0u16; 48],
            hireling: with_merc.then_some(SavedHireling {
                dead: false,
                seed: 0x1234,
                name_index: 3,
                hireling_id: 1,
                experience: 5000,
            }),
            act: 0,
            skills: vec![],
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        };
        (client, player)
    }

    fn chat_packet(msg_type: u8, locale: u8, msg: &[u8], target: &[u8]) -> Vec<u8> {
        let mut pkt = vec![0x15, msg_type, locale];
        pkt.extend_from_slice(msg);
        pkt.push(0);
        pkt.extend_from_slice(target);
        pkt.push(0);
        pkt.push(0);
        pkt
    }

    /// Split queued packet bundles into individual server messages.
    fn flush_packets(world: &mut LiveWorld, peer: Peer) -> Vec<Vec<u8>> {
        use d2_gs::d2gs_messages::{FrameLen, s2c_frame_len};
        let mut out = Vec::new();
        for node in world.flush(peer, false) {
            let mut rest = node.as_slice();
            while !rest.is_empty() {
                match s2c_frame_len(rest) {
                    FrameLen::Complete(n) => {
                        out.push(rest[..n].to_vec());
                        rest = &rest[n..];
                    }
                    other => panic!("unexpected S2C frame {other:?} in {rest:02x?}"),
                }
            }
        }
        out
    }

    fn build_two_player_world(data_dir: &Path, hc: bool) -> (LiveWorld, Peer, Peer, u32) {
        let (c1, p1) = make_player(1, b"Alpha", 0, hc, 12, true); // Amazon (female)
        let (c2, p2) = make_player(2, b"Beta", 3, hc, 15, false); // Paladin (male)
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data_dir), &p1, 1).expect("create LiveWorld");
        let peer1 = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        let peer2 = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
        world.admit(peer1, c1, &p1, &[], None, &|_, _, _| Ok(())).expect("admit Alpha");
        world.admit(peer2, c2, &p2, &[], None, &|_, _, _| Ok(())).expect("admit Beta");
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.game.clients[1].connection_state = STATE_IN_GAME;
        world.frame(1, BTreeMap::new()).expect("initial frame");
        let _ = world.flush(peer1, false);
        let _ = world.flush(peer2, false);
        (world, peer1, peer2, 2)
    }

    #[test]
    fn chat_validation_and_helpers() {
        assert_eq!(clear_transmogrify_icon_packet(), [0x3F, 0xFF, 0, 0, 0, 0, 0xFF, 0xFF]);
        assert_eq!(fixed_name16(b"0123456789ABCDEFGH"), *b"0123456789ABCDE\0");
        assert!(coords_in_range([100, 100], [110, 90], 10));
        assert!(!coords_in_range([100, 100], [111, 100], 10));
        let mut cells = vec![false; 10 * 4];
        cells[0] = true;
        assert!(!fits_at(&cells, 10, 4, 0, 0, 1, 1));
        assert!(fits_at(&cells, 10, 4, 1, 0, 2, 2));
        assert!(!fits_at(&cells, 10, 4, 9, 0, 2, 1));
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn social_cmds_and_party_screen_match_expected_results() {
        let data_dir = test_data().expect("set D2_SERVER_TEST_DATA");
        let (mut world, peer1, peer2, mut frame) = build_two_player_world(&data_dir, true);

        // 1. Check chat bounds, forbidden bytes, broadcasts, whispers and offline recipients.
        assert_eq!(world.chat_message(0, &[0x15, 1, 0]), Status::BadData);
        assert_eq!(world.chat_message(0, &[0x15, 1, 0, b'a', 0]), Status::BadData);
        let mut too_long = vec![0x15, 1, 0];
        too_long.extend_from_slice(&[b'x'; 256]);
        too_long.extend_from_slice(&[0, 0]);
        assert_eq!(world.chat_message(0, &too_long), Status::BadData);
        // 0xFF byte dropped silently (OK, no packets).
        assert_eq!(world.chat_message(0, &chat_packet(1, 0, &[b'a', 0xFF, b'b'], b"")), Status::Ok);
        assert!(flush_packets(&mut world, peer1).is_empty());
        assert!(flush_packets(&mut world, peer2).is_empty());

        // Normal public broadcast: both Alpha and Beta receive 0x26 type 1 with Alpha's level (12).
        assert_eq!(world.chat_message(0, &chat_packet(1, 3, b"hello all", b"")), Status::Ok);
        let p0 = flush_packets(&mut world, peer1);
        let p1 = flush_packets(&mut world, peer2);
        assert_eq!(p0.len(), 1);
        assert_eq!(p0, p1);
        assert_eq!(&p0[0][..10], &[0x26, 0x01, 0x03, 0x02, 0, 0, 0, 0, 0, 12]);
        assert!(p0[0][10..].starts_with(b"Alpha\0hello all\0"));

        // Whisper (case-insensitive "beta"): Beta receives 0x26 type 2, Alpha receives 0x26 type 6 echo.
        assert_eq!(world.chat_message(0, &chat_packet(2, 1, b"secret", b"beta")), Status::Ok);
        let p0 = flush_packets(&mut world, peer1);
        let p1 = flush_packets(&mut world, peer2);
        assert_eq!(p1.len(), 1);
        assert_eq!(&p1[0][..10], &[0x26, 0x02, 0x01, 0x02, 0, 0, 0, 0, 0, 12]);
        assert!(p1[0][10..].starts_with(b"Alpha\0secret\0"));
        assert_eq!(p0.len(), 1);
        assert_eq!(&p0[0][..10], &[0x26, 0x06, 0x00, 0x02, 0, 0, 0, 0, 0, 0]);
        assert!(p0[0][10..].starts_with(b"beta\0secret\0"));

        // Whisper to offline player: Alpha receives 0x5A type 4 with target name.
        assert_eq!(world.chat_message(0, &chat_packet(2, 0, b"hi", b"Nobody")), Status::Ok);
        let p0 = flush_packets(&mut world, peer1);
        assert_eq!(p0.len(), 1);
        assert_eq!(p0[0].len(), 40);
        assert_eq!(&p0[0][..8], &[0x5A, 0x04, 0, 0, 0, 0, 0, 0]);
        assert!(p0[0][8..24].starts_with(b"Nobody\0"));

        // 2. Check loot permissions, mute and squelch. Beta squelches Alpha with action 3, setting
        // flag 4 and updating both rosters.
        world.apply(peer2, &[0x5D, 3, 1, 1, 0, 0, 0]);
        let p0 = flush_packets(&mut world, peer1);
        let p1 = flush_packets(&mut world, peer2);
        assert!(p0.iter().any(|p| p == &[0x8C, 2, 0, 0, 0, 1, 0, 0, 0, 4, 0]), "p0: {p0:02x?}");
        assert!(p1.iter().any(|p| p[0] == 0x75 && p[1..5] == 1u32.to_le_bytes() && p[9..11] == 4u16.to_le_bytes()), "p1: {p1:02x?}");

        // Only Alpha sees the public chat echo.
        assert_eq!(world.chat_message(0, &chat_packet(1, 0, b"blocked", b"")), Status::Ok);
        assert_eq!(flush_packets(&mut world, peer1).len(), 1);
        assert!(flush_packets(&mut world, peer2).is_empty());

        // Squelched whisper: Alpha receives 0x5A type 0x0D, Beta receives nothing.
        assert_eq!(world.chat_message(0, &chat_packet(2, 0, b"psst", b"Beta")), Status::Ok);
        let p0 = flush_packets(&mut world, peer1);
        assert!(flush_packets(&mut world, peer2).is_empty());
        assert_eq!(p0.len(), 1);
        assert_eq!(p0[0][0], 0x5A);
        assert_eq!(p0[0][1], 0x0D);

        // Only Alpha sees the overhead text (0x26 type 5).
        let mut over = vec![0x14, 0, 0];
        over.extend_from_slice(b"overhead\0\0\0");
        world.apply(peer1, &over);
        world.frame(frame, BTreeMap::new()).unwrap();
        frame += 1;
        let p0 = flush_packets(&mut world, peer1);
        let p1 = flush_packets(&mut world, peer2);
        assert!(p0.iter().any(|p| p[0] == 0x26 && p[1] == 5));
        assert!(!p1.iter().any(|p| p[0] == 0x26 && p[1] == 5));

        // Beta unsquelches Alpha -> chat restored.
        world.apply(peer2, &[0x5D, 3, 0, 1, 0, 0, 0]);
        let _ = flush_packets(&mut world, peer1);
        let _ = flush_packets(&mut world, peer2);
        assert_eq!(world.chat_message(0, &chat_packet(1, 0, b"restored", b"")), Status::Ok);
        assert_eq!(flush_packets(&mut world, peer1).len(), 1);
        assert_eq!(flush_packets(&mut world, peer2).len(), 1);

        // Alpha mutes Beta (0x5D action 2, state 1, target 2): Beta cannot hear Alpha's chat.
        world.apply(peer1, &[0x5D, 2, 1, 2, 0, 0, 0]);
        let _ = flush_packets(&mut world, peer1);
        let _ = flush_packets(&mut world, peer2);
        assert_eq!(world.chat_message(0, &chat_packet(1, 0, b"muted", b"")), Status::Ok);
        assert_eq!(flush_packets(&mut world, peer1).len(), 1);
        assert!(flush_packets(&mut world, peer2).is_empty());
        world.apply(peer1, &[0x5D, 2, 0, 2, 0, 0, 0]);
        let _ = flush_packets(&mut world, peer1);
        let _ = flush_packets(&mut world, peer2);

        // Hardcore corpse loot permission (0x5D action 1): Amazon (female -> code 2 grant / 0xB revoke),
        // Paladin (male -> code 1 grant / 0xA revoke).
        world.apply(peer1, &[0x5D, 1, 1, 2, 0, 0, 0]);
        let p1 = flush_packets(&mut world, peer2);
        let _ = flush_packets(&mut world, peer1);
        assert!(p1.iter().any(|p| p == &[0x8C, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0]), "p1: {p1:02x?}");
        assert!(p1.iter().any(|p| p[0] == 0x5A && p[1] == 7 && p[2] == 4 && p[7] == 2), "p1: {p1:02x?}");
        world.apply(peer2, &[0x5D, 1, 1, 1, 0, 0, 0]);
        let p0 = flush_packets(&mut world, peer1);
        let _ = flush_packets(&mut world, peer2);
        assert!(p0.iter().any(|p| p[0] == 0x5A && p[1] == 7 && p[2] == 4 && p[7] == 1), "p0: {p0:02x?}");

        // 3. Check collision-driven changes between object modes 2 and 5.
        assert_eq!(world.activate_object(0, &[0x3D, 1, 0]), Status::BadParams);
        assert_eq!(world.activate_object(0, &[0x3D, 0xFE, 0xFF, 0, 0]), Status::BadTarget);
        let alpha_pos = world.slots[0].as_ref().unwrap().walker.path.subtile().map(i32::from);
        let (obj_guid, obj_pos, obj_size, global_room) = world
            .act_slot(0)
            .world
            .objects
            .iter()
            .find(|o| coords_in_range(alpha_pos, o.position, 10))
            .map(|o| (o.guid, o.position, o.shape.size, world.act_slot(0).world.global_room(o.room)))
            .expect("town object within 10 subtiles of Alpha");
        world.act_slot_mut(0).world.object_mut(obj_guid).unwrap().mode = 2;
        let [sx, sy] = obj_size.map(|v| v.max(1) as u32);
        world.area.map_mut().add_vector(Some(global_room), obj_pos[0], obj_pos[1], sx, sy, 0x0080);
        let mut pkt = vec![0x3D];
        pkt.extend_from_slice(&obj_guid.to_le_bytes());
        assert_eq!(world.activate_object(0, &pkt), Status::Ok);
        assert_eq!(world.act_slot(0).world.object(obj_guid).unwrap().mode, 5);
        world.area.map_mut().remove_vector(Some(global_room), obj_pos[0], obj_pos[1], sx, sy, 0x0080);
        assert_eq!(world.activate_object(0, &pkt), Status::Ok);
        assert_eq!(world.act_slot(0).world.object(obj_guid).unwrap().mode, 2);

        // 4. Check stone order and tomb hints (0x50 types 4 and 0x0D).
        assert_eq!(world.quest_item_pickup(0, &[0x3E, 1]), Status::BadParams);
        assert_eq!(world.quest_item_pickup(0, &[0x3E, 0xEE, 0xEE, 0, 0]), Status::BadTarget);
        let (bkd_guid, trs_guid) = {
            let loot = world.area.st.loot.as_mut().unwrap();
            let tables = std::sync::Arc::clone(&loot.data);
            let bkd_class = tables.tables.class_from_code(CODE_INIFUSS_TRANSLATED).expect("bkd ");
            // The item table lacks a Horadric Tomb Scroll row. Assign its code to a scroll to
            // exercise the tomb hint.
            let trs_class = tables
                .tables
                .class_from_code(CODE_HORADRIC_TOMB_SCROLL)
                .unwrap_or(bkd_class);
            let mut add = |class_id: i32, code: u32, x: i32| {
                let (guid, seed, item_seed) = loot.create_item_unit();
                let row = tables.tables.item(class_id).unwrap();
                let item = Item {
                    guid,
                    class_id,
                    code,
                    item_type: row.item_type(),
                    quality: quality::NORMAL,
                    file_index: 0,
                    item_level: 1,
                    version: ITEM_FORMAT_EXPANSION,
                    flags: item_flag::IDENTIFIED | item_flag::SERVER,
                    mode: item_mode::CONTAINER,
                    page: PAGE_INVENTORY,
                    previous_page: 0,
                    body_loc: 0,
                    pos: (x, 0),
                    seed,
                    item_seed,
                    init_seed: 1,
                    mod_seed: 1,
                    stats: Default::default(),
                    variant: 0,
                    prefixes: [0; 3],
                    suffixes: [0; 3],
                    rare_prefix: 0,
                    rare_suffix: 0,
                    auto_magic: 0,
                    mods: Vec::new(),
                    action_stamp: 0,
                    unported: Vec::new(),
                    socketed: Vec::new(),
                    native: None,
                    named: Default::default(),
                };
                loot.inventory(0).items.push(item);
                guid
            };
            (add(bkd_class, CODE_INIFUSS_TRANSLATED, 0), add(trs_class, CODE_HORADRIC_TOMB_SCROLL, 2))
        };
        if let Some(q) = world.area.quests_mut() {
            q.staff_tomb_level = Some(0x45); // Tal Rasha's Tomb 4 -> slot 3
        }
        let mut p_bkd = vec![0x3E];
        p_bkd.extend_from_slice(&bkd_guid.to_le_bytes());
        assert_eq!(world.quest_item_pickup(0, &p_bkd), Status::Ok);
        let out_bkd = flush_packets(&mut world, peer1);
        assert!(out_bkd.iter().any(|p| p.len() == 15 && p[0] == 0x50 && p[1] == 4 && p[2] == 0));

        let mut p_trs = vec![0x3E];
        p_trs.extend_from_slice(&trs_guid.to_le_bytes());
        assert_eq!(world.quest_item_pickup(0, &p_trs), Status::Ok);
        let out_trs = flush_packets(&mut world, peer1);
        assert!(out_trs.iter().any(|p| p.len() == 15 && p[0] == 0x50 && p[1] == 0x0D && p[2] == 0 && p[3] == 3));

        // 5. Verify hireling command validation, AI command 0x0C and sound 15.
        assert_eq!(world.npc_interact_merc(0, &[0x46, 0, 0]), Status::BadParams);
        let mut bad_type = vec![0x46];
        bad_type.extend_from_slice(&1u32.to_le_bytes());
        bad_type.extend_from_slice(&2u32.to_le_bytes());
        bad_type.extend_from_slice(&6u32.to_le_bytes());
        assert_eq!(world.npc_interact_merc(0, &bad_type), Status::BadData);
        let player_unit_id = world.area.st.units.iter().position(|u| u.client == Some(0)).unwrap() as UnitId;
        let merc_guid = world
            .area
            .st
            .combat
            .summon
            .pets
            .get(&player_unit_id)
            .and_then(|lists| lists.get(PETTYPE_HIREABLE as usize))
            .and_then(|l| l.pets.first().copied())
            .expect("Alpha has a hired merc");
        let mut pkt46 = vec![0x46];
        pkt46.extend_from_slice(&merc_guid.to_le_bytes());
        pkt46.extend_from_slice(&2u32.to_le_bytes()); // target Beta
        pkt46.extend_from_slice(&0u32.to_le_bytes()); // Player target.
        assert_eq!(world.npc_interact_merc(0, &pkt46), Status::Ok);
        let out46 = flush_packets(&mut world, peer1);
        assert!(out46.iter().any(|p| p[0] == 0x2C && p[1] == UNIT_MONSTER as u8 && p[2..6] == merc_guid.to_le_bytes() && p[6..8] == SOUND_MERC_COMMAND.to_le_bytes()));

        // 6. Check forced updates for self, other players, monsters, objects and invalid targets.
        assert_eq!(world.force_unit_update(0, &[0x4B, 0, 0]), Status::BadParams);
        let mut bad4b = vec![0x4B];
        bad4b.extend_from_slice(&6u32.to_le_bytes());
        bad4b.extend_from_slice(&1u32.to_le_bytes());
        assert_eq!(world.force_unit_update(0, &bad4b), Status::BadData);
        let mut other_plr = vec![0x4B];
        other_plr.extend_from_slice(&0u32.to_le_bytes());
        other_plr.extend_from_slice(&2u32.to_le_bytes());
        assert_eq!(world.force_unit_update(0, &other_plr), Status::BadParams);
        let mut self_plr = vec![0x4B];
        self_plr.extend_from_slice(&0u32.to_le_bytes());
        self_plr.extend_from_slice(&1u32.to_le_bytes());
        assert_eq!(world.force_unit_update(0, &self_plr), Status::Ok);
        let p0 = flush_packets(&mut world, peer1);
        let p1 = flush_packets(&mut world, peer2);
        assert!(p0.iter().any(|p| p.len() == 11 && p[0] == 0x15 && p[1] == 0 && p[2..6] == 1u32.to_le_bytes() && p[10] == 1));
        assert!(p1.iter().any(|p| p.len() == 11 && p[0] == 0x15 && p[1] == 0 && p[2..6] == 1u32.to_le_bytes() && p[10] == 1));
        let near_mon = world
            .area
            .st
            .units
            .iter()
            .find(|u| u.kind == UNIT_MONSTER && u.room.is_some_and(|r| world.in_neighbored_rooms(0, r)))
            .map(|u| u.guid)
            .expect("nearby monster");
        let mut mon4b = vec![0x4B];
        mon4b.extend_from_slice(&1u32.to_le_bytes());
        mon4b.extend_from_slice(&near_mon.to_le_bytes());
        assert_eq!(world.force_unit_update(0, &mon4b), Status::Ok);
        let p0 = flush_packets(&mut world, peer1);
        assert!(p0.iter().any(|p| p.len() == 11 && p[0] == 0x15 && p[1] == 1 && p[2..6] == near_mon.to_le_bytes() && p[10] == 1));

        // 7. Check cancellation, ineligible items and a valid transformation.
        assert_eq!(world.transmogrify_item(0, &[0x4C, 1]), Status::BadParams);
        assert_eq!(world.transmogrify_item(0, &[0x4C, 0xDD, 0xDD, 0, 0]), Status::BadTarget);
        assert_eq!(world.transmogrify_item(0, &[0x4C, 0xFF, 0xFF, 0xFF, 0xFF]), Status::Ok);
        assert_eq!(flush_packets(&mut world, peer1), vec![clear_transmogrify_icon_packet().to_vec()]);
        let mut p4c_non = vec![0x4C];
        p4c_non.extend_from_slice(&bkd_guid.to_le_bytes());
        assert_eq!(world.transmogrify_item(0, &p4c_non), Status::Ok);
        assert_eq!(flush_packets(&mut world, peer1), vec![clear_transmogrify_icon_packet().to_vec()]);

        // Find an eligible item in the table.
        let tmog_row = {
            let loot = world.area.st.loot.as_ref().unwrap();
            (0..5000).find_map(|cid| {
                let row = loot.data.tables.item(cid)?;
                if row.0.len() <= ITEMS_TXT_TMOG_MAX || row.0[ITEMS_TXT_TRANSMOGRIFY] == 0 {
                    return None;
                }
                let tcode = u32::from_le_bytes(row.0[ITEMS_TXT_TMOG_TYPE..ITEMS_TXT_TMOG_TYPE + 4].try_into().ok()?);
                let target_cid = loot.data.tables.class_from_code(tcode)?;
                Some((cid, row.code(), target_cid, tcode))
            })
        };
        if let Some((src_cid, src_code, dst_cid, dst_code)) = tmog_row {
            use d2_gs::item_commands::StoragePage;
            use d2_items::items::{InvPage, ItemAction, ItemLocation, decode_item_packet};

            let src_guid = {
                let loot = world.area.st.loot.as_mut().unwrap();
                let (guid, seed, item_seed) = loot.create_item_unit();
                let item_type = loot.data.tables.item(src_cid).unwrap().item_type();
                loot.inventory(0).items.push(Item {
                    guid,
                    class_id: src_cid,
                    code: src_code,
                    item_type,
                    quality: quality::NORMAL,
                    file_index: 0,
                    item_level: 10,
                    version: ITEM_FORMAT_EXPANSION,
                    flags: item_flag::IDENTIFIED | item_flag::SERVER,
                    mode: item_mode::CONTAINER,
                    page: PAGE_INVENTORY,
                    previous_page: StoragePage::Stash as u8,
                    body_loc: 0,
                    pos: (4, 0),
                    seed,
                    item_seed,
                    init_seed: 1,
                    mod_seed: 1,
                    stats: Default::default(),
                    variant: 0,
                    prefixes: [0; 3],
                    suffixes: [0; 3],
                    rare_prefix: 0,
                    rare_suffix: 0,
                    auto_magic: 0,
                    mods: Vec::new(),
                    action_stamp: 0,
                    unported: Vec::new(),
                    socketed: Vec::new(),
                    native: None,
                    named: Default::default(),
                });
                guid
            };
            let mut p4c = vec![0x4C];
            p4c.extend_from_slice(&src_guid.to_le_bytes());
            assert_eq!(world.transmogrify_item(0, &p4c), Status::Ok);
            let out4c = flush_packets(&mut world, peer1);
            assert!(out4c.iter().any(|p| p[0] == 0x2C && p[1] == 0 && p[6..8] == SOUND_TRANSMOGRIFY.to_le_bytes()));
            assert!(out4c.iter().any(|p| p == &clear_transmogrify_icon_packet()));
            let inv = &world.area.st.loot.as_ref().unwrap().inventories[0];
            let packet = inv.direct.last().expect("transmogrification removal");
            let (removed, _) = decode_item_packet(packet).unwrap().unwrap();
            assert_eq!((removed.action, removed.item_id), (ItemAction::RemoveFromContainer, src_guid));
            assert_ne!(removed.item.flags.unwrap().0 & item_flag::REMOVED, 0);
            assert!(matches!(removed.item.location, Some(ItemLocation::Stored { x: 4, y: 0, page: Some(InvPage::Stash), .. })));
            assert!(!inv.items.iter().any(|it| it.guid == src_guid), "source item consumed");
            assert!(
                inv.items.iter().any(|it| it.class_id == dst_cid && it.code == dst_code),
                "transmogrified replacement created in inventory"
            );
        }

        // 8. Verify the Hardcore death flag (0x08), resurrection refusal and corpse loot
        // permissions.
        let alpha_unit = world.area.st.units.iter().position(|u| u.client == Some(0)).unwrap() as UnitId;
        world.area.player_death(alpha_unit);
        world.frame(frame, BTreeMap::new()).unwrap();
        let _ = frame;
        assert!(world.save_state(peer1).died, "Hardcore death must set STATUS_DEAD (0x08) on LiveSave");
        let _ = flush_packets(&mut world, peer1);
        let _ = flush_packets(&mut world, peer2);
        // Reject a malformed resurrection request. A valid request from dead Hardcore player Alpha
        // triggers a disconnect with the leave event and suppresses further commands.
        world.apply(peer1, &[0x41, 0]);
        assert!(world.take_disconnect_requests().is_empty(), "a badly sized 0x41 disconnects no one");
        world.apply(peer1, &[0x41]);
        world.apply(peer1, &[0x41]);
        assert_eq!(world.area.player_mode_mut(0).copied(), Some(super::super::pmode::DEAD));
        assert_eq!(world.take_disconnect_requests(), [(peer1, 3)], "the dead hardcore client's 0x41");
        assert!(world.take_disconnect_requests().is_empty());
        // Alpha's earlier permission lets Beta collect the corpse with 0x16.
        let corpse_guid = world
            .area
            .st
            .combat
            .corpses
            .iter()
            .find(|c| c.owner == alpha_unit)
            .map(|c| c.guid)
            .expect("Alpha corpse exists");
        let mut pick = vec![0x16];
        pick.extend_from_slice(&0u32.to_le_bytes()); // Player target.
        pick.extend_from_slice(&corpse_guid.to_le_bytes());
        pick.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer2, &pick);
        let p2_after = flush_packets(&mut world, peer2);
        assert!(
            p2_after.iter().any(|p| p.len() == 10 && p[0] == 0x8E && p[1] == 0 && p[6..10] == corpse_guid.to_le_bytes()),
            "permitted Hardcore teammate must loot fallen teammate's corpse (0x8E unassign): {p2_after:02x?}"
        );
    }
}
