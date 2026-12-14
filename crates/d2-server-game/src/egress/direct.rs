//! Direct packet framing, unicast and shutdown broadcasts.

use std::io::{self, Write};
use std::net::{Shutdown, TcpStream};

use d2_gs::d2gs_compression::Codebook;

use super::Halt;

/// Framing mode for direct sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Game setup replies (0xAF handshake, 0xB0, 0xB2, 0xB4).
    Setup = 0,
    /// In-game queue nodes and 0x06.
    InGame = 1,
    /// System control replies, always raw.
    System = 2,
}

/// Maximum raw packet size before framing.
pub const MAX_DIRECT_BYTES: usize = 0x204;

/// Send all mode-2 packets and the mode-0 greeting (0xAF) raw. Otherwise compress with
/// Huffman coding. Prefix totals below 0xF0 with one byte and larger totals with two
/// (`0xF0 | (total >> 8)`, then the low byte). Tests can omit the codebook for raw output.
pub fn frame_direct(
    mode: Mode,
    bytes: &[u8],
    codebook: Option<&Codebook>,
) -> Result<Vec<u8>, Halt> {
    if bytes.len() > MAX_DIRECT_BYTES {
        return Err(Halt("NET_D2GS_SERVER_SendPacketToClient size > 0x204"));
    }
    let raw = (mode == Mode::Setup && bytes.first() == Some(&0xAF)) || mode == Mode::System;
    match codebook {
        Some(codebook) if !raw => codebook
            .deflate_frame(bytes)
            .map_err(|_| Halt("NET_D2GS_SERVER_CompressPacket failed")),
        _ => Ok(bytes.to_vec()),
    }
}

/// A connection that accepts framed bytes.
pub trait ClientSocket {
    /// Any successful write counts, including a short write. Only an error fails the send.
    fn send_once(&mut self, bytes: &[u8]) -> io::Result<usize>;
    /// Whether the connection is waiting to close.
    fn close_pending(&self) -> bool;
    /// Close the remote connection.
    fn close(&mut self);
}

/// Return false for a missing or closing connection. Otherwise try one write.
pub fn fog_unicast(socket: Option<&mut dyn ClientSocket>, bytes: &[u8]) -> bool {
    match socket {
        Some(socket) if !socket.close_pending() => socket.send_once(bytes).is_ok(),
        _ => false,
    }
}

/// Frame and send to one client. Return the framed byte count on success or 0 on failure.
pub fn send_packet_to_client(
    mode: Mode,
    socket: Option<&mut dyn ClientSocket>,
    bytes: &[u8],
    codebook: Option<&Codebook>,
) -> Result<usize, Halt> {
    let framed = frame_direct(mode, bytes, codebook)?;
    Ok(if fog_unicast(socket, &framed) {
        framed.len()
    } else {
        0
    })
}

/// Visit hash buckets (`token & mask`) in order, following each bucket's chain. Sequential
/// tokens start at 1, so fewer than 1024 connections are visited in token order. Skip closing
/// connections and return the tokens sent to.
pub fn broadcast_to_all(
    connections: &mut [(u32, &mut dyn ClientSocket)],
    bytes: &[u8],
) -> Vec<u32> {
    const BUCKET_MASK: u32 = 1023;
    let mut order: Vec<usize> = (0..connections.len()).collect();
    order.sort_by_key(|&index| connections[index].0 & BUCKET_MASK);
    let mut sent = Vec::new();
    for index in order {
        let (token, socket) = &mut connections[index];
        if !socket.close_pending() {
            let _ = socket.send_once(bytes);
            sent.push(*token);
        }
    }
    sent
}

/// Raw shutdown byte sent to every active client.
pub const SHUTDOWN_BROADCAST: [u8; 1] = [0xB0];

/// Broadcast the unframed shutdown byte, then close every connection.
pub fn shutdown_broadcast(connections: &mut [(u32, &mut dyn ClientSocket)]) -> Vec<u32> {
    let sent = broadcast_to_all(connections, &SHUTDOWN_BROADCAST);
    for (_, socket) in connections.iter_mut() {
        socket.close();
    }
    sent
}

/// TCP transport for direct sends.
pub struct TcpClient {
    pub stream: TcpStream,
    pub closed: bool,
}

impl TcpClient {
    pub fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            closed: false,
        }
    }
}

impl ClientSocket for TcpClient {
    fn send_once(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.stream.write(bytes)?;
        Ok(written)
    }

    fn close_pending(&self) -> bool {
        self.closed
    }

    fn close(&mut self) {
        if !self.closed {
            // Graceful close sends queued bytes before the FIN.
            let _ = self.stream.shutdown(Shutdown::Write);
            self.closed = true;
        }
    }
}
