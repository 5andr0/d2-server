//! The `debug` command of `serve-control --debug-commands`: its operation, read from the
//! command object, and its result, written as the fields of a `debug` event.
//!
//! Operations (`name` is a character in the game, compared without case):
//!
//! * `spawn-monster` `class` [`dx` `dy`] [`dead`]: a monster of MonStats row `class` next to the
//!   player, at its position moved by `dx`, `dy` (default 0 0) or the nearest free spot; when
//!   `dead` is true, spawns the monster already in `mode::DEAD` (12) as a corpse;
//! * `spawn-corpse` [`class`] [`dx` `dy` | `x` `y`] [`count`]: `count` (1 to 64, default 1) dead
//!   monster corpses (`mode::DEAD` = 12) of MonStats row `class` (default 5, `zombie1`) at `(x, y)`
//!   or the player's position moved by `dx`, `dy`;
//! * `spawn-item` `code` [`quality` [`level`]]: an item of the 1 to 4 character `code` on the
//!   ground next to the player; `quality` is `low`, `normal` (the default), `superior`,
//!   `magic`, `set`, `rare`, `unique`, `crafted` or its number 1 to 8; `level` 0 (the default)
//!   takes the monster level of the player's area;
//! * `warp` `level`: the player goes to the level with this `Levels.txt` id;
//! * `player`: the player's unit;
//! * `monster` `guid`: a monster by unit id.

use serde_json::{Map, Value};

use crate::character::live_world::{DebugCommand, DebugReply, DebugValue};

const QUALITY_NAMES: [&str; 8] = [
    "low", "normal", "superior", "magic", "set", "rare", "unique", "crafted",
];
const NORMAL_QUALITY: u8 = 2;
const CODE_BYTES: usize = 4;
/// Default corpse class (`zombie1` in MonStats.txt): corpse-selectable, soft, non-zero velocity.
const DEFAULT_CORPSE_CLASS: i32 = 5;
const MAX_CORPSE_SPAWN_COUNT: u32 = 64;

/// The player name and the operation of a `debug` command.
pub(crate) fn parse(command: &Map<String, Value>) -> Result<(String, DebugCommand), String> {
    let op = command
        .get("op")
        .and_then(Value::as_str)
        .ok_or("debug requires op")?;
    let name = command
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or("debug requires name: a character in the game")?;
    let whole = |key: &str, default: Option<i32>| -> Result<i32, String> {
        match command.get(key) {
            None | Some(Value::Null) => default.ok_or_else(|| format!("{op} requires {key}")),
            Some(value) => value
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(|| format!("{key} is a whole number")),
        }
    };
    let at_least_zero = |key: &str, default: Option<i32>| {
        whole(key, default).and_then(|value| {
            if value < 0 {
                Err(format!("{key} is 0 or more"))
            } else {
                Ok(value)
            }
        })
    };
    let optional_bool = |key: &str| -> Result<bool, String> {
        match command.get(key) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(flag)) => Ok(*flag),
            Some(_) => Err(format!("{key} is a boolean")),
        }
    };
    let operation = match op {
        "spawn-monster" => DebugCommand::SpawnMonster {
            class: at_least_zero("class", None)?,
            offset: [whole("dx", Some(0))?, whole("dy", Some(0))?],
            dead: optional_bool("dead")?,
        },
        "spawn-corpse" => {
            let class = at_least_zero("class", Some(DEFAULT_CORPSE_CLASS))?;
            let offset = [whole("dx", Some(0))?, whole("dy", Some(0))?];
            let position = match (command.get("x"), command.get("y")) {
                (None | Some(Value::Null), None | Some(Value::Null)) => None,
                (Some(_), Some(_)) => Some([whole("x", None)?, whole("y", None)?]),
                _ => return Err("spawn-corpse requires both x and y when giving coordinates".into()),
            };
            let count_raw = whole("count", Some(1))?;
            if !(1..=MAX_CORPSE_SPAWN_COUNT as i32).contains(&count_raw) {
                return Err(format!("count is 1 to {MAX_CORPSE_SPAWN_COUNT}"));
            }
            DebugCommand::SpawnCorpse {
                class,
                offset,
                position,
                count: count_raw as u32,
            }
        }
        "spawn-item" => DebugCommand::SpawnItem {
            code: item_code(command.get("code"))?,
            quality: quality(command.get("quality"))?,
            level: at_least_zero("level", Some(0))?,
        },
        "warp" => DebugCommand::Warp {
            level: at_least_zero("level", None)?,
        },
        "player" => DebugCommand::Player,
        "monster" => DebugCommand::Monster {
            guid: command
                .get("guid")
                .and_then(Value::as_u64)
                .and_then(|guid| u32::try_from(guid).ok())
                .ok_or("monster requires guid: a unit id")?,
        },
        other => return Err(format!("unknown debug op {other:?}")),
    };
    Ok((name.to_owned(), operation))
}

fn item_code(code: Option<&Value>) -> Result<[u8; CODE_BYTES], String> {
    let text = code
        .and_then(Value::as_str)
        .filter(|text| {
            (1..=CODE_BYTES).contains(&text.len())
                && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .ok_or("spawn-item requires code: 1 to 4 letters or digits")?;
    let mut code = [b' '; CODE_BYTES];
    code[..text.len()].copy_from_slice(text.as_bytes());
    Ok(code)
}

/// `ItemQuality` by name or number.
fn quality(quality: Option<&Value>) -> Result<u8, String> {
    let fault = || "quality is low, normal, superior, magic, set, rare, unique, crafted or 1 to 8";
    match quality {
        None | Some(Value::Null) => Ok(NORMAL_QUALITY),
        Some(Value::String(name)) => QUALITY_NAMES
            .iter()
            .position(|known| known.eq_ignore_ascii_case(name))
            .map(|index| index as u8 + 1)
            .ok_or_else(|| fault().to_owned()),
        Some(value) => value
            .as_u64()
            .filter(|value| (1..=QUALITY_NAMES.len() as u64).contains(value))
            .map(|value| value as u8)
            .ok_or_else(|| fault().to_owned()),
    }
}

/// The fields a `debug` event carries for a command's result.
pub(crate) fn fields(reply: DebugReply) -> Map<String, Value> {
    reply
        .into_iter()
        .map(|(key, value)| {
            let value = match value {
                DebugValue::Number(number) => Value::from(number),
                DebugValue::Text(text) => Value::from(text),
                DebugValue::Numbers(numbers) => Value::from(numbers),
            };
            (key.to_owned(), value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(line: &str) -> Result<(String, DebugCommand), String> {
        match serde_json::from_str::<Value>(line).unwrap() {
            Value::Object(command) => parse(&command),
            _ => unreachable!(),
        }
    }

    #[test]
    fn debug_commands_parse_their_operations() {
        let alpha = |command| Ok(("Alpha".to_owned(), command));
        assert_eq!(
            op(r#"{"cmd":"debug","op":"spawn-monster","name":"Alpha","class":392,"dx":2,"dy":-1}"#),
            alpha(DebugCommand::SpawnMonster {
                class: 392,
                offset: [2, -1],
                dead: false,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-monster","name":"Alpha","class":271,"dy":null,"dead":true}"#),
            alpha(DebugCommand::SpawnMonster {
                class: 271,
                offset: [0, 0],
                dead: true,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-corpse","name":"Alpha"}"#),
            alpha(DebugCommand::SpawnCorpse {
                class: DEFAULT_CORPSE_CLASS,
                offset: [0, 0],
                position: None,
                count: 1,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-corpse","name":"Alpha","class":19,"dx":2,"dy":-3,"count":6}"#),
            alpha(DebugCommand::SpawnCorpse {
                class: 19,
                offset: [2, -3],
                position: None,
                count: 6,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-corpse","name":"Alpha","class":5,"x":5100,"y":5200,"count":3}"#),
            alpha(DebugCommand::SpawnCorpse {
                class: 5,
                offset: [0, 0],
                position: Some([5100, 5200]),
                count: 3,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-item","name":"Alpha","code":"hax","quality":"Unique","level":12}"#),
            alpha(DebugCommand::SpawnItem {
                code: *b"hax ",
                quality: 7,
                level: 12
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-item","name":"Alpha","code":"gld","quality":4}"#),
            alpha(DebugCommand::SpawnItem {
                code: *b"gld ",
                quality: 4,
                level: 0
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-item","name":"Alpha","code":"hp1"}"#),
            alpha(DebugCommand::SpawnItem {
                code: *b"hp1 ",
                quality: NORMAL_QUALITY,
                level: 0
            })
        );
        assert_eq!(
            op(r#"{"op":"warp","name":"Alpha","level":20}"#),
            alpha(DebugCommand::Warp { level: 20 })
        );
        assert_eq!(
            op(r#"{"op":"player","name":"Alpha","extra":1}"#),
            alpha(DebugCommand::Player)
        );
        assert_eq!(
            op(r#"{"op":"monster","name":"Alpha","guid":7}"#),
            alpha(DebugCommand::Monster { guid: 7 })
        );
        for bad in [
            r#"{"name":"Alpha"}"#,
            r#"{"op":"player"}"#,
            r#"{"op":"player","name":""}"#,
            r#"{"op":"player","name":7}"#,
            r#"{"op":"fly","name":"Alpha"}"#,
            r#"{"op":"warp","name":"Alpha"}"#,
            r#"{"op":"warp","name":"Alpha","level":"x"}"#,
            r#"{"op":"warp","name":"Alpha","level":-1}"#,
            r#"{"op":"warp","name":"Alpha","level":4294967296}"#,
            r#"{"op":"spawn-monster","name":"Alpha"}"#,
            r#"{"op":"spawn-monster","name":"Alpha","class":1,"dx":1.5}"#,
            r#"{"op":"spawn-monster","name":"Alpha","class":1,"dead":"yes"}"#,
            r#"{"op":"spawn-corpse","name":"Alpha","class":-1}"#,
            r#"{"op":"spawn-corpse","name":"Alpha","count":0}"#,
            r#"{"op":"spawn-corpse","name":"Alpha","count":65}"#,
            r#"{"op":"spawn-corpse","name":"Alpha","x":5000}"#,
            r#"{"op":"spawn-corpse","name":"Alpha","y":5000}"#,
            r#"{"op":"spawn-item","name":"Alpha"}"#,
            r#"{"op":"spawn-item","name":"Alpha","code":"toolong"}"#,
            r#"{"op":"spawn-item","name":"Alpha","code":"h p"}"#,
            r#"{"op":"spawn-item","name":"Alpha","code":"hax","quality":9}"#,
            r#"{"op":"spawn-item","name":"Alpha","code":"hax","quality":"shiny"}"#,
            r#"{"op":"monster","name":"Alpha"}"#,
            r#"{"op":"monster","name":"Alpha","guid":-1}"#,
        ] {
            assert!(op(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn results_become_event_fields() {
        let fields = fields(vec![
            ("guid", DebugValue::Number(5)),
            ("code", DebugValue::Text("hp1".into())),
            ("x", DebugValue::Number(-10)),
            ("guids", DebugValue::Numbers(vec![5, 6])),
        ]);
        assert_eq!(
            Value::Object(fields),
            serde_json::json!({"guid": 5, "code": "hp1", "x": -10, "guids": [5, 6]})
        );
    }
}
