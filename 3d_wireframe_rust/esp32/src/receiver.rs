//! Passive DepthAI SPI message consumer: GET_SIZE -> GET_MESSAGE -> chunks -> POP.

use crate::protocol::{
    Command, DecodeError, PACKET_SIZE, PAYLOAD_SIZE, decode_packet, encode_command,
};
use crate::stats::{AbortKind, FirstFrame, Stats};

pub const HANDSHAKE_TIMEOUT_MS: u32 = 250;
pub const NO_MESSAGE_SIZE: u32 = 0xFFFF_FFFF;

/// Small hardware seam for the SPI receiver state machine.
pub trait SpiXfer {
    /// Full-duplex 256-byte transfer. Returns false on a transport failure.
    fn transfer(&mut self, tx: &[u8; PACKET_SIZE], rx: &mut [u8; PACKET_SIZE]) -> bool;
    /// Wait for the active-low handshake line, bounded by `timeout_ms`.
    fn wait_handshake(&mut self, timeout_ms: u32) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    NoMessage,
    Completed { first_frame: Option<FirstFrame> },
    Aborted,
}

enum ReceiveError {
    Timeout,
    Crc,
    Protocol,
}

impl ReceiveError {
    fn abort_kind(&self) -> AbortKind {
        match self {
            Self::Timeout => AbortKind::Timeout,
            Self::Crc => AbortKind::Crc,
            Self::Protocol => AbortKind::Protocol,
        }
    }
}

pub struct Receiver<X: SpiXfer> {
    xfer: X,
    stats: Stats,
}

impl<X: SpiXfer> Receiver<X> {
    pub fn new(xfer: X, stats: Stats) -> Self {
        Self { xfer, stats }
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn stats_mut(&mut self) -> &mut Stats {
        &mut self.stats
    }

    pub fn xfer(&self) -> &X {
        &self.xfer
    }

    fn send_command(&mut self, command: Command) -> bool {
        let packet = encode_command(command);
        let mut discard = [0_u8; PACKET_SIZE];
        self.xfer.transfer(&packet, &mut discard)
    }

    fn receive_frame(&mut self) -> Result<[u8; PACKET_SIZE], ReceiveError> {
        if !self.xfer.wait_handshake(HANDSHAKE_TIMEOUT_MS) {
            return Err(ReceiveError::Timeout);
        }
        let tx = [0_u8; PACKET_SIZE];
        let mut rx = [0_u8; PACKET_SIZE];
        if !self.xfer.transfer(&tx, &mut rx) {
            return Err(ReceiveError::Protocol);
        }
        match decode_packet(&rx) {
            Ok(_) => Ok(rx),
            Err(DecodeError::BadCrc) => Err(ReceiveError::Crc),
            Err(_) => Err(ReceiveError::Protocol),
        }
    }

    fn best_effort_pop(&mut self) {
        if self.send_command(Command::PopMessage) {
            let _ = self.receive_frame();
        }
    }

    /// Run one GET_SIZE -> GET_MESSAGE -> chunks -> POP_MESSAGE transaction.
    pub fn poll_once(&mut self, now_ms: u64) -> Step {
        if !self.send_command(Command::GetSize) {
            self.stats.record_abort(AbortKind::Protocol, 0, 0);
            return Step::Aborted;
        }
        let size_packet = match self.receive_frame() {
            Ok(packet) => packet,
            Err(error) => {
                self.stats.record_abort(error.abort_kind(), 0, 0);
                self.best_effort_pop();
                return Step::Aborted;
            }
        };
        let declared = u32::from_le_bytes([
            size_packet[1],
            size_packet[2],
            size_packet[3],
            size_packet[4],
        ]);
        if declared == NO_MESSAGE_SIZE {
            return Step::NoMessage;
        }

        if !self.send_command(Command::GetMessage) {
            self.stats.record_abort(AbortKind::Protocol, 0, declared);
            self.best_effort_pop();
            return Step::Aborted;
        }

        let mut received: u32 = 0;
        let mut magic_bytes = [0_u8; 2];
        let mut magic_len = 0_usize;

        while received < declared {
            let packet = match self.receive_frame() {
                Ok(packet) => packet,
                Err(error) => {
                    self.stats
                        .record_abort(error.abort_kind(), received as u64, declared);
                    self.best_effort_pop();
                    return Step::Aborted;
                }
            };

            let remaining = declared - received;
            let chunk_len = remaining.min(PAYLOAD_SIZE as u32) as usize;
            let payload = &packet[1..1 + PAYLOAD_SIZE];
            if magic_len < 2 {
                let take = (2 - magic_len).min(chunk_len);
                magic_bytes[magic_len..magic_len + take].copy_from_slice(&payload[..take]);
                magic_len += take;
            }
            received += chunk_len as u32;
        }

        let magic = if magic_len >= 2 {
            Some(magic_bytes)
        } else {
            None
        };

        if !self.send_command(Command::PopMessage) {
            self.stats.record_protocol_failure();
            return Step::Aborted;
        }
        let pop_packet = match self.receive_frame() {
            Ok(packet) => packet,
            Err(_) => {
                self.stats.record_protocol_failure();
                return Step::Aborted;
            }
        };
        if pop_packet[1] != 0 {
            self.stats.record_protocol_failure();
            return Step::Aborted;
        }

        let first_frame = self.stats.record_complete(now_ms, declared, magic);
        Step::Completed { first_frame }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;
    use crate::protocol::{START_BYTE, encode_payload};
    use std::collections::VecDeque;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Event {
        Command(Command),
        Wait(u32),
        Receive,
    }

    struct MockXfer {
        events: Vec<Event>,
        handshakes: VecDeque<bool>,
        responses: VecDeque<Option<[u8; PACKET_SIZE]>>,
    }

    impl MockXfer {
        fn new(handshakes: impl IntoIterator<Item = bool>, responses: impl IntoIterator<Item = Option<[u8; PACKET_SIZE]>>) -> Self {
            Self {
                events: Vec::new(),
                handshakes: handshakes.into_iter().collect(),
                responses: responses.into_iter().collect(),
            }
        }
    }

    impl SpiXfer for MockXfer {
        fn transfer(&mut self, tx: &[u8; PACKET_SIZE], rx: &mut [u8; PACKET_SIZE]) -> bool {
            if tx[0] == START_BYTE {
                let command = if tx == &encode_command(Command::GetSize) {
                    Command::GetSize
                } else if tx == &encode_command(Command::GetMessage) {
                    Command::GetMessage
                } else if tx == &encode_command(Command::PopMessage) {
                    Command::PopMessage
                } else {
                    panic!("unexpected command packet");
                };
                self.events.push(Event::Command(command));
                rx.fill(0);
                return true;
            }
            self.events.push(Event::Receive);
            match self.responses.pop_front().unwrap_or(None) {
                Some(packet) => {
                    *rx = packet;
                    true
                }
                None => false,
            }
        }

        fn wait_handshake(&mut self, timeout_ms: u32) -> bool {
            assert_eq!(timeout_ms, HANDSHAKE_TIMEOUT_MS);
            self.events.push(Event::Wait(timeout_ms));
            self.handshakes.pop_front().unwrap_or(false)
        }
    }

    fn packet_from_payload(payload: &[u8]) -> [u8; PACKET_SIZE] {
        let mut full = [0_u8; PAYLOAD_SIZE];
        let len = payload.len().min(PAYLOAD_SIZE);
        full[..len].copy_from_slice(&payload[..len]);
        encode_payload(&full)
    }

    fn size_packet(size: u32) -> [u8; PACKET_SIZE] {
        packet_from_payload(&size.to_le_bytes())
    }

    fn pop_packet(status: u8) -> [u8; PACKET_SIZE] {
        packet_from_payload(&[status])
    }

    fn chunk_packet(bytes: &[u8]) -> [u8; PACKET_SIZE] {
        packet_from_payload(bytes)
    }

    #[test]
    fn full_flow_sends_commands_immediately_and_waits_before_receives() {
        let mut first_chunk = vec![0_u8; PAYLOAD_SIZE];
        first_chunk[0] = 0xFF;
        first_chunk[1] = 0xD8;
        first_chunk[2..].fill(0x5A);
        let second_chunk = vec![0x33_u8; 48];

        let mock = MockXfer::new(
            [true, true, true, true],
            [
                Some(size_packet(300)),
                Some(chunk_packet(&first_chunk)),
                Some(chunk_packet(&second_chunk)),
                Some(pop_packet(0)),
            ],
        );
        let mut receiver = Receiver::new(mock, Stats::new(0));
        let step = receiver.poll_once(1000);
        match step {
            Step::Completed { first_frame } => {
                let first = first_frame.expect("first frame emitted");
                assert_eq!(first.bytes, 300);
                assert_eq!(first.magic, Some([0xFF, 0xD8]));
            }
            other => panic!("unexpected step: {other:?}"),
        }

        assert_eq!(
            receiver.xfer().events,
            vec![
                Event::Command(Command::GetSize),
                Event::Wait(250),
                Event::Receive,
                Event::Command(Command::GetMessage),
                Event::Wait(250),
                Event::Receive,
                Event::Wait(250),
                Event::Receive,
                Event::Command(Command::PopMessage),
                Event::Wait(250),
                Event::Receive,
            ]
        );

        let summary = receiver.stats_mut().summary(1000, 1000);
        assert_eq!(summary.frames, 1);
        assert_eq!(summary.bytes, 300);
        assert_eq!(summary.last_bytes, 300);
        assert_eq!(summary.min_bytes, 300);
        assert_eq!(summary.max_bytes, 300);
        assert_eq!(summary.magic, Some([0xFF, 0xD8]));
        assert_eq!(summary.bad_magic, 0);
        assert_eq!(summary.timeouts, 0);
        assert_eq!(summary.crc_errors, 0);
        assert_eq!(summary.protocol_errors, 0);
        assert_eq!(summary.incomplete, 0);
        assert_eq!(summary.size_errors, 0);
    }

    #[test]
    fn no_message_size_skips_get_message_and_pop() {
        let mock = MockXfer::new([true], [Some(size_packet(NO_MESSAGE_SIZE))]);
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert_eq!(receiver.poll_once(10), Step::NoMessage);
        assert_eq!(
            receiver.xfer().events,
            vec![
                Event::Command(Command::GetSize),
                Event::Wait(250),
                Event::Receive,
            ]
        );
        let summary = receiver.stats_mut().summary(10, 10);
        assert_eq!(summary.frames, 0);
        assert_eq!(summary.timeouts, 0);
        assert_eq!(summary.protocol_errors, 0);
    }

    #[test]
    fn short_final_chunk_and_single_byte_message_are_valid() {
        let mock = MockXfer::new(
            [true, true, true, true],
            [
                Some(size_packet(10)),
                Some(chunk_packet(&[0xAA, 0x55, 1, 2, 3, 4, 5, 6, 7, 8])),
                Some(pop_packet(0)),
                Some(pop_packet(0)),
            ],
        );
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert!(matches!(
            receiver.poll_once(1),
            Step::Completed { first_frame: Some(_) }
        ));
        let summary = receiver.stats_mut().summary(1, 1);
        assert_eq!(summary.frames, 1);
        assert_eq!(summary.bytes, 10);
        assert_eq!(summary.last_bytes, 10);
        assert_eq!(summary.bad_magic, 1);
        assert_eq!(summary.magic, Some([0xAA, 0x55]));

        let second_mock = MockXfer::new(
            [true, true, true],
            [
                Some(size_packet(1)),
                Some(chunk_packet(&[0x42])),
                Some(pop_packet(0)),
            ],
        );
        let mut second = Receiver::new(second_mock, Stats::new(0));
        assert!(matches!(
            second.poll_once(2),
            Step::Completed { first_frame: Some(_) }
        ));
        let summary = second.stats_mut().summary(2, 2);
        assert_eq!(summary.frames, 1);
        assert_eq!(summary.bytes, 1);
        assert_eq!(summary.magic, None);
        assert_eq!(summary.bad_magic, 1);
    }

    #[test]
    fn timeout_after_partial_chunk_records_incomplete_and_size_mismatch() {
        let first_chunk = vec![0xFF_u8; PAYLOAD_SIZE];
        // Handshakes: get_size ok, first chunk ok, second chunk timeout,
        // best-effort POP wait times out (default false).
        let mock = MockXfer::new(
            [true, true, false],
            [
                Some(size_packet(300)),
                Some(chunk_packet(&first_chunk)),
            ],
        );
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert_eq!(receiver.poll_once(5), Step::Aborted);
        let events = &receiver.xfer().events;
        assert!(events.contains(&Event::Command(Command::PopMessage)));
        let summary = receiver.stats_mut().summary(5, 5);
        assert_eq!(summary.frames, 0);
        assert_eq!(summary.timeouts, 1);
        assert_eq!(summary.incomplete, 1);
        assert_eq!(summary.size_errors, 1);
        assert_eq!(summary.bad_magic, 0);
    }

    #[test]
    fn crc_failure_on_second_chunk_counts_crc_and_size_mismatch() {
        let first_chunk = vec![0xFF_u8; PAYLOAD_SIZE];
        let mut corrupted = chunk_packet(&[0xD8; 48]);
        corrupted[100] ^= 0x01;

        let mock = MockXfer::new(
            [true, true, true, true, true],
            [
                Some(size_packet(300)),
                Some(chunk_packet(&first_chunk)),
                Some(corrupted),
                Some(pop_packet(0)),
                Some(pop_packet(0)),
            ],
        );
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert_eq!(receiver.poll_once(7), Step::Aborted);
        let summary = receiver.stats_mut().summary(7, 7);
        assert_eq!(summary.crc_errors, 1);
        assert_eq!(summary.incomplete, 1);
        assert_eq!(summary.size_errors, 1);
        assert_eq!(summary.frames, 0);
        assert_eq!(summary.timeouts, 0);
        assert_eq!(summary.protocol_errors, 0);
    }

    #[test]
    fn failed_pop_is_protocol_error_not_a_frame_or_size_mismatch() {
        let chunk = vec![0xFF, 0xD8, 0x11, 0x22, 0x33];
        let mock = MockXfer::new(
            [true, true, true],
            [
                Some(size_packet(5)),
                Some(chunk_packet(&chunk)),
                Some(pop_packet(1)),
            ],
        );
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert_eq!(receiver.poll_once(9), Step::Aborted);
        let summary = receiver.stats_mut().summary(9, 9);
        assert_eq!(summary.protocol_errors, 1);
        assert_eq!(summary.frames, 0);
        assert_eq!(summary.incomplete, 0);
        assert_eq!(summary.size_errors, 0);
        assert_eq!(summary.bad_magic, 0);
        assert_eq!(summary.magic, None);

        // A POP handshake timeout is also a failed POP: protocol error only.
        let mock = MockXfer::new(
            [true, true, false],
            [
                Some(size_packet(5)),
                Some(chunk_packet(&chunk)),
            ],
        );
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert_eq!(receiver.poll_once(11), Step::Aborted);
        let summary = receiver.stats_mut().summary(11, 11);
        assert_eq!(summary.protocol_errors, 1);
        assert_eq!(summary.timeouts, 0);
        assert_eq!(summary.incomplete, 0);
        assert_eq!(summary.size_errors, 0);
    }

    #[test]
    fn get_size_timeout_and_protocol_failure_do_not_desync() {
        let mock = MockXfer::new([false], []);
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert_eq!(receiver.poll_once(3), Step::Aborted);
        let summary = receiver.stats_mut().summary(3, 3);
        assert_eq!(summary.timeouts, 1);
        assert_eq!(summary.incomplete, 0);
        assert_eq!(summary.size_errors, 0);

        let mut bad = size_packet(120);
        bad[0] = 0x55;
        let mock = MockXfer::new([true, true], [Some(bad), Some(pop_packet(0))]);
        let mut receiver = Receiver::new(mock, Stats::new(0));
        assert_eq!(receiver.poll_once(4), Step::Aborted);
        let summary = receiver.stats_mut().summary(4, 4);
        assert_eq!(summary.protocol_errors, 1);
        assert_eq!(summary.timeouts, 0);
        assert_eq!(summary.incomplete, 0);
        assert_eq!(summary.size_errors, 0);
    }
}
