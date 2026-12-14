use d2_gs::d2gs_messages::{ClientMessage, FrameLen, c2s, c2s_frame_len};

pub(super) fn ignored_commands() -> ([ClientMessage; 6], Vec<u8>) {
    let messages = [
        ClientMessage::UnselectObject(c2s::UnselectObject {}),
        ClientMessage::BuyHealth(c2s::BuyHealth {
            npc_id: 0x1122_3344,
        }),
        ClientMessage::Unused42(c2s::Unused42 {}),
        ClientMessage::Unused43(c2s::Unused43 {}),
        ClientMessage::ChangePortal(c2s::ChangePortal {
            portal_id: 0x5566_7788,
            area: 1,
        }),
        ClientMessage::Unused52(c2s::Unused52 {
            unused: vec![0x10, 0x20, 0x30, 0x40],
        }),
    ];
    // Payload lengths follow the client packet size table.
    // The literal payloads use authored identifiers and little-endian fields.
    let expected: [&[u8]; 6] = [
        &[0x2d],
        &[0x39, 0x44, 0x33, 0x22, 0x11],
        &[0x42],
        &[0x43],
        &[0x45, 0x88, 0x77, 0x66, 0x55, 1, 0, 0, 0],
        &[0x52, 0x10, 0x20, 0x30, 0x40],
    ];
    let mut wire = Vec::new();
    for (message, bytes) in messages.iter().zip(expected) {
        let encoded = message.encode();
        assert_eq!(encoded, bytes, "command {:#04x}", message.opcode());
        assert_eq!(c2s_frame_len(bytes), FrameLen::Complete(bytes.len()));
        assert_eq!(&ClientMessage::decode(bytes).unwrap(), message);
        wire.extend(encoded);
    }
    (messages, wire)
}
