//! Debug commands use the same monster spawns, nearby item drops and level transitions as quests.
//! Each command targets a player and returns named values for inspection.

use crate::{
    monster::{
        ai::{UNIT_MONSTER, UNIT_PLAYER},
        live::stat,
    },
    multi_peer::Peer,
    quest::{Seeds, Spawn, UnitRef, unit},
    world::object_effects::QuestWorldSeeds,
};

use super::LiveWorld;

/// One debug command for one player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugCommand {
    /// A monster of MonStats row `class` at the player's position moved by `offset`.
    /// When `dead` is true, places the monster already in `mode::DEAD` (12) as a corpse.
    SpawnMonster {
        class: i32,
        offset: [i32; 2],
        dead: bool,
    },
    /// One or more dead monster corpses (`mode::DEAD` = 12) of MonStats row `class` at either
    /// explicit `position` or the player's position moved by `offset`.
    SpawnCorpse {
        class: i32,
        offset: [i32; 2],
        position: Option<[i32; 2]>,
        count: u32,
    },
    /// An item of `code` and `quality` (`ItemQuality`, at least normal) on the ground next to
    /// the player; `level` 0 takes the monster level of the player's area.
    SpawnItem {
        code: [u8; 4],
        quality: u8,
        level: i32,
    },
    /// Move the player to `level`.
    Warp { level: i32 },
    /// The player's own unit.
    Player,
    /// A monster by its unit id.
    Monster { guid: u32 },
}

/// A value of a command's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugValue {
    Number(i64),
    Text(String),
    Numbers(Vec<i64>),
}

/// A command's result: named values in a fixed order.
pub type DebugReply = Vec<(&'static str, DebugValue)>;

fn number(value: impl Into<i64>) -> DebugValue {
    DebugValue::Number(value.into())
}

impl LiveWorld {
    /// Runs `command` for `peer`'s player. An error says why nothing happened.
    pub fn debug_command(
        &mut self,
        peer: Peer,
        command: &DebugCommand,
    ) -> Result<DebugReply, String> {
        let index = self.index(peer).ok_or("the player is not in the game")?;
        match *command {
            DebugCommand::SpawnMonster {
                class,
                offset,
                dead,
            } => {
                if dead {
                    self.debug_spawn_corpse(index, class, offset, None, 1)
                } else {
                    self.debug_spawn_monster(index, class, offset)
                }
            }
            DebugCommand::SpawnCorpse {
                class,
                offset,
                position,
                count,
            } => self.debug_spawn_corpse(index, class, offset, position, count),
            DebugCommand::SpawnItem {
                code,
                quality,
                level,
            } => self.debug_spawn_item(index, code, quality, level),
            DebugCommand::Warp { level } => {
                self.host_init_level(index, level, 0)
                    .map_err(|error| error.to_string())?;
                self.debug_player(index)
            }
            DebugCommand::Player => self.debug_player(index),
            DebugCommand::Monster { guid } => self.debug_monster(guid),
        }
    }

    /// The player's unit id, its position and its global room, as its walk holds them.
    fn debug_player_unit(&self, index: usize) -> Result<(u32, (i32, i32), u32), String> {
        let slot = self
            .slots
            .get(index)
            .and_then(Option::as_ref)
            .ok_or("the player has no unit")?;
        let room = slot.walker.path.room.ok_or("the player is in no room")?;
        let [x, y] = slot.walker.path.subtile();
        Ok((
            self.game.clients[index].guid,
            (i32::from(x), i32::from(y)),
            room as u32,
        ))
    }

    fn debug_spawn_monster(
        &mut self,
        index: usize,
        class: i32,
        offset: [i32; 2],
    ) -> Result<DebugReply, String> {
        if !self.area.has_monstats_row(class) {
            return Err(format!("no monster class {class}"));
        }
        let (_, (x, y), room) = self.debug_player_unit(index)?;
        let guid = self
            .spawn_quest_monster(class, Some(room), x + offset[0], y + offset[1])
            .ok_or_else(|| format!("no monster of class {class} was placed"))?;
        self.debug_monster(guid)
    }

    fn debug_spawn_corpse(
        &mut self,
        index: usize,
        class: i32,
        offset: [i32; 2],
        position: Option<[i32; 2]>,
        count: u32,
    ) -> Result<DebugReply, String> {
        if !self.area.has_monstats_row(class) {
            return Err(format!("no monster class {class}"));
        }
        let (_, (px, py), player_room) = self.debug_player_unit(index)?;
        let (base_x, base_y, target_room) = match position {
            Some([ax, ay]) => (
                ax,
                ay,
                self.area
                    .st
                    .map
                    .room_at(ax, ay)
                    .map(|r| r as u32)
                    .unwrap_or(player_room),
            ),
            None => (px + offset[0], py + offset[1], player_room),
        };
        let count = count.clamp(1, 64);
        let mut guids = Vec::with_capacity(count as usize);
        let mut first_selectable = false;
        for i in 0..count {
            let (sx, sy) = corpse_scatter_offset(i);
            let tx = base_x + sx;
            let ty = base_y + sy;
            let Some(guid) = self.spawn_quest_monster(class, Some(target_room), tx, ty) else {
                continue;
            };
            if let Some(selectable) = self.area.make_dead_corpse(guid) {
                if guids.is_empty() {
                    first_selectable = selectable;
                }
                guids.push(guid);
            }
        }
        let Some(&first) = guids.first() else {
            return Err(format!("no corpse of class {class} was placed"));
        };
        let mut reply = self.debug_monster(first)?;
        reply.push(("corpse_selectable", number(i64::from(first_selectable))));
        reply.push(("count", number(guids.len() as i64)));
        reply.push((
            "guids",
            DebugValue::Numbers(guids.into_iter().map(i64::from).collect()),
        ));
        Ok(reply)
    }

    fn debug_spawn_item(
        &mut self,
        index: usize,
        code: [u8; 4],
        quality: u8,
        level: i32,
    ) -> Result<DebugReply, String> {
        let (guid, _, room) = self.debug_player_unit(index)?;
        let act = self
            .act_of_global_room(room as usize)
            .ok_or("the player's room is in no act")?;
        let slot = self.acts[usize::from(act)]
            .as_mut()
            .ok_or("the player's act is not loaded")?;
        let at = UnitRef {
            unit_type: unit::PLAYER,
            guid,
        };
        let spawn = Spawn::ItemDrop {
            at,
            code: u32::from_le_bytes(code),
            level,
            quality,
        };
        let item = QuestWorldSeeds::new(&mut slot.world, &mut self.area, &mut self.game)
            .spawn(&spawn)
            .ok_or_else(|| format!("no item {:?} was created", String::from_utf8_lossy(&code)))?;
        Ok(vec![
            ("guid", number(item.guid)),
            (
                "code",
                DebugValue::Text(String::from_utf8_lossy(&code).trim_end().to_owned()),
            ),
            ("x", number(item.x)),
            ("y", number(item.y)),
        ])
    }

    fn debug_player(&self, index: usize) -> Result<DebugReply, String> {
        let (guid, (x, y), room) = self.debug_player_unit(index)?;
        let player = self
            .area
            .st
            .units
            .iter()
            .find(|unit| unit.kind == UNIT_PLAYER && unit.guid == guid);
        let life = player.map_or(0, |unit| unit.stat(stat::HITPOINTS));
        let max_life = player.map_or(0, |unit| unit.stat(stat::MAXHP));
        Ok(vec![
            ("guid", number(guid)),
            ("act", number(self.client_act(index))),
            ("level", number(self.room_level(room as usize).unwrap_or(0))),
            ("x", number(x)),
            ("y", number(y)),
            ("life", number(life)),
            ("max_life", number(max_life)),
        ])
    }

    fn debug_monster(&self, guid: u32) -> Result<DebugReply, String> {
        let monster = self
            .area
            .st
            .units
            .iter()
            .find(|unit| unit.kind == UNIT_MONSTER && unit.guid == guid)
            .ok_or_else(|| format!("no monster {guid}"))?;
        Ok(vec![
            ("guid", number(guid)),
            ("class", number(monster.class_id)),
            ("mode", number(monster.mode)),
            ("x", number(monster.pos.0)),
            ("y", number(monster.pos.1)),
            ("level", number(monster.stat(stat::LEVEL))),
            ("life", number(monster.stat(stat::HITPOINTS))),
            ("max_life", number(monster.stat(stat::MAXHP))),
        ])
    }
}

/// Deterministic ring scatter offsets (in subtiles) for multi-corpse spawns (`count > 1`).
fn corpse_scatter_offset(index: u32) -> (i32, i32) {
    if index == 0 {
        return (0, 0);
    }
    let ring = ((index - 1) / 8 + 1) as i32;
    let step = (index - 1) % 8;
    let r = ring * 2;
    match step {
        0 => (r, 0),
        1 => (-r, 0),
        2 => (0, r),
        3 => (0, -r),
        4 => (r, r),
        5 => (-r, r),
        6 => (r, -r),
        _ => (-r, -r),
    }
}
