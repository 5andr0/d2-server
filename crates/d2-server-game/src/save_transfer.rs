//! Character save transfer between clients, game servers and realms.
//!
//! LAN and open Battle.net hosts receive 0x6C uploads and return saves in 0xB3 parts over the
//! game connection. Dedicated hosts send each save to the realm in one [`realm_save_packet`]
//! and receive it through [`receive_database_character`].

use d2_gs::{
    d2gs_messages::{c2s, s2c},
    open_game,
};

/// Maximum payload bytes per 0x6C upload or 0xB3 download part.
pub const SAVE_PART_LEN: usize = open_game::PART_MAX;
/// Reject classic 0x6C uploads at or above this declared total.
pub const UPLOAD_TOTAL_LIMIT: u32 = open_game::UPLOAD_LIMIT;
/// Calls skipped after a reset and between classic 0xB3 sends.
pub const SEND_PACING: u32 = 5;
/// A save send reaching this many consecutive failures discards the save and disconnects.
pub const SEND_FAILURE_LIMIT: u32 = crate::egress::flush::MAX_FAILED_SENDS;
/// Minimum realm save body length, excluding the two-byte header.
pub const REALM_SAVE_MIN_BODY: usize = 0x31;

/// Negotiated uploads and returns share one exclusive size limit.
pub(crate) fn valid_d2r_save_size(size: usize) -> bool {
    (1..open_game::D2R_UPLOAD_LIMIT as usize).contains(&size)
}

/// A transfer fault that prevents further processing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferFault {
    /// The upload total reached its limit or the accumulated size exceeded the declared total.
    Halt,
    /// The part fits its declared total but exceeds the buffer allocated from the first part's
    /// total.
    OutOfBounds,
}

/// Per-client save buffer and transfer progress.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveTransfer {
    /// Buffer sized by the first part's declared total.
    save: Option<Vec<u8>>,
    /// Bytes accumulated so far.
    open_size: u32,
    /// Bytes already sent in 0xB3 parts.
    file_size: u32,
    /// Calls remaining before the next classic 0xB3 attempt. Native returns skip no calls.
    countdown: Option<u32>,
    /// Consecutive failed save and queued sends, retained across buffer replacement.
    failures: u32,
    /// Client flag 0x10 marks the buffer for outgoing transfer.
    outgoing: bool,
    /// Client flag 8 records completion and survives buffer deletion.
    completed: bool,
    /// Unlock argument passed to the realm during cleanup.
    save_flags: u32,
}

/// Outcome of one attempt to send a 0xB3 part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavePartStep {
    /// No outgoing save is available.
    Idle,
    /// The countdown consumed this call.
    Paced,
    /// The part was handed to the socket. `last` deleted the finished save.
    Sent { last: bool },
    /// The send failed and fewer than three consecutive sends failed.
    Failed,
    /// The third consecutive failure discarded the save and requires disconnection.
    Disconnect,
}

/// Outcome after draining the pending save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrainEnd {
    /// Every part was sent.
    Sent { parts: usize },
    /// Three consecutive sends failed and the save was deleted.
    Disconnect { parts: usize },
}

/// Result of one realm character delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseDelivery {
    /// The transfer still needs more parts.
    Incomplete,
    /// The save is complete: the file time is stored and state command 2 is queued.
    Ready { total: u16 },
    /// A realm error, empty delivery or stale player data triggers cleanup without a reply.
    /// Save during cleanup and apply the host's socket policy.
    Disconnect { line: u32 },
}

impl SaveTransfer {
    /// Append one part and report whether it completed the save.
    pub fn accumulate(
        &mut self,
        part: &[u8],
        total: u32,
        save_flags: u32,
    ) -> Result<bool, TransferFault> {
        let size = u32::try_from(part.len()).map_err(|_| TransferFault::Halt)?;
        if self.open_size == 0 {
            // Start a new buffer sized to the declared total.
            self.save = Some(vec![0; total as usize]);
        }
        // Compare the wrapped end and declared total as signed 32-bit values after allocation.
        if (self.open_size.wrapping_add(size) as i32) > total as i32 {
            return Err(TransferFault::Halt);
        }
        let start = self.open_size as usize;
        let buffer = self.save.as_mut().ok_or(TransferFault::OutOfBounds)?;
        let destination = buffer
            .get_mut(start..start + part.len())
            .ok_or(TransferFault::OutOfBounds)?;
        destination.copy_from_slice(part);
        self.open_size += size;
        self.save_flags = save_flags;
        if self.open_size == total {
            self.completed = true;
            return Ok(true);
        }
        Ok(false)
    }

    /// Discard the buffer and progress, retaining completion and the failure count.
    pub fn delete_current(&mut self) {
        self.save = None;
        self.outgoing = false;
        self.open_size = 0;
        self.file_size = 0;
        self.countdown = None;
    }

    /// Restart the outgoing transfer at offset zero with a full pacing countdown.
    pub fn reset_outgoing(&mut self) {
        self.outgoing = true;
        self.countdown = Some(SEND_PACING);
        self.file_size = 0;
    }

    /// Whether an outgoing save buffer is available.
    pub fn has_save_data(&self) -> bool {
        self.outgoing && self.save.is_some()
    }

    /// Whether a transfer completed, even if its buffer was discarded.
    pub fn completed(&self) -> bool {
        self.completed
    }

    /// Flags used to unlock the character at cleanup.
    pub fn save_flags(&self) -> u32 {
        self.save_flags
    }

    /// Request an unlock after asking the realm for the character.
    pub fn set_save_flag(&mut self) {
        self.save_flags = 1;
    }

    /// Return only the bytes accumulated so far.
    pub fn accumulated(&self) -> Option<&[u8]> {
        let save = self.save.as_deref()?;
        save.get(..self.open_size as usize)
    }

    /// Replace the buffer and prepare the new save for 0xB3 delivery. An empty save is a
    /// terminal error.
    pub fn save_to_buffer(&mut self, save: &[u8]) -> Result<(), TransferFault> {
        if save.is_empty() {
            return Err(TransferFault::Halt);
        }
        if self.save.is_some() {
            self.delete_current();
        }
        let total = u32::try_from(save.len()).map_err(|_| TransferFault::Halt)?;
        self.accumulate(save, total, 0)?;
        self.reset_outgoing();
        Ok(())
    }

    /// Prepare a negotiated native return. Send one part per eligible flush so even the
    /// largest save can finish before the next periodic snapshot replaces the buffer.
    pub fn save_to_buffer_d2r(&mut self, save: &[u8]) -> Result<(), TransferFault> {
        if !valid_d2r_save_size(save.len()) {
            return Err(TransferFault::Halt);
        }
        self.save_to_buffer(save)?;
        self.countdown = None;
        Ok(())
    }

    /// Record a queued or save send and report whether it requires disconnection.
    pub(crate) fn record_send(&mut self, sent: bool) -> bool {
        crate::egress::flush::record_send(&mut self.failures, sent)
    }

    /// Attempt one paced 0xB3 part. The mode-0 `send` callback reports success.
    pub fn send_save_part(&mut self, send: impl FnOnce(&s2c::SavePart) -> bool) -> SavePartStep {
        if !self.has_save_data() {
            return SavePartStep::Idle;
        }
        if let Some(countdown) = &mut self.countdown {
            if *countdown != 0 {
                *countdown -= 1;
                return SavePartStep::Paced;
            }
            *countdown = SEND_PACING;
        }
        let Some(save) = &self.save else {
            return SavePartStep::Idle;
        };
        let start = self.file_size as usize;
        let length = (self.open_size - self.file_size).min(SAVE_PART_LEN as u32) as usize;
        let part = s2c::SavePart {
            first_part: u8::from(self.file_size == 0),
            save_size: self.open_size,
            data: save[start..start + length].to_vec(),
        };
        let sent = send(&part);
        if self.record_send(sent) {
            self.delete_current();
            return SavePartStep::Disconnect;
        }
        if !sent {
            return SavePartStep::Failed;
        }
        self.file_size += length as u32;
        let last = self.file_size == self.open_size;
        if last {
            self.delete_current();
        }
        SavePartStep::Sent { last }
    }

    /// Drain all save parts for leave, immediate save requests or shutdown.
    pub fn drain(&mut self, mut send: impl FnMut(&s2c::SavePart) -> bool) -> DrainEnd {
        let mut parts = 0;
        while self.has_save_data() {
            match self.send_save_part(&mut send) {
                SavePartStep::Sent { .. } => parts += 1,
                SavePartStep::Disconnect => return DrainEnd::Disconnect { parts },
                SavePartStep::Idle | SavePartStep::Paced | SavePartStep::Failed => {}
            }
        }
        DrainEnd::Sent { parts }
    }
}

/// Check the 0x6C total before appending the client's part with zero save flags.
pub fn receive_uploaded_save(
    transfer: &mut SaveTransfer,
    upload: &c2s::SaveUpload,
) -> Result<bool, TransferFault> {
    if upload.save_size >= UPLOAD_TOTAL_LIMIT {
        return Err(TransferFault::Halt);
    }
    transfer.accumulate(&upload.data, upload.save_size, 0)
}

/// Process one realm delivery. Check `player_data_matches` only after a complete, successful
/// transfer.
pub fn receive_database_character(
    transfer: &mut SaveTransfer,
    part: &[u8],
    total: u16,
    cs_result: i32,
    player_data_matches: bool,
) -> Result<DatabaseDelivery, TransferFault> {
    if total != 0 && !transfer.accumulate(part, u32::from(total), u32::from(cs_result == 0))? {
        return Ok(DatabaseDelivery::Incomplete);
    }
    if cs_result != 0 {
        return Ok(DatabaseDelivery::Disconnect { line: 0x407 });
    }
    if total == 0 {
        return Ok(DatabaseDelivery::Disconnect { line: 0x414 });
    }
    if !player_data_matches {
        return Ok(DatabaseDelivery::Disconnect { line: 0x479 });
    }
    Ok(DatabaseDelivery::Ready { total })
}

/// Split a save into full 0xFF-byte 0x6C parts and one tail, even when the tail is empty. Zero
/// the unused trailer.
pub fn upload_parts(save: &[u8]) -> Vec<c2s::SaveUpload> {
    let total = save.len() as u32;
    let full = save.len() / SAVE_PART_LEN;
    let (body, tail) = save.split_at(full * SAVE_PART_LEN);
    body.chunks(SAVE_PART_LEN)
        .chain(std::iter::once(tail))
        .map(|data| c2s::SaveUpload {
            save_size: total,
            data: data.to_vec(),
            pad_trailer: 0,
        })
        .collect()
}

/// Game settings used to classify malformed 0x6C uploads into 0xB4 (`s2c::SystemError`) refusal
/// codes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadGameSpec<'a> {
    pub char_name: &'a str,
    pub expansion: bool,
    pub hardcore: bool,
    pub difficulty: u8,
    pub ladder: bool,
    pub is_bnet: bool,
}

/// Map save loading failures to connection refusal codes.
pub const LOAD_REFUSAL_CODES: [u32; 27] = [
    0x00, 0x0e, 0x09, 0x0e, 0x09, 0x0e, 0x0e, 0x01, 0x18, 0x17, 0x15, 0x14, 0x13, 0x11, 0x12,
    0x02, 0x03, 0x0b, 0x04, 0x05, 0x07, 0x08, 0x0a, 0x0a, 0x0e, 0x1a, 0x19,
];

/// Rotate the 32-bit sum left by one before adding each byte. Treat checksum bytes `12..16` as
/// zero.
fn save_checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    for (index, &byte) in bytes.iter().enumerate() {
        let value = if (12..16).contains(&index) { 0 } else { byte };
        sum = sum.rotate_left(1).wrapping_add(u32::from(value));
    }
    sum
}

/// Check the save header, character flags and fixed sections for quests, waypoints,
/// introductions, stats and skills. Return the 0xB4 refusal code on failure.
pub fn validate_network_save_header(save: &[u8], spec: &UploadGameSpec<'_>) -> Result<(), u32> {
    const HEADER_LEN: usize = 0x14f;
    const QUEST_LEN: usize = 0x12a;
    const WAYPOINT_LEN: usize = 0x50;
    const INTRO_LEN: usize = 0x34;
    if save.len() < 8 {
        return Err(0x09);
    }
    let magic = u32::from_le_bytes(save[0..4].try_into().unwrap());
    if magic != 0xaa55_aa55 {
        return Err(0x09);
    }
    let version = u32::from_le_bytes(save[4..8].try_into().unwrap());
    if version < 0x5c {
        return Err(0x01);
    }
    if save.len() < HEADER_LEN {
        return Err(LOAD_REFUSAL_CODES[4]); // 0x09
    }
    let stored_checksum = u32::from_le_bytes(save[12..16].try_into().unwrap());
    if save_checksum(save) != stored_checksum {
        return Err(LOAD_REFUSAL_CODES[6]); // 0x0e
    }
    let declared_size = u32::from_le_bytes(save[8..12].try_into().unwrap());
    if save.len() as u32 != declared_size {
        return Err(LOAD_REFUSAL_CODES[5]); // 0x0e
    }
    if !(0x5c..=0x60).contains(&version) {
        return Err(LOAD_REFUSAL_CODES[7]); // 0x01
    }
    let raw_name = &save[0x14..0x24];
    let nul_pos = raw_name[..15].iter().position(|&b| b == 0).unwrap_or(15);
    let saved_name = std::str::from_utf8(&raw_name[..nul_pos]).unwrap_or("");
    if !saved_name.eq_ignore_ascii_case(spec.char_name) {
        return Err(LOAD_REFUSAL_CODES[7]); // 0x01
    }
    let status = u16::from_le_bytes(save[0x24..0x26].try_into().unwrap());
    let save_expansion = (status & 0x20) != 0;
    if save_expansion && !spec.expansion {
        return Err(LOAD_REFUSAL_CODES[8]); // 0x18
    }
    if !save_expansion && spec.expansion {
        return Err(LOAD_REFUSAL_CODES[9]); // 0x17
    }
    if spec.is_bnet {
        let save_ladder = (status & 0x40) != 0;
        if save_ladder && !spec.ladder {
            return Err(LOAD_REFUSAL_CODES[0x19]); // 0x1a
        }
        if !save_ladder && spec.ladder {
            return Err(LOAD_REFUSAL_CODES[0x1a]); // 0x19
        }
    }
    if (status & 0x04) != 0 {
        if (status & 0x08) != 0 {
            return Err(LOAD_REFUSAL_CODES[10]); // 0x15 dead hardcore
        }
        if !spec.hardcore {
            return Err(LOAD_REFUSAL_CODES[11]); // 0x14 HC char in SC game
        }
    } else if spec.hardcore {
        return Err(LOAD_REFUSAL_CODES[12]); // 0x13 SC char in HC game
    }
    let title = i32::from((status & 0x1f00) >> 8);
    if spec.difficulty > 1 {
        if (save_expansion && title < 10) || title < 8 {
            return Err(LOAD_REFUSAL_CODES[14]); // 0x12 Hell title
        }
    } else if spec.difficulty > 0 && ((save_expansion && title < 5) || title < 4) {
        return Err(LOAD_REFUSAL_CODES[13]); // 0x11 Nightmare title
    }
    if save[0x28] > 7 {
        return Err(LOAD_REFUSAL_CODES[4]); // 0x09
    }
    if (status & 1) != 0 {
        return if save.len() == HEADER_LEN {
            Ok(())
        } else {
            Err(LOAD_REFUSAL_CODES[2]) // 0x09
        };
    }
    let quest_pos = HEADER_LEN;
    if quest_pos + QUEST_LEN > save.len()
        || u32::from_le_bytes(save[quest_pos..quest_pos + 4].try_into().unwrap()) != 0x216f_6f57
        || u32::from_le_bytes(save[quest_pos + 4..quest_pos + 8].try_into().unwrap()) != 6
    {
        return Err(LOAD_REFUSAL_CODES[0x0f]); // 0x02
    }
    let wp_pos = quest_pos + QUEST_LEN;
    if wp_pos + WAYPOINT_LEN > save.len()
        || u16::from_le_bytes(save[wp_pos..wp_pos + 2].try_into().unwrap()) != 0x5357
    {
        return Err(LOAD_REFUSAL_CODES[0x10]); // 0x03
    }
    for act in 0..3 {
        let entry = wp_pos + 8 + act * 0x18;
        let sig = u16::from_le_bytes(save[entry..entry + 2].try_into().unwrap());
        if !matches!(sig, 0 | 0x101 | 0x102) {
            return Err(LOAD_REFUSAL_CODES[0x10]); // 0x03
        }
    }
    let intro_pos = wp_pos + WAYPOINT_LEN;
    if intro_pos + INTRO_LEN > save.len()
        || u16::from_le_bytes(save[intro_pos..intro_pos + 2].try_into().unwrap()) != 0x7701
    {
        return Err(LOAD_REFUSAL_CODES[0x11]); // 0x0b
    }
    let stats_pos = intro_pos + INTRO_LEN;
    if stats_pos + 2 > save.len()
        || u16::from_le_bytes(save[stats_pos..stats_pos + 2].try_into().unwrap()) != 0x6667
    {
        return Err(LOAD_REFUSAL_CODES[0x12]); // 0x04
    }
    Ok(())
}

/// Socket policy after a character delivery failure or JoinAct refusal. Dedicated hosts close
/// the connection and ban the address. Client-hosted games leave the socket open until the peer
/// closes it, the host explicitly disconnects it or the idle timeout expires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisconnectCallbackPolicy {
    /// Default for dedicated servers.
    HackListEnabled,
    /// Used by client-hosted LAN, open Battle.net and single-player games.
    HackListDisabled,
}

/// Socket action after disconnect cleanup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisconnectSocketAction {
    /// Close immediately without setting `SO_LINGER`, then ban the IP address.
    CloseImmediateAndBan,
    /// Wait for peer EOF, explicit disconnection or idle timeout.
    LingerOpen,
}

/// Determine socket lifetime after a disconnect callback or 0xB4 JoinAct refusal.
pub const fn disconnect_callback_socket_action(
    policy: DisconnectCallbackPolicy,
) -> DisconnectSocketAction {
    match policy {
        DisconnectCallbackPolicy::HackListEnabled => DisconnectSocketAction::CloseImmediateAndBan,
        DisconnectCallbackPolicy::HackListDisabled => DisconnectSocketAction::LingerOpen,
    }
}

/// Prefix the save with a 16-bit total length including the header. The realm receives the
/// whole packet in one call without a reply.
pub fn realm_save_packet(save: &[u8]) -> Vec<u8> {
    let header = (save.len() as u32).wrapping_add(2) as u16;
    let mut packet = Vec::with_capacity(save.len() + 2);
    packet.extend_from_slice(&header.to_le_bytes());
    packet.extend_from_slice(save);
    packet
}

/// Extract the declared body for the realm store. Reject truncated packets and bodies of 0x30
/// bytes or fewer.
pub fn realm_save_body(packet: &[u8]) -> Option<&[u8]> {
    let header = packet.first_chunk::<2>()?;
    let total = usize::from(u16::from_le_bytes(*header));
    if total < 2 + REALM_SAVE_MIN_BODY {
        return None;
    }
    packet.get(2..total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_gs::d2gs_messages::{ClientMessage, ServerMessage};

    fn save(len: usize) -> Vec<u8> {
        (0..len).map(|index| (index * 7 + 3) as u8).collect()
    }

    #[test]
    fn client_upload_parts_follow_message_sizes() {
        // Full 0xFF-byte parts precede the remainder.
        for (len, sizes) in [
            (0x14f_usize, vec![255_usize, 0x14f - 255]),
            (765, vec![255, 255, 255, 0]),
            (100, vec![100]),
            (1000, vec![255, 255, 255, 235]),
        ] {
            let bytes = save(len);
            let parts = upload_parts(&bytes);
            assert_eq!(
                parts.iter().map(|part| part.data.len()).collect::<Vec<_>>(),
                sizes
            );
            assert!(parts.iter().all(|part| part.save_size == len as u32));
            assert_eq!(parts.concat_data(), bytes);
            // The full frame is 0x106 bytes and the tail frame size + 7.
            for part in &parts {
                let frame = ClientMessage::SaveUpload(part.clone()).encode();
                assert_eq!(frame.len(), part.data.len() + 7);
                assert_eq!(&frame[..2], &[0x6c, part.data.len() as u8]);
                assert_eq!(frame[2..6], (len as u32).to_le_bytes());
            }
        }
    }

    trait ConcatData {
        fn concat_data(&self) -> Vec<u8>;
    }

    impl ConcatData for Vec<c2s::SaveUpload> {
        fn concat_data(&self) -> Vec<u8> {
            self.iter().flat_map(|part| part.data.clone()).collect()
        }
    }

    #[test]
    fn uploaded_parts_complete_once_and_an_empty_tail_completes_again() {
        let bytes = save(765);
        let mut transfer = SaveTransfer::default();
        let parts = upload_parts(&bytes);
        let completions: Vec<bool> = parts
            .iter()
            .map(|part| receive_uploaded_save(&mut transfer, part).unwrap())
            .collect();
        // The third full part reaches the total; the empty tail finds it complete again.
        assert_eq!(completions, [false, false, true, true]);
        assert!(transfer.completed());
        assert_eq!(transfer.accumulated(), Some(bytes.as_slice()));
        // A received save is not an outgoing save file.
        assert!(!transfer.has_save_data());
        assert_eq!(transfer.save_flags(), 0);
    }

    #[test]
    fn upload_guards_halt_or_refuse_where_the_server_cannot_continue() {
        // A total of 0x2000 or more halts before accumulation.
        let mut transfer = SaveTransfer::default();
        let upload = c2s::SaveUpload {
            save_size: 0x2000,
            data: vec![1; 4],
            pad_trailer: 0,
        };
        assert_eq!(
            receive_uploaded_save(&mut transfer, &upload),
            Err(TransferFault::Halt)
        );
        // A part larger than its own total halts after the allocation.
        let mut transfer = SaveTransfer::default();
        assert_eq!(transfer.accumulate(&[0; 10], 9, 0), Err(TransferFault::Halt));
        // A completed 100-byte save followed by a part announcing a larger total passes the
        // signed check but ends past the 100-byte allocation.
        let mut transfer = SaveTransfer::default();
        assert_eq!(transfer.accumulate(&save(100), 100, 1), Ok(true));
        assert_eq!(
            transfer.accumulate(&[0; 10], 200, 0),
            Err(TransferFault::OutOfBounds)
        );
        // The same follow-up within the old total halts.
        let mut transfer = SaveTransfer::default();
        assert_eq!(transfer.accumulate(&save(100), 100, 1), Ok(true));
        assert_eq!(transfer.accumulate(&[0; 10], 105, 0), Err(TransferFault::Halt));
        // The check is signed: a total at or above 2^31 always halts.
        let mut transfer = SaveTransfer::default();
        assert_eq!(
            transfer.accumulate(&[], 0x8000_0000, 0),
            Err(TransferFault::Halt)
        );
    }

    #[test]
    fn d2r_checkpoint_finishes_once_before_the_next_snapshot() {
        let bytes = save(open_game::D2R_UPLOAD_LIMIT as usize - 1);
        let mut transfer = SaveTransfer::default();
        // The socket worker hands the application the entire validated upload at JoinAct.
        assert_eq!(transfer.accumulate(&bytes, bytes.len() as u32, 0), Ok(true));
        assert_eq!(transfer.accumulated(), Some(bytes.as_slice()));
        assert!(!transfer.has_save_data());

        transfer.save_to_buffer_d2r(&bytes).unwrap();
        let mut receiver = open_game::ReturnAssembler::new_d2r();
        let mut parts = 0;
        for _ in 0..crate::session::PERIODIC_SAVE_FRAMES {
            let mut complete = None;
            let step = transfer.send_save_part(|part| {
                assert_eq!(part.first_part, u8::from(parts == 0));
                assert_eq!(part.save_size as usize, bytes.len());
                parts += 1;
                complete = receiver.push(part).unwrap();
                true
            });
            assert_eq!(step, SavePartStep::Sent { last: complete.is_some() });
            if let Some(returned) = complete {
                assert_eq!(returned, bytes);
                break;
            }
        }
        assert_eq!(parts, bytes.len().div_ceil(SAVE_PART_LEN));
        assert!(!receiver.in_progress());
        assert_eq!(transfer.send_save_part(|_| unreachable!()), SavePartStep::Idle);
    }

    #[test]
    fn d2r_drain_restarts_at_the_first_part_and_checks_size_before_replacement() {
        let mut transfer = SaveTransfer::default();
        let mut receiver = open_game::ReturnAssembler::new_d2r();
        transfer.save_to_buffer_d2r(&save(8192)).unwrap();
        assert_eq!(
            transfer.send_save_part(|part| {
                assert_eq!(receiver.push(part), Ok(None));
                true
            }),
            SavePartStep::Sent { last: false }
        );
        // A terminal snapshot replaces the partial checkpoint. An exact multiple of 255
        // has a final empty upload part, but no empty return part.
        let bytes = save(258 * SAVE_PART_LEN);
        transfer.save_to_buffer_d2r(&bytes).unwrap();
        for invalid in [vec![], vec![0; open_game::D2R_UPLOAD_LIMIT as usize]] {
            assert_eq!(transfer.save_to_buffer_d2r(&invalid), Err(TransferFault::Halt));
        }
        let mut returned = None;
        let end = transfer.drain(|part| {
            assert!(returned.is_none());
            returned = receiver.push(part).unwrap();
            true
        });
        assert_eq!(end, DrainEnd::Sent { parts: 258 });
        assert_eq!(returned.as_deref(), Some(bytes.as_slice()));
        assert_eq!(transfer.drain(|_| unreachable!()), DrainEnd::Sent { parts: 0 });

        transfer.save_to_buffer(&bytes[..1]).unwrap();
        assert_eq!(transfer.send_save_part(|_| unreachable!()), SavePartStep::Paced);
    }

    #[test]
    fn save_file_parts_are_paced_255_bytes_with_first_flag_and_total() {
        let bytes = save(600);
        let mut transfer = SaveTransfer::default();
        transfer.save_to_buffer(&bytes).unwrap();
        assert!(transfer.has_save_data());
        let mut sent = Vec::new();
        let mut steps = Vec::new();
        // Per-frame flushes: the reset countdown skips five calls before each part.
        for _ in 0..18 {
            steps.push(transfer.send_save_part(|part| {
                sent.push(part.clone());
                true
            }));
        }
        let expected_steps: Vec<SavePartStep> = [
            vec![SavePartStep::Paced; 5],
            vec![SavePartStep::Sent { last: false }],
            vec![SavePartStep::Paced; 5],
            vec![SavePartStep::Sent { last: false }],
            vec![SavePartStep::Paced; 5],
            vec![SavePartStep::Sent { last: true }],
        ]
        .concat();
        assert_eq!(steps, expected_steps);
        assert_eq!(
            sent.iter()
                .map(|part| (part.first_part, part.save_size, part.data.len()))
                .collect::<Vec<_>>(),
            [(1, 600, 255), (0, 600, 255), (0, 600, 90)]
        );
        assert_eq!(
            sent.iter().flat_map(|part| part.data.clone()).collect::<Vec<_>>(),
            bytes
        );
        assert!(!transfer.has_save_data());
        assert_eq!(transfer.send_save_part(|_| unreachable!()), SavePartStep::Idle);
        // The 0xB3 frame: id, length byte, first flag, u32 total, data (size + 7 bytes).
        let frame = ServerMessage::SavePart(sent[2].clone()).encode();
        assert_eq!(frame.len(), 97);
        assert_eq!(&frame[..7], &[0xb3, 90, 0, 0x58, 0x02, 0, 0]);
    }

    #[test]
    fn three_consecutive_send_failures_delete_the_save_and_disconnect() {
        let bytes = save(600);
        let mut transfer = SaveTransfer::default();
        transfer.save_to_buffer(&bytes).unwrap();
        let mut outcomes = [true, false, false, true, false, false, false].into_iter();
        let mut parts = Vec::new();
        let end = transfer.drain(|part| {
            parts.push((part.first_part, part.data.len()));
            outcomes.next().unwrap()
        });
        // A success resets the failure count; the part is resent from the same offset.
        assert_eq!(
            parts,
            [(1, 255), (0, 255), (0, 255), (0, 255), (0, 90), (0, 90), (0, 90)]
        );
        assert_eq!(end, DrainEnd::Disconnect { parts: 2 });
        assert!(!transfer.has_save_data());
        assert_eq!(transfer.accumulated(), None);
    }

    #[test]
    fn a_new_save_replaces_an_unsent_one_and_restarts_at_the_first_part() {
        let mut transfer = SaveTransfer::default();
        transfer.save_to_buffer(&save(600)).unwrap();
        for _ in 0..6 {
            transfer.send_save_part(|_| true);
        }
        let newer = save(300);
        transfer.save_to_buffer(&newer).unwrap();
        let mut sent = Vec::new();
        assert_eq!(
            transfer.drain(|part| {
                sent.push(part.clone());
                true
            }),
            DrainEnd::Sent { parts: 2 }
        );
        assert_eq!(sent[0].first_part, 1);
        assert_eq!(sent[0].save_size, 300);
        assert_eq!(sent.concat_parts(), newer);
    }

    trait ConcatParts {
        fn concat_parts(&self) -> Vec<u8>;
    }

    impl ConcatParts for Vec<s2c::SavePart> {
        fn concat_parts(&self) -> Vec<u8> {
            self.iter().flat_map(|part| part.data.clone()).collect()
        }
    }

    #[test]
    fn database_delivery_accumulates_parts_then_advances_or_disconnects() {
        let bytes = save(700);
        let mut transfer = SaveTransfer::default();
        transfer.set_save_flag();
        let mut dispositions = Vec::new();
        for part in bytes.chunks(300) {
            dispositions.push(
                receive_database_character(&mut transfer, part, 700, 0, true).unwrap(),
            );
        }
        assert_eq!(
            dispositions,
            [
                DatabaseDelivery::Incomplete,
                DatabaseDelivery::Incomplete,
                DatabaseDelivery::Ready { total: 700 }
            ]
        );
        assert_eq!(transfer.accumulated(), Some(bytes.as_slice()));
        assert_eq!(transfer.save_flags(), 1);

        // A realm error is only acted on once its parts are complete.
        let mut transfer = SaveTransfer::default();
        assert_eq!(
            receive_database_character(&mut transfer, &bytes[..300], 700, 2, true),
            Ok(DatabaseDelivery::Incomplete)
        );
        assert_eq!(
            receive_database_character(&mut transfer, &bytes[300..], 700, 2, true),
            Ok(DatabaseDelivery::Disconnect { line: 0x407 })
        );
        assert_eq!(transfer.save_flags(), 0);
        // The adapter's refusal: no bytes and a nonzero result.
        let mut transfer = SaveTransfer::default();
        transfer.set_save_flag();
        assert_eq!(
            receive_database_character(&mut transfer, &[], 0, 1, true),
            Ok(DatabaseDelivery::Disconnect { line: 0x407 })
        );
        assert_eq!(transfer.save_flags(), 1, "an empty delivery keeps dwSave");
        assert_eq!(
            receive_database_character(&mut SaveTransfer::default(), &[], 0, 0, true),
            Ok(DatabaseDelivery::Disconnect { line: 0x414 })
        );
        assert_eq!(
            receive_database_character(&mut SaveTransfer::default(), &bytes, 700, 0, false),
            Ok(DatabaseDelivery::Disconnect { line: 0x479 })
        );
    }

    #[test]
    fn realm_save_envelope_prefixes_size_plus_two_and_the_adapter_minimum() {
        let bytes = save(0x31);
        let packet = realm_save_packet(&bytes);
        assert_eq!(&packet[..2], &[0x33, 0]);
        assert_eq!(realm_save_body(&packet), Some(bytes.as_slice()));
        assert_eq!(realm_save_body(&realm_save_packet(&save(0x30))), None);
        let large = save(0x1fff);
        assert_eq!(realm_save_body(&realm_save_packet(&large)), Some(large.as_slice()));
    }

    #[test]
    fn malformed_network_save_uploads_map_to_expected_refusal_codes() {
        let spec = UploadGameSpec {
            char_name: "Amazon",
            expansion: true,
            hardcore: false,
            difficulty: 0,
            ladder: false,
            is_bnet: false,
        };
        let make_valid = || {
            let mut buf = vec![0u8; 0x14f + 0x12a + 0x50 + 0x34 + 2];
            buf[0..4].copy_from_slice(&0xaa55_aa55u32.to_le_bytes());
            buf[4..8].copy_from_slice(&0x60u32.to_le_bytes());
            let len = buf.len() as u32;
            buf[8..12].copy_from_slice(&len.to_le_bytes());
            buf[0x14..0x1a].copy_from_slice(b"Amazon");
            buf[0x24..0x26].copy_from_slice(&0x0020u16.to_le_bytes());
            buf[0x28] = 0;
            let q = 0x14f;
            buf[q..q + 4].copy_from_slice(&0x216f_6f57u32.to_le_bytes());
            buf[q + 4..q + 8].copy_from_slice(&6u32.to_le_bytes());
            let w = q + 0x12a;
            buf[w..w + 2].copy_from_slice(&0x5357u16.to_le_bytes());
            for act in 0..3 {
                let e = w + 8 + act * 0x18;
                buf[e..e + 2].copy_from_slice(&0x102u16.to_le_bytes());
            }
            let i = w + 0x50;
            buf[i..i + 2].copy_from_slice(&0x7701u16.to_le_bytes());
            let s = i + 0x34;
            buf[s..s + 2].copy_from_slice(&0x6667u16.to_le_bytes());
            let sum = save_checksum(&buf);
            buf[12..16].copy_from_slice(&sum.to_le_bytes());
            buf
        };
        let reseal = |buf: &mut [u8]| {
            let len = buf.len() as u32;
            buf[8..12].copy_from_slice(&len.to_le_bytes());
            let sum = save_checksum(buf);
            buf[12..16].copy_from_slice(&sum.to_le_bytes());
        };

        assert_eq!(validate_network_save_header(&make_valid(), &spec), Ok(()));
        assert_eq!(validate_network_save_header(&[0; 4], &spec), Err(0x09));
        let mut bad_magic = make_valid();
        bad_magic[0] = 0;
        assert_eq!(validate_network_save_header(&bad_magic, &spec), Err(0x09));
        assert_eq!(validate_network_save_header(&make_valid()[..0x80], &spec), Err(0x09));
        let mut bad_sum = make_valid();
        bad_sum[12] ^= 1;
        assert_eq!(validate_network_save_header(&bad_sum, &spec), Err(0x0e));
        let mut bad_size = make_valid();
        bad_size[8..12].copy_from_slice(&999u32.to_le_bytes());
        let sum = save_checksum(&bad_size);
        bad_size[12..16].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(validate_network_save_header(&bad_size, &spec), Err(0x0e));
        let mut bad_name = make_valid();
        bad_name[0x14..0x1a].copy_from_slice(b"Others");
        reseal(&mut bad_name);
        assert_eq!(validate_network_save_header(&bad_name, &spec), Err(0x01));
        let mut classic = make_valid();
        classic[0x24..0x26].copy_from_slice(&0x0000u16.to_le_bytes());
        reseal(&mut classic);
        assert_eq!(validate_network_save_header(&classic, &spec), Err(0x17));
        let classic_spec = UploadGameSpec { expansion: false, ..spec.clone() };
        assert_eq!(validate_network_save_header(&make_valid(), &classic_spec), Err(0x18));
        let mut hc_dead = make_valid();
        hc_dead[0x24..0x26].copy_from_slice(&0x002cu16.to_le_bytes());
        reseal(&mut hc_dead);
        assert_eq!(validate_network_save_header(&hc_dead, &spec), Err(0x15));
        let mut hc_alive = make_valid();
        hc_alive[0x24..0x26].copy_from_slice(&0x0024u16.to_le_bytes());
        reseal(&mut hc_alive);
        assert_eq!(validate_network_save_header(&hc_alive, &spec), Err(0x14));
        let hc_spec = UploadGameSpec { hardcore: true, ..spec.clone() };
        assert_eq!(validate_network_save_header(&make_valid(), &hc_spec), Err(0x13));
        let nm_spec = UploadGameSpec { difficulty: 1, ..spec.clone() };
        assert_eq!(validate_network_save_header(&make_valid(), &nm_spec), Err(0x11));
        let hell_spec = UploadGameSpec { difficulty: 2, ..spec.clone() };
        assert_eq!(validate_network_save_header(&make_valid(), &hell_spec), Err(0x12));
        let mut bad_quest = make_valid();
        bad_quest[0x14f] ^= 0xff;
        reseal(&mut bad_quest);
        assert_eq!(validate_network_save_header(&bad_quest, &spec), Err(0x02));
        let mut bad_wp = make_valid();
        bad_wp[0x14f + 0x12a] ^= 0xff;
        reseal(&mut bad_wp);
        assert_eq!(validate_network_save_header(&bad_wp, &spec), Err(0x03));
        let mut bad_intro = make_valid();
        bad_intro[0x14f + 0x12a + 0x50] ^= 0xff;
        reseal(&mut bad_intro);
        assert_eq!(validate_network_save_header(&bad_intro, &spec), Err(0x0b));
        let mut bad_stats = make_valid();
        bad_stats[0x14f + 0x12a + 0x50 + 0x34] ^= 0xff;
        reseal(&mut bad_stats);
        assert_eq!(validate_network_save_header(&bad_stats, &spec), Err(0x04));
    }

    #[test]
    fn disconnect_callback_socket_action_matches_qserver_hack_flag() {
        assert_eq!(
            disconnect_callback_socket_action(DisconnectCallbackPolicy::HackListEnabled),
            DisconnectSocketAction::CloseImmediateAndBan
        );
        assert_eq!(
            disconnect_callback_socket_action(DisconnectCallbackPolicy::HackListDisabled),
            DisconnectSocketAction::LingerOpen
        );
    }
}
