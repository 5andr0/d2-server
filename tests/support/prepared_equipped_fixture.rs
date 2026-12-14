use std::path::Path;

use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

pub(super) const EQUIPPED_CODE: [u8; 4] = *b"xqz ";
pub(super) const NON_BODY_CODE: [u8; 4] = *b"xqn ";
pub(super) const FORMAT: u32 = 101;
pub(super) const COMPONENT: u8 = 16;
pub(super) const ITEM_TYPES: &[u8] =
    b"Code\tEquiv1\tEquiv2\tBody\tBodyLoc1\tBodyLoc2\nxqt\t\t\t1\thead\t\nxnt\t\t\t0\t\t\n";
pub(super) const MISC: &[u8] = concat!(
    "code\ttype\ttype2\tcompactsave\tstackable\tquest\tquestdiffcheck\tinvwidth\tinvheight\tcomponent\n",
    "xqz\txqt\t\t1\t0\t0\t0\t1\t1\t16\n",
    "xqn\txnt\t\t1\t0\t0\t0\t1\t1\t16\n",
)
.as_bytes();
pub(super) const STAT_COST: &[u8] = concat!(
    "ID\tStat\tSave Bits\tCSvBits\tSend Bits\tSend Param Bits\tSigned\n",
    "172\talignment\t0\t0\t2\t0\t0\n",
    "194\titem_numsockets\t4\t0\t0\t0\t0\n",
)
.as_bytes();

// Compact identified head item with the saved flag set. The space-padded
// code precedes a clear realm flag and zero padding.
pub(super) const SAVE_RECORD: [u8; 14] = [
    b'J', b'M', 0x10, 0x00, 0xa0, 0x00, 0x65, 0x24, 0x00, 0x80, 0x17, 0xa7, 0x07, 0x02,
];
// The live body omits the save marker and realm-present bit. The item and player
// GUIDs use separate unit namespaces and may both be 1.
pub(super) const EQUIP_PACKET: [u8; 25] = [
    0x9d, 0x06, 0x19, 0x10, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0x10, 0, 0xa0, 0, 0x65, 0x24, 0, 0x80, 0x17,
    0xa7, 0x07, 0x02,
];

pub(super) fn item_types_with_duplicate_aux(reachable: bool) -> Vec<u8> {
    let equivalent = if reachable { "aux" } else { "" };
    // The later aux row shadows the first row's gold link in the legacy lookup.
    format!(
        "Code\tEquiv1\tEquiv2\tBody\tBodyLoc1\tBodyLoc2\n\
         xqt\t{equivalent}\t\t1\thead\t\n\
         xnt\t\t\t0\t\t\n\
         aux\tgold\t\t0\t\t\n\
         aux\t\t\t0\t\t\n\
         gold\t\t\t0\t\t\n"
    )
    .into_bytes()
}

pub(super) fn write_item_archive(directory: &Path, item_types: &[u8]) {
    let mut archive =
        MpqArchive::create(directory.join("d2exp.mpq"), CreateOptions::default()).unwrap();
    for (name, bytes) in [
        (r"data\global\excel\itemtypes.txt", item_types),
        (r"data\global\excel\misc.txt", MISC),
        (r"data\global\excel\itemstatcost.txt", STAT_COST),
    ] {
        archive
            .add_file_from_bytes(name, bytes, AddFileOptions::default())
            .unwrap();
    }
}
