//! Where the `d2r` layout finds a later build's text tables, and which tables the report loads.
//! The rules that fit them to a 1.14d host are those of [`d2_compat`].

use d2_compat::{Finding, Report};

/// The text tables the host reads, loaded by `check-data --d2r-report`.
pub const REPORTED_TABLES: &[&str] = &[
    "itemstatcost", "properties", "itemtypes", "armor", "weapons", "misc", "armtype", "automagic",
    "belts", "charstats", "colors", "cubemain", "experience", "gems", "hireling", "inventory",
    "levels", "lvlprest", "magicprefix", "magicsuffix", "missiles", "monai", "monstats",
    "monumod", "objects", "overlay", "pettype", "playerclass", "plrtype", "runes", "setitems",
    "sets", "skills", "skilldesc", "states", "uniqueitems", "superuniques", "treasureclassex",
    "monstats2", "monprop", "arena", "shrines", "npc", "monpreset",
];

/// The name of a text or compiled table member, lower case, without its extension.
pub(super) fn table_name(member: &str) -> Option<String> {
    let file = member.rsplit(['\\', '/']).next()?;
    let (stem, _) = file.rsplit_once('.')?;
    Some(stem.to_ascii_lowercase())
}

/// The tables only the shared folder holds.
const SHARED_TABLES: &[&str] = &["sounds", "soundenviron"];

/// Where the later build keeps a text table: its `base` folder holds the tables of the classic
/// and expansion game modes. `None` for the tables only the shared folder holds.
pub(super) fn table_member(member: &str) -> Option<String> {
    let name = table_name(member)?;
    if SHARED_TABLES.contains(&name.as_str()) {
        return None;
    }
    let file = member.rsplit(['\\', '/']).next()?;
    let folder = &member[..member.len() - file.len()];
    Some(format!("{folder}base\\{file}"))
}

pub(super) fn note_shared_folder(report: &mut Report, name: &str) {
    if !SHARED_TABLES.contains(&name) {
        report.note(Finding::SharedFolder, name, "", "", "the game-mode folder lacks it");
    }
}
