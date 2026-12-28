//! HDLC deframing: flags, bit unstuffing and the frame check sequence.

use super::crc16_ccitt_ais;

/// Longest AIS message (five slots) is 126 bytes; this leaves room for the checksum and more.
const MAX_FRAME_BYTES: usize = 256;

#[derive(Debug, Default)]
pub(super) struct Deframer {
    flag_shift: u8,
    in_frame: bool,
    closed: bool,
    ones_count: u8,
    cur_byte: u8,
    cur_bit_pos: u8,
    frame: Vec<u8>,
}

impl Deframer {
    /// Takes one bit after NRZI decoding. A closing flag returns the frame before it, without
    /// its checksum, if the checksum is right.
    pub(super) fn push(&mut self, bit: u8) -> Option<&[u8]> {
        if self.closed {
            self.closed = false;
            self.frame.clear();
        }
        self.flag_shift = (self.flag_shift << 1) | (bit & 1);
        if self.flag_shift == 0x7E {
            let len = self.frame.len();
            let good = self.in_frame
                && self.cur_bit_pos == 7
                && len >= 3
                && crc16_ccitt_ais(&self.frame[..len - 2]).to_le_bytes() == self.frame[len - 2..];
            self.in_frame = true;
            self.ones_count = 0;
            self.cur_byte = 0;
            self.cur_bit_pos = 0;
            if good {
                self.closed = true;
                return Some(&self.frame[..len - 2]);
            }
            self.frame.clear();
            return None;
        }
        if !self.in_frame {
            return None;
        }

        if bit == 1 {
            self.ones_count += 1;
            if self.ones_count >= 7 {
                self.in_frame = false;
                self.frame.clear();
                return None;
            }
        } else {
            if self.ones_count == 5 {
                self.ones_count = 0;
                return None;
            }
            self.ones_count = 0;
        }

        self.cur_byte = (self.cur_byte >> 1) | if bit != 0 { 0x80 } else { 0 };
        self.cur_bit_pos += 1;
        if self.cur_bit_pos == 8 {
            if self.frame.len() >= MAX_FRAME_BYTES {
                self.in_frame = false;
                self.frame.clear();
            } else {
                self.frame.push(self.cur_byte);
            }
            self.cur_byte = 0;
            self.cur_bit_pos = 0;
        }
        None
    }
}
