//! DepthAI SPI wire protocol: encoding, validation, and a bounded resyncing parser.

pub const PACKET_SIZE: usize = 256;
pub const PAYLOAD_SIZE: usize = 252;
pub const START_BYTE: u8 = 0xAA;
pub const END_BYTE: u8 = 0x00;
pub const STREAM_NAME: &[u8] = b"spipreview";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    GetSize = 0,
    GetMessage = 2,
    PopMessage = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    BadStart,
    BadCrc,
    BadEnd,
}

/// CRC-16/Modbus: reflected polynomial 0xA001, initial value 0xFFFF.
pub fn crc16_modbus(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= byte as u16;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// Build the 256-byte command packet matching the C wire layout, without any
/// uninitialized bytes.
pub fn encode_command(command: Command) -> [u8; PACKET_SIZE] {
    let mut payload = [0_u8; PAYLOAD_SIZE];
    payload[0..2].copy_from_slice(&26_u16.to_le_bytes());
    payload[2] = command as u8;
    payload[3] = (STREAM_NAME.len() + 1) as u8;
    // extra_offset (4..8), extra_size (8..12), metadata_size (12..16) stay zero.
    payload[16..16 + STREAM_NAME.len()].copy_from_slice(STREAM_NAME);
    payload[16 + STREAM_NAME.len()] = 0;
    encode_payload(&payload)
}

/// Wrap a 252-byte payload with start, CRC-16/Modbus, and end bytes.
pub fn encode_payload(payload: &[u8; PAYLOAD_SIZE]) -> [u8; PACKET_SIZE] {
    let mut packet = [0_u8; PACKET_SIZE];
    packet[0] = START_BYTE;
    packet[1..1 + PAYLOAD_SIZE].copy_from_slice(payload);
    let crc = crc16_modbus(payload);
    packet[253..255].copy_from_slice(&crc.to_le_bytes());
    packet[255] = END_BYTE;
    packet
}

/// Validate a complete 256-byte packet and return its payload.
pub fn decode_packet(packet: &[u8; PACKET_SIZE]) -> Result<&[u8; PAYLOAD_SIZE], DecodeError> {
    if packet[0] != START_BYTE {
        return Err(DecodeError::BadStart);
    }
    let expected = u16::from_le_bytes([packet[253], packet[254]]);
    let actual = crc16_modbus(&packet[1..1 + PAYLOAD_SIZE]);
    if expected != actual {
        return Err(DecodeError::BadCrc);
    }
    if packet[255] != END_BYTE {
        return Err(DecodeError::BadEnd);
    }
    let payload = packet[1..1 + PAYLOAD_SIZE]
        .try_into()
        .expect("payload slice length is fixed");
    Ok(payload)
}

/// Streaming parser with two fixed 256-byte buffers. It consumes arbitrary
/// chunk sizes, validates complete frames, and resynchronizes on the next
/// start byte after a malformed frame.
pub struct PacketParser {
    buffers: [[u8; PACKET_SIZE]; 2],
    active: usize,
    len: usize,
    synced: bool,
}

impl Default for PacketParser {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketParser {
    pub const fn new() -> Self {
        Self {
            buffers: [[0_u8; PACKET_SIZE]; 2],
            active: 0,
            len: 0,
            synced: false,
        }
    }

    pub fn reset(&mut self) {
        self.active = 0;
        self.len = 0;
        self.synced = false;
    }

    /// Feed bytes into the parser. Calls `on_packet` for each valid packet and
    /// returns the number of malformed completed candidate frames.
    pub fn feed(&mut self, bytes: &[u8], mut on_packet: impl FnMut(&[u8; PACKET_SIZE])) -> u32 {
        let mut errors = 0_u32;
        for &byte in bytes {
            if !self.synced {
                if byte == START_BYTE {
                    self.buffers[self.active][0] = byte;
                    self.len = 1;
                    self.synced = true;
                }
                continue;
            }

            self.buffers[self.active][self.len] = byte;
            self.len += 1;
            if self.len < PACKET_SIZE {
                continue;
            }

            if decode_packet(&self.buffers[self.active]).is_ok() {
                on_packet(&self.buffers[self.active]);
                self.active = 1 - self.active;
                self.len = 0;
                self.synced = false;
                continue;
            }

            errors += 1;
            // Scan the candidate body for the next possible start byte and
            // retain everything from it, copying into the other fixed buffer.
            let current = self.active;
            let suffix = self.buffers[current][1..]
                .iter()
                .position(|&value| value == START_BYTE)
                .map(|offset| offset + 1);
            if let Some(start) = suffix {
                let remaining = PACKET_SIZE - start;
                self.buffers[current].copy_within(start..PACKET_SIZE, 0);
                self.len = remaining;
                self.synced = true;
            } else {
                self.len = 0;
                self.synced = false;
            }
        }
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const GET_SIZE_FIXTURE: &[u8; PACKET_SIZE] = include_bytes!("../tests/fixtures/get_size.bin");
    const GET_MESSAGE_FIXTURE: &[u8; PACKET_SIZE] =
        include_bytes!("../tests/fixtures/get_message.bin");
    const POP_MESSAGE_FIXTURE: &[u8; PACKET_SIZE] =
        include_bytes!("../tests/fixtures/pop_message.bin");

    fn sample_packet(payload: &[u8; PAYLOAD_SIZE]) -> [u8; PACKET_SIZE] {
        encode_payload(payload)
    }

    fn stream_packet(packet: &[u8; PACKET_SIZE], chunk_size: usize) -> (u32, [u8; PACKET_SIZE]) {
        let mut parser = PacketParser::new();
        let mut seen: Option<[u8; PACKET_SIZE]> = None;
        let mut errors = 0;
        for chunk in packet.chunks(chunk_size) {
            errors += parser.feed(chunk, |validated| {
                assert!(seen.is_none(), "packet emitted more than once");
                seen = Some(*validated);
            });
        }
        (errors, seen.expect("packet was not emitted"))
    }

    #[test]
    fn crc_known_vector() {
        assert_eq!(crc16_modbus(b"123456789"), 0x4B37);
    }

    #[test]
    fn encoder_matches_reference_fixtures() {
        assert_eq!(&encode_command(Command::GetSize), GET_SIZE_FIXTURE);
        assert_eq!(&encode_command(Command::GetMessage), GET_MESSAGE_FIXTURE);
        assert_eq!(&encode_command(Command::PopMessage), POP_MESSAGE_FIXTURE);
    }

    #[test]
    fn packet_padding_and_endianness() {
        let packet = encode_command(Command::GetSize);
        assert_eq!(packet[0], 0xAA);
        assert_eq!(u16::from_le_bytes([packet[1], packet[2]]), 26);
        assert_eq!(packet[3], Command::GetSize as u8);
        assert_eq!(packet[4], (STREAM_NAME.len() + 1) as u8);
        assert_eq!(&packet[5..13], &[0_u8; 8]);
        assert_eq!(&packet[13..17], &[0_u8; 4]);
        assert_eq!(&packet[17..27], b"spipreview");
        assert_eq!(packet[27], 0);
        assert!(packet[28..253].iter().all(|&byte| byte == 0));
        let expected_crc = crc16_modbus(&packet[1..253]);
        assert_eq!(&packet[253..255], &expected_crc.to_le_bytes());
        assert_eq!(packet[255], 0);
    }

    #[test]
    fn payload_round_trip() {
        let mut payload = [0_u8; PAYLOAD_SIZE];
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_mul(7);
        }
        let packet = sample_packet(&payload);
        assert_eq!(decode_packet(&packet), Ok(&payload));
    }

    #[test]
    fn malformed_start_crc_and_end_are_rejected() {
        let mut payload = [0_u8; PAYLOAD_SIZE];
        payload[0] = 0x12;

        let mut bad_start = sample_packet(&payload);
        bad_start[0] = 0x55;
        assert_eq!(decode_packet(&bad_start), Err(DecodeError::BadStart));

        let mut bad_crc = sample_packet(&payload);
        bad_crc[253] ^= 0xFF;
        assert_eq!(decode_packet(&bad_crc), Err(DecodeError::BadCrc));

        let mut bad_end = sample_packet(&payload);
        bad_end[255] = 0x01;
        assert_eq!(decode_packet(&bad_end), Err(DecodeError::BadEnd));
    }

    #[test]
    fn parser_partial_reads_and_chunk_boundaries() {
        let packet = encode_command(Command::GetMessage);
        for chunk_size in [1, 2, 7, 64, 255, 256] {
            let (errors, parsed) = stream_packet(&packet, chunk_size);
            assert_eq!(errors, 0, "chunk size {chunk_size}");
            assert_eq!(&parsed, &packet, "chunk size {chunk_size}");
        }
    }

    #[test]
    fn parser_skips_noise_and_resyncs_after_bad_crc() {
        let first = encode_command(Command::GetSize);
        let second = encode_command(Command::PopMessage);
        let mut corrupted = first;
        corrupted[100] ^= 0x01;

        let mut input = Vec::new();
        input.extend_from_slice(&[0x11, 0x22, 0x00, 0x33]);
        input.extend_from_slice(&corrupted);
        input.extend_from_slice(&[0x44, 0x55]);
        input.extend_from_slice(&second);

        let mut parser = PacketParser::new();
        let mut packets: Vec<[u8; PACKET_SIZE]> = Vec::new();
        let errors = parser.feed(&input, |packet| packets.push(*packet));
        assert_eq!(errors, 1);
        assert_eq!(packets.len(), 1);
        assert_eq!(&packets[0], &second);
    }

    #[test]
    fn parser_resyncs_when_bad_frame_contains_next_start() {
        let first = encode_command(Command::GetSize);
        let second = encode_command(Command::GetMessage);
        let mut corrupted = first;
        corrupted[200] ^= 0x40;

        // Append the next packet directly after the corrupt full frame.
        let mut input = Vec::new();
        input.extend_from_slice(&corrupted);
        input.extend_from_slice(&second);

        let mut parser = PacketParser::new();
        let mut packets: Vec<[u8; PACKET_SIZE]> = Vec::new();
        let errors = parser.feed(&input, |packet| packets.push(*packet));
        assert_eq!(errors, 1);
        assert_eq!(packets.len(), 1);
        assert_eq!(&packets[0], &second);
    }
}
