//! Native localization records. Only the key and numeric ID are needed by the server.

use std::collections::HashMap;

use serde::Deserialize;

use super::{ArchiveError, Ids, StringIds};
use crate::data_source::STRING_FOLDER;

// Installed storage is read by member name. The two supported builds share this file set.
const FILES: &[&str] = &[
    "bnet.json",
    "chinese-overlay.json",
    "commands.json",
    "item-gems.json",
    "item-modifiers.json",
    "item-nameaffixes.json",
    "item-names.json",
    "item-runes.json",
    "keybinds.json",
    "levels.json",
    "mercenaries.json",
    "monsters.json",
    "npcs.json",
    "objects.json",
    "presence-states.json",
    "quests.json",
    "shrines.json",
    "skills.json",
    "ui-controller.json",
    "ui.json",
    "vo.json",
];

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "Key")]
    key: String,
    id: u32,
}

pub(super) struct Keys(HashMap<Vec<u8>, (u32, &'static str)>);

impl StringIds {
    pub(in crate::data_source) fn native(
        mut read: impl FnMut(&str) -> Result<Option<Vec<u8>>, ArchiveError>,
    ) -> Result<Self, ArchiveError> {
        let mut keys = HashMap::new();
        for &file in FILES {
            let member = format!("{STRING_FOLDER}{file}");
            let Some(bytes) = read(&member)? else { continue };
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            let records: Vec<Record> = serde_json::from_slice(bytes).map_err(|error| ArchiveError::Layout {
                member,
                problems: vec![error.to_string()],
            })?;
            for record in records {
                // Duplicate keys occur even within a file. Keep the first definition.
                keys.entry(record.key.into_bytes()).or_insert((record.id, file));
            }
        }
        Ok(Self(Ids::Native(Keys(keys))))
    }
}

impl Keys {
    pub(super) fn resolve(&self, key: &[u8]) -> Result<u16, ArchiveError> {
        let Some(&(id, file)) = self.0.get(key) else { return Ok(0) };
        u16::try_from(id).map_err(|_| ArchiveError::FieldWidth {
            member: format!("{STRING_FOLDER}{file}"),
            cells: vec![format!("string key {:?} has ID {id}, exceeding 16 bits", String::from_utf8_lossy(key))],
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::data_source::{DataRoot, DataSource, strings::STRING_MEMBERS};

    fn write(root: &std::path::Path, member: &str, bytes: &[u8]) {
        let path = root.join(member);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn native_d2r_strings_replace_whole_files_and_check_width_at_use() {
        let tree = tempfile::tempdir().unwrap();
        let mods = tempfile::tempdir().unwrap();
        write(tree.path(), "data/global/dataversionbuild.txt", b"95032");
        let runes = "data/local/lng/strings/item-runes.json";
        write(tree.path(), runes, br#"[{"Key":"old","id":9},{"Key":"123","id":12}]"#);
        write(tree.path(), "data/local/lng/strings/commands.json", br#"[{"Key":"wide","id":251780}]"#);
        write(mods.path(), runes, b"\xef\xbb\xbf[\r\n\
            {\"Key\":\"123\",\"id\":65535,\"enUS\":\"ignored\"},\
            {\"Key\":\"123\",\"id\":1},{\"Key\":\"Rare\",\"id\":7}]");
        let root = DataRoot::native_d2r(tree.path());
        root.share_reads();
        let mut source = root.open(true).unwrap();
        let shipped = source.load_strings().unwrap();
        assert_eq!(shipped.resolve(b"old").unwrap(), 9);
        let mut source = source.with_mod_dir(mods.path()).unwrap();
        let ids = source.load_strings().unwrap();
        assert_eq!(ids.resolve(b"old").unwrap(), 0);
        assert_eq!(ids.resolve(b"rare").unwrap(), 0);
        assert_eq!(ids.resolve(b"").unwrap(), 0);
        assert_eq!(ids.with_lookup(|lookup| (lookup(b"123"), lookup(b"Rare"))).unwrap(), (65535, 7));
        let error = ids.with_lookup(|lookup| (lookup(b"wide"), lookup(b"Rare"))).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("commands.json") && message.contains("wide") && message.contains("251780"), "{message}");
        assert_eq!(ids.with_lookup(|lookup| lookup(b"Rare")).unwrap(), 7);
        assert!(matches!(ids.resolve(b"wide"), Err(ArchiveError::FieldWidth { .. })));
        assert_eq!(root.open(true).unwrap().load_strings().unwrap().resolve(b"123").unwrap(), 12);
        for member in STRING_MEMBERS {
            assert!(source.read(member).unwrap().is_none());
        }
        assert!(source.later_report().notes().is_empty());
    }

    #[test]
    fn native_d2r_strings_reject_malformed_overrides() {
        let tree = tempfile::tempdir().unwrap();
        let mods = tempfile::tempdir().unwrap();
        write(tree.path(), "data/global/dataversionbuild.txt", b"93847");
        let ui = "data/local/lng/strings/ui.json";
        write(tree.path(), ui, b"[]");
        for bad in [r#"[{"Key":"x","id":-1}]"#, r#"[{"Key":"x"}]"#, r#"[{"id":2}]"#, "{}"] {
            write(mods.path(), ui, bad.as_bytes());
            let mut source = DataSource::open_native_d2r(tree.path()).unwrap().with_mod_dir(mods.path()).unwrap();
            assert!(matches!(StringIds::for_game(&mut source), Err(ArchiveError::Layout { member, .. }) if member.ends_with("ui.json")));
        }
    }

    #[test]
    fn native_d2r_strings_resolve_installed_table_keys() {
        let mut paths = Vec::new();
        for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
            if let Some(value) = std::env::var_os(variable) {
                paths.extend(std::env::split_paths(&value));
            }
        }
        if paths.is_empty() {
            eprintln!("skipped: no D2R extraction or installation configured");
            return;
        }
        for path in paths {
            let mut source = DataSource::open_native_d2r(&path).unwrap();
            let ids = source.load_strings().unwrap();
            assert_eq!(ids.resolve(b"merca239").unwrap(), 1057);
            assert_eq!(ids.resolve(b"BloodOathLongDesc").unwrap(), 27501);
            let error = ids.resolve(b"D2CommandsFriendsNoInviteTo").unwrap_err();
            assert!(error.to_string().contains("251780"));
            for (file, column, count) in [
                ("runes", "Name", 181),
                ("hireling", "NameFirst", 135),
                ("hireling", "NameLast", 135),
            ] {
                let table = source.read(&format!("data/global/excel/{file}.txt")).unwrap().unwrap();
                let text = std::str::from_utf8(&table.bytes).unwrap().trim_start_matches('\u{feff}');
                let mut lines = text.lines();
                let index = lines.next().unwrap().split('\t').position(|name| name == column).unwrap();
                let keys = lines.map(|line| line.split('\t').nth(index).unwrap());
                let checked = ids
                    .with_lookup(|lookup| {
                        keys.inspect(|key| assert_ne!(lookup(key.as_bytes()), 0, "{file}.{column}: {key}")).count()
                    })
                    .unwrap();
                assert_eq!(checked, count);
            }
            let mods = tempfile::tempdir().unwrap();
            write(mods.path(), "data/local/lng/strings/item-runes.json", br#"[{"Key":"Runeword1","id":60001}]"#);
            let mut source = source.with_mod_dir(mods.path()).unwrap();
            let replaced = StringIds::for_game(&mut source).unwrap();
            assert_eq!(ids.resolve(b"Runeword1").unwrap(), 20507);
            assert_eq!(replaced.resolve(b"Runeword1").unwrap(), 60001);
            assert_eq!(replaced.resolve(b"Runeword2").unwrap(), 0);
            assert_eq!(replaced.resolve(b"merc01").unwrap(), 3411);
            assert!(source.later_report().notes().is_empty());
        }
    }
}
