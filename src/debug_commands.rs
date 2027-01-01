//! The stdin transport supplies the character name independently of the command.
use serde_json::{Map, Value};
use crate::character::live_world::{DebugCommand, world_commands};
pub(crate) use world_commands::fields;

pub(crate) fn parse(command: &Map<String, Value>) -> Result<(String, DebugCommand), String> {
    let name = command.get("name").and_then(Value::as_str).filter(|n| !n.is_empty())
        .ok_or("debug requires name: a character in the game")?;
    Ok((name.to_owned(), world_commands::parse(command)?))
}

#[cfg(test)]
use crate::character::live_world::DebugValue;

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
                class: 5,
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
                quality: 2,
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
