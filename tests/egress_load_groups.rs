//! Check the 0x204-byte limit on a single mode-1 send in raw and Huffman modes.
//! The live host tests cover full inventories split across 512-byte queue nodes.

use d2_server::egress::direct::{MAX_DIRECT_BYTES, Mode, frame_direct};
use d2_gs::d2gs_compression::Codebook;

#[test]
fn a_send_above_0x204_bytes_halts_and_0x204_frames() {
    let codebook = Codebook::default();
    let at_limit = vec![0x9c; MAX_DIRECT_BYTES];
    for codebook in [None, Some(&codebook)] {
        assert!(frame_direct(Mode::InGame, &at_limit, codebook).is_ok());
        let error = frame_direct(Mode::InGame, &[0; MAX_DIRECT_BYTES + 1], codebook).unwrap_err();
        assert_eq!(error.0, "NET_D2GS_SERVER_SendPacketToClient size > 0x204");
    }
}
