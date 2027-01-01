//! World operations for the mod channel and in-process session tests.
use super::{DebugCommand, DebugReply, DebugValue, LiveWorld};
use crate::multi_peer::Peer;
use serde_json::{Map, Value, json};

const QUALITY_NAMES: [&str; 8] = [
    "low", "normal", "superior", "magic", "set", "rare", "unique", "crafted",
];
const NORMAL_QUALITY: u8 = 2;
const CODE_BYTES: usize = 4;
/// Default corpse class (`zombie1` in MonStats.txt): corpse-selectable, soft, non-zero velocity.
const DEFAULT_CORPSE_CLASS: i32 = 5;
const MAX_CORPSE_SPAWN_COUNT: u32 = 64;

/// Parse the arguments for a player, monster or item operation.
pub fn parse(command: &Map<String, Value>) -> Result<DebugCommand, String> {
    let op = command
        .get("op")
        .and_then(Value::as_str)
        .ok_or("missing op")?;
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
                _ => {
                    return Err("spawn-corpse requires both x and y when giving coordinates".into());
                }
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
        other => return Err(format!("unknown op {other:?}")),
    };
    Ok(operation)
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

/// Encode the named values from a game operation.
pub fn fields(reply: DebugReply) -> Map<String, Value> {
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

/// Keep discovery and dispatch together. The game owns each operation's effects.
macro_rules! world_ops {
    ($($kind:ident => $op:literal, $description:expr, $properties:expr, $required:expr;)+) => {
        #[derive(Clone, Copy)]
        enum Operation { $($kind,)+ }
        impl Operation {
            fn parse(op: &str) -> Result<Self, String> {
                match op { $($op => Ok(Self::$kind),)+ _ => Err("unknown operation".into()) }
            }
            fn catalog() -> Vec<Value> {
                vec![$(json!({"op":$op, "description":$description, "args":{
                    "type":"object","properties":$properties,"required":$required,
                    "additionalProperties":false
                }})),+]
            }
        }
    }
}

fn integer(min: i64, max: i64) -> Value {
    json!({"type":"integer","minimum":min,"maximum":max})
}

fn coordinate() -> Value {
    integer(-65535, 65535)
}
fn row() -> Value {
    integer(0, i32::MAX.into())
}

fn with_life_units(action: &str) -> String {
    format!("{action} Divide life and max_life by 256 to get hit points.")
}

world_ops! {
    Commands => "commands", "List available operations.", json!({}), json!([]);
    Player => "player", with_life_units("Inspect your player. The level field is the area ID."), json!({}), json!([]);
    Monster => "monster", with_life_units("Inspect a monster by unit ID."), json!({"guid":integer(0,u32::MAX.into())}), json!(["guid"]);
    SpawnMonster => "spawn-monster", with_life_units("Spawn a monster near you."), json!({"class":row(),"dx":coordinate(),"dy":coordinate(),"dead":{"type":"boolean"}}), json!(["class"]);
    SpawnCorpse => "spawn-corpse", with_life_units("Place corpses by offset or absolute x and y."), json!({"class":row(),"count":integer(1,64),"dx":coordinate(),"dy":coordinate(),"x":integer(0,65535),"y":integer(0,65535)}), json!([]);
    SpawnItem => "spawn-item", "Drop an item near you.", json!({"code":{"type":"string","pattern":"^[A-Za-z0-9]{1,4}$"},"quality":{"oneOf":[{"type":"string","enum":QUALITY_NAMES},integer(1,8)]},"level":row()}), json!(["code"]);
    Warp => "warp", with_life_units("Travel to an area by ID."), json!({"level":row()}), json!(["level"]);
    God => "god", "Toggle or set invulnerability.", json!({"on":{"type":"boolean"}}), json!([]);
    Gold => "gold", "Add gold or fill to the carrying limit.", json!({"amount":integer(1,i64::MAX)}), json!([]);
    Heal => "heal", "Restore health, mana and stamina.", json!({}), json!([]);
    Level => "level", "Raise your character to the target level.", json!({"level":integer(1,255)}), json!(["level"]);
    Respec => "respec", "Refund skill and attribute points.", json!({}), json!([]);
    KillAll => "killall", "Kill hostile monsters on your level.", json!({}), json!([]);
    Players => "players", "Set or reset difficulty scaling.", json!({"count":{"oneOf":[integer(1,8),{"type":"string","enum":["auto"]}]}}), json!(["count"]);
}

impl LiveWorld {
    pub(super) fn can_command_world(&self, index: usize) -> bool {
        self.area.quests().is_some_and(|q| q.open_host)
            && self
                .slots
                .get(index)
                .and_then(Option::as_ref)
                .is_some_and(|slot| slot.native_items)
            && self
                .seated_host()
                .is_some_and(|id| id == self.game.clients[index].guid)
    }

    pub(super) fn world_command(&mut self, index: usize, peer: Peer, bytes: &[u8]) -> Vec<u8> {
        let response = match self.run_world_command(index, peer, bytes) {
            Ok(mut value) => {
                value["ok"] = Value::Bool(true);
                value
            }
            Err(error) => json!({"ok":false, "error":error}),
        };
        let encoded = response.to_string().into_bytes();
        if encoded.len() > d2_mod::MAX_MOD_MESSAGE_PAYLOAD - 4 {
            return br#"{"ok":false,"error":"response too large"}"#.to_vec();
        }
        encoded
    }

    fn run_world_command(
        &mut self,
        index: usize,
        peer: Peer,
        bytes: &[u8],
    ) -> Result<Value, String> {
        if self.index(peer) != Some(index) || !self.can_command_world(index) {
            return Err("only the open game host can issue commands".into());
        }
        let args: Map<String, Value> =
            serde_json::from_slice(bytes).map_err(|_| "expected a JSON object")?;
        if args.contains_key("name") {
            return Err("the sender is the target".into());
        }
        let op = Operation::parse(args.get("op").and_then(Value::as_str).ok_or("missing op")?)?;
        let number = |name| {
            args.get(name)
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("invalid {name}"))
        };
        Ok(match op {
            Operation::Commands => json!({"commands":Operation::catalog()}),
            Operation::God => {
                let on = args
                    .get("on")
                    .map(|v| v.as_bool().ok_or("invalid on"))
                    .transpose()?;
                json!({"on":self.set_player_god(index,on)?})
            }
            Operation::Gold => {
                let amount = args.get("amount").map(|_| number("amount")).transpose()?;
                json!({"gold":self.add_player_gold(index,amount)?})
            }
            Operation::Heal => {
                if !self.full_heal_player(index) {
                    return Err("cannot heal while dead".into());
                }
                json!({"healed":true})
            }
            Operation::Level => {
                let target = i32::try_from(number("level")?).map_err(|_| "invalid level")?;
                json!({"level":self.raise_player_level(index,target)?})
            }
            Operation::Respec => {
                self.reset_player(index)?;
                json!({"reset":true})
            }
            Operation::KillAll => json!({"killed":self.kill_hostiles(index)}),
            Operation::Players => {
                let count = args.get("count").ok_or("missing count")?;
                let custom = if count == "auto" {
                    None
                } else {
                    Some(
                        count
                            .as_u64()
                            .filter(|n| (1..=8).contains(n))
                            .ok_or("count must be 1..8 or auto")? as u8,
                    )
                };
                self.set_difficulty_scaling(custom, false);
                json!({"count":count,"effective":self.difficulty_scaling().1})
            }
            Operation::SpawnMonster
            | Operation::SpawnCorpse
            | Operation::SpawnItem
            | Operation::Warp
            | Operation::Player
            | Operation::Monster => {
                for (key, min) in [("dx", -65535), ("dy", -65535), ("x", 0), ("y", 0)] {
                    if args.contains_key(key) && !(min..=65535).contains(&number(key)?) {
                        return Err(format!("invalid {key}"));
                    }
                }
                Value::Object(fields(self.debug_command(peer, &parse(&args)?)?))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(line: &str) -> Result<DebugCommand, String> {
        match serde_json::from_str::<Value>(line).unwrap() {
            Value::Object(command) => parse(&command),
            _ => unreachable!(),
        }
    }

    #[test]
    fn parse_operation_arguments() {
        assert_eq!(
            op(r#"{"op":"spawn-monster","class":392,"dx":2,"dy":-1}"#),
            Ok(DebugCommand::SpawnMonster {
                class: 392,
                offset: [2, -1],
                dead: false,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-monster","class":271,"dy":null,"dead":true}"#),
            Ok(DebugCommand::SpawnMonster {
                class: 271,
                offset: [0, 0],
                dead: true,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-corpse"}"#),
            Ok(DebugCommand::SpawnCorpse {
                class: DEFAULT_CORPSE_CLASS,
                offset: [0, 0],
                position: None,
                count: 1,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-corpse","class":19,"dx":2,"dy":-3,"count":6}"#),
            Ok(DebugCommand::SpawnCorpse {
                class: 19,
                offset: [2, -3],
                position: None,
                count: 6,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-corpse","class":5,"x":5100,"y":5200,"count":3}"#),
            Ok(DebugCommand::SpawnCorpse {
                class: 5,
                offset: [0, 0],
                position: Some([5100, 5200]),
                count: 3,
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-item","code":"hax","quality":"Unique","level":12}"#),
            Ok(DebugCommand::SpawnItem {
                code: *b"hax ",
                quality: 7,
                level: 12
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-item","code":"gld","quality":4}"#),
            Ok(DebugCommand::SpawnItem {
                code: *b"gld ",
                quality: 4,
                level: 0
            })
        );
        assert_eq!(
            op(r#"{"op":"spawn-item","code":"hp1"}"#),
            Ok(DebugCommand::SpawnItem {
                code: *b"hp1 ",
                quality: NORMAL_QUALITY,
                level: 0
            })
        );
        assert_eq!(
            op(r#"{"op":"warp","level":20}"#),
            Ok(DebugCommand::Warp { level: 20 })
        );
        assert_eq!(
            op(r#"{"op":"player","extra":1}"#),
            Ok(DebugCommand::Player)
        );
        assert_eq!(
            op(r#"{"op":"monster","guid":7}"#),
            Ok(DebugCommand::Monster { guid: 7 })
        );
        for bad in [
            r#"{}"#,
            r#"{"op":"fly"}"#,
            r#"{"op":"warp"}"#,
            r#"{"op":"warp","level":"x"}"#,
            r#"{"op":"warp","level":-1}"#,
            r#"{"op":"warp","level":4294967296}"#,
            r#"{"op":"spawn-monster"}"#,
            r#"{"op":"spawn-monster","class":1,"dx":1.5}"#,
            r#"{"op":"spawn-monster","class":1,"dead":"yes"}"#,
            r#"{"op":"spawn-corpse","class":-1}"#,
            r#"{"op":"spawn-corpse","count":0}"#,
            r#"{"op":"spawn-corpse","count":65}"#,
            r#"{"op":"spawn-corpse","x":5000}"#,
            r#"{"op":"spawn-corpse","y":5000}"#,
            r#"{"op":"spawn-item"}"#,
            r#"{"op":"spawn-item","code":"toolong"}"#,
            r#"{"op":"spawn-item","code":"h p"}"#,
            r#"{"op":"spawn-item","code":"hax","quality":9}"#,
            r#"{"op":"spawn-item","code":"hax","quality":"shiny"}"#,
            r#"{"op":"monster"}"#,
            r#"{"op":"monster","guid":-1}"#,
        ] {
            assert!(op(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn results_become_reply_fields() {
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
