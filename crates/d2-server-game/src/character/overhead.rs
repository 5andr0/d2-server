use std::num::NonZeroU32;

use crate::multi_peer::Peer;
use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

use super::PLAYER_UNIT_TYPE;

const MAX_TEXT_BYTES: usize = 255;
const MAX_TIMED_BYTES: usize = 254;
const BASE_FRAMES: u32 = 125;
const FRAMES_PER_BYTE: u32 = 8;

pub(super) struct CheckedOverhead<'a> {
    text: &'a [u8],
    language: u8,
}

pub(super) fn check_overhead(packet: &c2s::OverheadMessage) -> Option<CheckedOverhead<'_>> {
    let text = packet.message.as_slice();
    if packet.chat_type != 0
        || !packet.target.is_empty()
        || !packet.extra.is_empty()
        || !(1..=MAX_TEXT_BYTES).contains(&text.len())
        || text.iter().any(|&byte| matches!(byte, 0 | 0xff))
    {
        return None;
    }
    Some(CheckedOverhead {
        text,
        language: packet.language,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct OverheadView<'a> {
    pub(super) text: &'a [u8],
    pub(super) language: u8,
    pub(super) revision: u32,
}

struct TimedText {
    text: Vec<u8>,
    language: u8,
    armed_at: u32,
    duration: u32,
}

impl TimedText {
    fn new(frame: u32, message: CheckedOverhead<'_>) -> Self {
        Self {
            text: message.text.to_vec(),
            language: message.language,
            // The ingress arm precedes the game frame increment.
            armed_at: frame.wrapping_sub(1),
            duration: BASE_FRAMES
                + FRAMES_PER_BYTE * message.text.len().min(MAX_TIMED_BYTES) as u32,
        }
    }

    fn expired(&self, frame: u32) -> bool {
        frame.wrapping_sub(self.armed_at) >= self.duration
    }

    fn view(&self) -> OverheadView<'_> {
        OverheadView {
            text: &self.text,
            language: self.language,
            revision: self.armed_at,
        }
    }
}

struct LiveText {
    author: Peer,
    timed: TimedText,
}

/// The loaded scalar owner owns both its text and its publication state.
#[derive(Default)]
pub(super) struct ScalarOverhead {
    active: Option<ScalarText>,
    clear_owed: bool,
}

struct ScalarText {
    timed: TimedText,
    shown: bool,
}

impl ScalarOverhead {
    /// Stage the last valid replacement before expiry and try at most one owner record.
    /// A failed reservation leaves any prior publication owed a clear.
    pub(super) fn advance(
        &mut self,
        frame: u32,
        unit_id: NonZeroU32,
        commands: &[ClientMessage],
        mut try_queue: impl FnMut(ServerMessage) -> bool,
    ) {
        let replacement = commands.iter().rev().find_map(|command| {
            let ClientMessage::OverheadMessage(packet) = command else {
                return None;
            };
            check_overhead(packet)
        });
        if let Some(replacement) = replacement {
            self.active = Some(ScalarText {
                timed: TimedText::new(frame, replacement),
                shown: false,
            });
        } else if self
            .active
            .as_ref()
            .is_some_and(|text| text.timed.expired(frame))
        {
            self.active = None;
        }

        let unit_id = unit_id.get();
        if let Some(text) = &mut self.active {
            let view = text.timed.view();
            if !text.shown
                && try_queue(ServerMessage::Chat(s2c::Chat {
                    chat_type: 5,
                    language: view.language,
                    unit_type: PLAYER_UNIT_TYPE,
                    unit_id,
                    message: view.text.to_vec(),
                    ..Default::default()
                }))
            {
                text.shown = true;
                self.clear_owed = true;
            }
        } else if self.clear_owed
            && try_queue(ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id,
            }))
        {
            self.clear_owed = false;
        }
    }
}

#[derive(Default)]
pub(super) struct Overhead {
    staged: Option<(u32, [Option<LiveText>; 2])>,
    active: [Option<LiveText>; 2],
}

impl Overhead {
    /// Stage the last valid command per seat for this accepted frame.
    pub(super) fn stage(&mut self, frame: u32, commands: [Option<(Peer, CheckedOverhead<'_>)>; 2]) {
        self.staged = Some((
            frame,
            commands.map(|command| {
                command.map(|(author, message)| LiveText {
                    author,
                    timed: TimedText::new(frame, message),
                })
            }),
        ));
    }

    /// Apply replacements before expiry, using the surviving written-ready cohort.
    pub(super) fn commit(
        &mut self,
        frame: u32,
        ready: [Option<Peer>; 2],
    ) -> [Option<OverheadView<'_>>; 2] {
        let staged = self
            .staged
            .take()
            .filter(|(staged_frame, _)| *staged_frame == frame)
            .map(|(_, slots)| slots)
            .unwrap_or_default();
        for ((active, next), author) in self.active.iter_mut().zip(staged).zip(ready) {
            if let Some(next) = next.filter(|text| Some(text.author) == author) {
                *active = Some(next);
            } else if active
                .as_ref()
                .is_some_and(|text| Some(text.author) != author || text.timed.expired(frame))
            {
                *active = None;
            }
        }
        self.active
            .each_ref()
            .map(|slot| slot.as_ref().map(|text| text.timed.view()))
    }
}

#[cfg(test)]
mod tests {
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    use super::*;

    const OWN_CLEAR: [u8; 6] = [0x76, 0, 1, 0, 0, 0];
    const OWN_TEXT: [u8; 13] = [0x26, 5, 3, 0, 1, 0, 0, 0, 0, 0, 0, b'A', 0];

    fn text(value: u8) -> ClientMessage {
        ClientMessage::OverheadMessage(c2s::OverheadMessage {
            language: 3,
            message: vec![value],
            ..Default::default()
        })
    }

    fn scalar_turn(
        state: &mut ScalarOverhead,
        frame: u32,
        commands: &[ClientMessage],
        room: bool,
    ) -> Option<Vec<u8>> {
        let mut output = None;
        state.advance(frame, NonZeroU32::MIN, commands, |message| {
            if room {
                assert!(output.replace(message.encode()).is_none());
            }
            room
        });
        output
    }

    #[test]
    fn scalar_overhead_retries_live_text_and_one_owed_clear_across_wrap() {
        let mut state = ScalarOverhead::default();
        let started = u32::MAX - 5;
        let due = started.wrapping_add(132);
        assert!(scalar_turn(&mut state, started, &[text(b'A')], false).is_none());
        assert_eq!(
            scalar_turn(&mut state, started + 1, &[], true).as_deref(),
            Some(OWN_TEXT.as_slice())
        );
        assert!(scalar_turn(&mut state, due - 1, &[], true).is_none());
        assert!(scalar_turn(&mut state, due, &[], false).is_none());
        assert_eq!(
            scalar_turn(&mut state, due + 1, &[], true).as_deref(),
            Some(OWN_CLEAR.as_slice())
        );
        assert!(scalar_turn(&mut state, due + 2, &[], true).is_none());

        // A saturated clear can remain owed after the 32-bit frame label wraps
        // all the way back. An unrelated replacement still needs its own show.
        let restarted = due + 3;
        let restarted_due = restarted + 132;
        assert_eq!(
            scalar_turn(&mut state, restarted, &[text(b'A')], true).as_deref(),
            Some(OWN_TEXT.as_slice())
        );
        assert!(scalar_turn(&mut state, restarted_due, &[], false).is_none());
        let replacement_text = [0x26, 5, 3, 0, 1, 0, 0, 0, 0, 0, 0, b'B', 0];
        assert_eq!(
            scalar_turn(&mut state, restarted, &[text(b'B')], true).as_deref(),
            Some(replacement_text.as_slice())
        );
        assert!(scalar_turn(&mut state, restarted + 1, &[], true).is_none());
        assert_eq!(
            scalar_turn(&mut state, restarted_due, &[], true).as_deref(),
            Some(OWN_CLEAR.as_slice())
        );
        assert!(scalar_turn(&mut state, restarted_due + 1, &[], true).is_none());
    }

    #[test]
    fn scalar_overhead_clears_the_old_display_after_an_unseen_replacement_expires() {
        let mut state = ScalarOverhead::default();
        let started = 10;
        let replacement = started + 132;
        let due = replacement + 132;
        assert_eq!(
            scalar_turn(&mut state, started, &[text(b'A')], true).as_deref(),
            Some(OWN_TEXT.as_slice())
        );
        assert!(scalar_turn(&mut state, replacement, &[text(b'B'), text(0xff)], false).is_none());
        assert!(scalar_turn(&mut state, due - 1, &[], false).is_none());
        assert_eq!(
            scalar_turn(&mut state, due, &[], true).as_deref(),
            Some(OWN_CLEAR.as_slice())
        );
        assert!(scalar_turn(&mut state, due + 1, &[], true).is_none());

        // No clear is owed when the owner never received its initial display.
        let unpublished = due + 2;
        assert!(scalar_turn(&mut state, unpublished, &[text(b'A')], false).is_none());
        assert!(scalar_turn(&mut state, unpublished + 132, &[], true).is_none());
    }

    #[test]
    fn replacement_crosses_wrap_and_expires_at_the_current_deadline() {
        let author = Peer {
            identity: PeerIdentity(1),
            connection: ConnectionId(7),
        };
        let replacement_author = Peer {
            connection: ConnectionId(8),
            ..author
        };
        let sibling = Peer {
            identity: PeerIdentity(2),
            connection: ConnectionId(9),
        };
        let mut state = Overhead::default();
        let ready = [Some(author), Some(sibling)];

        let first = c2s::OverheadMessage {
            message: b"A".to_vec(),
            ..Default::default()
        };
        let mut replacement = c2s::OverheadMessage {
            language: 0xff,
            message: vec![b'B'; 255],
            ..Default::default()
        };
        replacement.message[254] = 0xfe;

        assert!(check_overhead(&c2s::OverheadMessage::default()).is_none());
        for invalid in [
            c2s::OverheadMessage {
                chat_type: 1,
                ..first.clone()
            },
            c2s::OverheadMessage {
                target: b"peer".to_vec(),
                ..first.clone()
            },
            c2s::OverheadMessage {
                extra: vec![1],
                ..first.clone()
            },
            c2s::OverheadMessage {
                message: vec![b'A'; 256],
                ..first.clone()
            },
            c2s::OverheadMessage {
                message: vec![0],
                ..first.clone()
            },
            c2s::OverheadMessage {
                message: vec![0xff],
                ..first.clone()
            },
        ] {
            assert!(check_overhead(&invalid).is_none());
        }

        let started = u32::MAX - 130;
        let first_view = Some(OverheadView {
            text: b"A",
            language: 0,
            revision: u32::MAX - 131,
        });
        state.stage(
            started,
            [
                Some((author, check_overhead(&first).unwrap())),
                Some((sibling, check_overhead(&first).unwrap())),
            ],
        );
        assert_eq!(state.commit(started, ready), [first_view, first_view]);
        assert_eq!(state.commit(0, ready), [first_view, first_view]);

        // The one-byte text would expire at frame 1. Its replacement keeps all
        // 255 bytes and starts a bounded 2,157-frame lifetime at frame 0.
        state.stage(
            1,
            [Some((author, check_overhead(&replacement).unwrap())), None],
        );
        let held = Some(OverheadView {
            text: &replacement.message,
            language: 0xff,
            revision: 0,
        });
        assert_eq!(state.commit(1, ready), [held, None]);
        assert_eq!(state.commit(2, ready), [held, None]);
        assert_eq!(state.commit(2156, ready), [held, None]);
        assert_eq!(state.commit(2157, ready), [None, None]);
        assert_eq!(state.commit(2158, ready), [None, None]);

        state.stage(
            2159,
            [Some((author, check_overhead(&first).unwrap())), None],
        );
        assert!(state.commit(2159, ready)[0].is_some());
        state.stage(
            2160,
            [Some((author, check_overhead(&first).unwrap())), None],
        );
        assert_eq!(
            state.commit(2160, [Some(replacement_author), None]),
            [None, None]
        );
        assert_eq!(
            state.commit(2161, [Some(replacement_author), None]),
            [None, None]
        );
    }
}
