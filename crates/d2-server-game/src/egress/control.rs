//! Direct control replies, host shutdown and mode-2 system control.
//!
//! Incoming packets are classified by size, opcode and game token filter.

use d2_gs::d2gs_messages::{FrameLen, c2s_frame_len};

use super::direct::Mode;

/// Destination client, framing mode and raw packet bytes for a direct send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectSend {
    pub client: i32,
    pub mode: Mode,
    pub bytes: Vec<u8>,
}

/// Terminate the connection with a one-byte 0xB0 in mode 0.
pub fn connection_terminated(client: i32) -> DirectSend {
    DirectSend {
        client,
        mode: Mode::Setup,
        bytes: vec![0xB0],
    }
}

/// Send 0x06 in mode 1.
pub fn single_byte_06(client: i32) -> DirectSend {
    DirectSend {
        client,
        mode: Mode::InGame,
        bytes: vec![0x06],
    }
}

/// Refuse the connection with 0xB4 and a four-byte reason in mode 0.
pub fn connection_refused(client: i32, reason: u32) -> DirectSend {
    let mut bytes = vec![0xB4];
    bytes.extend_from_slice(&reason.to_le_bytes());
    DirectSend {
        client,
        mode: Mode::Setup,
        bytes,
    }
}

/// Build a 53-byte 0xB2 entry. Copy at most 15 name bytes and a NUL into the 48-byte field.
/// Padding is unspecified and filled with zeros here. The 16-bit unique code and guild flags
/// start at 0x31 and 0x33 respectively.
pub fn hosted_game_entry(
    client: i32,
    guild_flags: u16,
    unique_code: u16,
    name: &[u8],
) -> DirectSend {
    let mut bytes = vec![0u8; 0x35];
    bytes[0] = 0xB2;
    let name = name
        .iter()
        .position(|&b| b == 0)
        .map_or(name, |end| &name[..end]);
    let len = name.len().min(15);
    bytes[1..1 + len].copy_from_slice(&name[..len]);
    bytes[0x31..0x33].copy_from_slice(&unique_code.to_le_bytes());
    bytes[0x33..0x35].copy_from_slice(&guild_flags.to_le_bytes());
    DirectSend {
        client,
        mode: Mode::Setup,
        bytes,
    }
}

/// One slot of the 1024-entry token table used for listing games and shutting down.
#[derive(Clone, Debug, Default)]
pub struct HostedGame {
    pub server_token: u16,
    pub name: Vec<u8>,
    /// Clients in game list order.
    pub clients: Vec<HostedClient>,
    /// Open Battle.net or LAN host.
    pub open_host: bool,
}

#[derive(Clone, Debug, Default)]
pub struct HostedClient {
    pub client: i32,
    /// Remaining save chunks for open hosts, one 0xB3 per chunk.
    pub save_chunks: usize,
}

/// Send 0xB2 for each live slot in token order, then the sentinel `(0xFFFF, 0, "")`. The guild
/// flags carry the server token and the unique code carries the client count.
pub fn request_hosted_games(client: i32, slots: &[Option<HostedGame>]) -> Vec<DirectSend> {
    let mut out: Vec<DirectSend> = slots
        .iter()
        .flatten()
        .map(|game| {
            hosted_game_entry(
                client,
                game.server_token,
                game.clients.len() as u16,
                &game.name,
            )
        })
        .collect();
    out.push(hosted_game_entry(client, 0xFFFF, 0, b""));
    out
}

/// One step in shutting down hosted games.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShutdownStep {
    Send(DirectSend),
    /// Save the client's player before cleanup.
    Save {
        client: i32,
    },
    /// Send one 0xB3 chunk on open hosts.
    SaveFileChunk {
        client: i32,
    },
    /// Release the client's game state after sending 0x06.
    CleanUp {
        client: i32,
    },
    /// Destroy the game after cleaning up all clients.
    DestroyGame {
        slot: usize,
    },
}

/// Visit games in token order and clients in list order. Send 0xB0, save the player, drain 0xB3
/// chunks on open hosts, send 0x06 and clean up the client. Destroy each game before moving on.
/// The host broadcasts shutdown afterward via `direct::shutdown_broadcast`.
pub fn shutdown_all_games(slots: &[Option<HostedGame>]) -> Vec<ShutdownStep> {
    let mut steps = Vec::new();
    for (slot, game) in slots.iter().enumerate() {
        let Some(game) = game else { continue };
        for client in &game.clients {
            steps.push(ShutdownStep::Send(connection_terminated(client.client)));
            steps.push(ShutdownStep::Save {
                client: client.client,
            });
            if game.open_host {
                for _ in 0..client.save_chunks {
                    steps.push(ShutdownStep::SaveFileChunk {
                        client: client.client,
                    });
                }
            }
            steps.push(ShutdownStep::Send(single_byte_06(client.client)));
            steps.push(ShutdownStep::CleanUp {
                client: client.client,
            });
        }
        steps.push(ShutdownStep::DestroyGame { slot });
    }
    steps
}

/// Unread byte limit per client. An unframeable stream closes the connection when it fills the
/// buffer.
pub const CLIENT_RECEIVE_BUFFER: usize = 0x5b4;
/// Frame ends beyond this limit produce classifier result 4.
pub const MAX_CLIENT_FRAME: usize = 0x204;

/// Dispatch mode for a complete client packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketClass {
    /// Result 1 (mode 1): opcode below 0x67.
    InGame,
    /// Result 0 (mode 0): opcodes 0x67..=0x70.
    Setup,
    /// Result 2 (mode 2): opcode 0xFF from an address that matches a game token filter.
    System,
}

/// One classifier decision on the buffered bytes of a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Classified {
    /// Result 3 means the frame needs more data. Empty buffers and unknown or zero-width
    /// opcodes (including 0x71 through 0xFE) also return this result. Unsized bytes stay
    /// buffered until the receive buffer fills.
    NeedMore,
    /// Result 4 always disconnects and bans the client. It covers frame ends above 0x204 and
    /// complete 0xFF frames without a matching token filter.
    Ban,
    /// A complete frame of `size` bytes in `class`.
    Frame { class: PacketClass, size: usize },
}

/// Size a frame for classification. For 0x14 and 0x15 the trailing length byte is signed. A
/// byte of 0x80 or more can wrap the unsigned 16-bit end past the 0x204 limit.
pub fn client_packet_size(d: &[u8]) -> FrameLen {
    let (Some(&(0x14 | 0x15)), Some(message)) = (d.first(), d.get(3..)) else {
        return c2s_frame_len(d);
    };
    let Some(first) = message.iter().position(|&b| b == 0) else {
        return FrameLen::Incomplete;
    };
    let Some(second) = message[first + 1..].iter().position(|&b| b == 0) else {
        return FrameLen::Incomplete;
    };
    let strings_end = 3 + first + 1 + second + 1;
    let Some(&extra) = d.get(strings_end) else {
        return FrameLen::Incomplete;
    };
    match strings_end as i32 + 1 + i32::from(extra as i8) {
        // The sizer's 0 means "not sized": classifier result 3.
        0 => FrameLen::Unsupported,
        // A negative end passes the buffered-size test; its 16-bit form exceeds the limit.
        end if end < 0 => FrameLen::Complete(usize::from(end as u16)),
        // The sizer answers only once the whole frame is buffered.
        end if end as usize > d.len() => FrameLen::Incomplete,
        end => FrameLen::Complete(end as usize),
    }
}

/// Size the frame, check the 0x204 limit and available bytes, then classify by opcode. Opcode
/// 0xFF also requires a matching game token filter.
pub fn classify(buffer: &[u8], filter_match: bool) -> Classified {
    let size = match client_packet_size(buffer) {
        FrameLen::Complete(size) if size != 0 => size,
        FrameLen::Complete(_) | FrameLen::Incomplete | FrameLen::Unsupported => {
            return Classified::NeedMore;
        }
    };
    if size > MAX_CLIENT_FRAME {
        return Classified::Ban;
    }
    if buffer.len() < size {
        return Classified::NeedMore;
    }
    let class = match buffer[0] {
        opcode if opcode < 0x67 => PacketClass::InGame,
        opcode if opcode < 0x71 => PacketClass::Setup,
        _ if filter_match => PacketClass::System,
        _ => return Classified::Ban,
    };
    Classified::Frame { class, size }
}

/// Standalone hosts lack the realm service needed for system replies. IP queries (0xFA–0xFC)
/// and status requests (0x01 and 0xFD) produce no output.
pub fn system_control(battle_net_service: bool) -> Vec<DirectSend> {
    if !battle_net_service {
        return Vec::new();
    }
    Vec::new()
}
