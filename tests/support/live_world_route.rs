// The town-to-Blood-Moor route of the live-world realm test (`realm_live_world.rs`), planned
// on the committed Act I layout by `character::live_world` test
// `the_live_world_route_follows_open_cells_into_the_blood_moor`, which fails with the new
// constants when the layout changes. Included with `include!` by both.

/// JoinAct placement subtile in the Rogue Encampment.
#[allow(dead_code)]
const LIVE_TOWN_START: [u16; 2] = [4473, 4628];
/// The subtile box (x0, y0, x1, y1, half open) around the encampment's rooms; the hunts of
/// the realm test skip the town's population inside it.
#[allow(dead_code)]
const LIVE_TOWN_BOX: [i32; 4] = [4320, 4560, 4600, 4760];
/// Every 8th open cell of the shortest walk from the start to a Blood Moor cell 150 cells
/// past the level border, and that cell.
#[allow(dead_code)]
const LIVE_ROUTE: &[[u16; 2]] = &[
    [4481, 4628], [4488, 4627], [4496, 4627], [4504, 4627], [4512, 4627], [4520, 4627],
    [4528, 4627], [4536, 4627], [4544, 4627], [4547, 4632], [4552, 4635], [4553, 4642],
    [4560, 4643], [4568, 4643], [4576, 4643], [4584, 4643], [4592, 4643], [4600, 4643],
    [4608, 4643], [4616, 4643], [4624, 4643], [4632, 4643], [4637, 4646], [4637, 4654],
    [4637, 4662], [4637, 4670], [4637, 4678], [4637, 4686], [4637, 4694], [4637, 4702],
    [4637, 4710], [4637, 4718], [4637, 4726], [4637, 4734], [4634, 4739], [4629, 4742],
    [4629, 4748],
];
/// The first waypoint inside the Blood Moor.
#[allow(dead_code)]
const LIVE_ROUTE_MOOR_FROM: usize = 17;
