// The routes of the TCP/IP Tristram rescue test (`realm_live_world_tcpip_quests.rs`), planned on
// the committed Act I layout by `world::tristram_route_tests`, which fails with the new file when
// the layout changes. Included with `include!` by the TCP/IP test.

/// From the Stony Field waypoint to the middle of the Cairn Stones over open cells, a point
/// every 8 cells.
#[allow(dead_code)]
const STONY_ROUTE: &[[i32; 2]] = &[
    [5179, 5259], [5173, 5257], [5173, 5249], [5173, 5241], [5173, 5233], [5168, 5230],
    [5168, 5222], [5168, 5214], [5168, 5206], [5168, 5198], [5168, 5190], [5168, 5182],
    [5168, 5174], [5168, 5166], [5168, 5158], [5168, 5150], [5168, 5142], [5168, 5134],
    [5170, 5128], [5178, 5128], [5180, 5122], [5180, 5114], [5181, 5107], [5181, 5101],
];
/// The Tristram end of the red portal the stones open.
#[allow(dead_code)]
const TRISTRAM_PORTAL: [i32; 2] = [25173, 5083];
/// From the Tristram portal to Cain's gibbet over open cells, a point every 8 cells.
#[allow(dead_code)]
const TRISTRAM_ROUTE: &[[i32; 2]] = &[
    [25173, 5083], [25165, 5083], [25157, 5083], [25157, 5091], [25157, 5099], [25157, 5107],
    [25157, 5115], [25156, 5122], [25148, 5122], [25140, 5122], [25134, 5124], [25134, 5132],
    [25134, 5136],
];
/// Cain's gibbet.
#[allow(dead_code)]
const GIBBET_AT: [i32; 2] = [25136, 5138];
