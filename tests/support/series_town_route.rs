// Fixed walks of the series harness (`realm_live_world_series.rs`), planned over open
// cells of the populated Act I layout by `src/character/series_route_tests.rs`, which fails with
// new values when the layout changes. Waypoints are every 8th cell of a shortest 4-connected walk
// whose 3x3 small-unit footprint stays open, so `Seat::approach` never runs into a blocked cell.

/// Where both series land from the Blood Moor Town Portal (0x15 `8d 11 37 12`).
#[allow(dead_code)]
const SERIES_PORTAL_ARRIVAL: [u16; 2] = [4493, 4663];
/// The Rogue Encampment waypoint object's cell (the target of the 0x13 interact).
#[allow(dead_code)]
const SERIES_WAYPOINT_CELL: [u16; 2] = [4498, 4617];
/// The open cell nearest the waypoint both routes end on.
#[allow(dead_code)]
const SERIES_WAYPOINT_GOAL: [u16; 2] = [4498, 4617];
/// The Den of Evil entrance (the Blood Moor's only warp unit).
#[allow(dead_code)]
const SERIES_DEN_WARP: [u16; 2] = [4934, 4661];
/// JoinAct cell to the waypoint.
#[allow(dead_code)]
const SERIES_START_TO_WAYPOINT: &[[u16; 2]] = &[
    [4481, 4628], [4488, 4627], [4496, 4627], [4498, 4621], [4498, 4617],
];
/// Town Portal arrival to the waypoint.
#[allow(dead_code)]
const SERIES_ARRIVAL_TO_WAYPOINT: &[[u16; 2]] = &[
    [4492, 4656], [4492, 4648], [4494, 4642], [4498, 4638], [4498, 4630], [4498, 4622],
    [4498, 4617],
];
/// JoinAct cell to a cell within stair range (distance <= 4) of the Den entrance.
#[allow(dead_code)]
const SERIES_START_TO_DEN: &[[u16; 2]] = &[
    [4481, 4628], [4488, 4627], [4496, 4627], [4504, 4627], [4512, 4627], [4520, 4627],
    [4525, 4630], [4533, 4630], [4541, 4630], [4547, 4632], [4549, 4638], [4553, 4642],
    [4560, 4643], [4568, 4643], [4576, 4643], [4584, 4643], [4592, 4643], [4600, 4643],
    [4608, 4643], [4616, 4643], [4624, 4643], [4632, 4643], [4640, 4643], [4644, 4647],
    [4645, 4654], [4652, 4655], [4660, 4655], [4668, 4655], [4676, 4655], [4684, 4655],
    [4692, 4655], [4700, 4655], [4708, 4655], [4713, 4658], [4721, 4658], [4727, 4660],
    [4727, 4668], [4727, 4676], [4727, 4684], [4727, 4692], [4727, 4700], [4727, 4708],
    [4732, 4711], [4734, 4717], [4742, 4717], [4747, 4720], [4755, 4720], [4763, 4720],
    [4771, 4720], [4779, 4720], [4787, 4720], [4795, 4720], [4803, 4720], [4811, 4720],
    [4813, 4726], [4813, 4734], [4817, 4738], [4825, 4738], [4833, 4738], [4841, 4738],
    [4849, 4738], [4857, 4738], [4865, 4738], [4873, 4738], [4881, 4738], [4889, 4738],
    [4897, 4738], [4904, 4737], [4905, 4730], [4908, 4725], [4916, 4725], [4924, 4725],
    [4932, 4725], [4940, 4725], [4948, 4725], [4956, 4725], [4956, 4717], [4956, 4709],
    [4956, 4701], [4956, 4693], [4956, 4685], [4956, 4677], [4954, 4671], [4948, 4669],
    [4941, 4668], [4939, 4662], [4936, 4662],
];
