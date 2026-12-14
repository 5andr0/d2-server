use std::{fmt::Write as _, path::Path};

use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

pub(super) fn write_alignment_tables(data: &Path, width: u8, nosend: bool) {
    write_alignment_tables_with_stat_cost(data, &alignment_stat_cost(width), nosend);
}

pub(super) fn alignment_stat_cost(width: u8) -> String {
    format!(
        "ID\tStat\tSave Bits\tCSvBits\tCSvParam\tCSvSigned\tfMin\top\top stat1\top stat2\top stat3\tSend Bits\tSend Param Bits\tSigned\n\
         12\tlevel\t0\t7\t0\t0\t0\t0\t\t\t\t8\t0\t0\n\
         172\talignment\t0\t0\t0\t0\t0\t0\t\t\t\t{width}\t0\t0\n"
    )
}

pub(super) fn write_alignment_tables_with_stat_cost(data: &Path, stat_cost: &str, nosend: bool) {
    // Replace the empty expansion archive. The base archive still has the
    // width-2 alignment row, so the width-3 cases require the winning table.
    let mut archive = MpqArchive::create(data.join("d2exp.mpq"), CreateOptions::default()).unwrap();

    let mut states = String::from("state\tnosend\n");
    for id in 0..105 {
        writeln!(states, "fixture{id}\t0").unwrap();
    }
    writeln!(states, "alignment\t{}", u8::from(nosend)).unwrap();

    for (name, bytes) in [
        (r"data\global\excel\itemstatcost.txt", stat_cost.as_bytes()),
        (r"data\global\excel\states.txt", states.as_bytes()),
    ] {
        archive
            .add_file_from_bytes(name, bytes, AddFileOptions::default())
            .unwrap();
    }
}

// LSB-first: state 105, list present, stat 172, value 2 in two or
// three bits, 9-bit 0x1ff terminator and 8-bit 0xff terminator.
pub(super) const WIDTH_2: &[u8] = &[0xaa, 0, 1, 0, 0, 0, 12, 0x69, 0x59, 0xf9, 0xff, 0x1f];
pub(super) const WIDTH_3: &[u8] = &[0xaa, 0, 1, 0, 0, 0, 12, 0x69, 0x59, 0xe9, 0xff, 0x3f];
pub(super) const HIDDEN: &[u8] = &[0xaa, 0, 1, 0, 0, 0, 8, 0xff];
