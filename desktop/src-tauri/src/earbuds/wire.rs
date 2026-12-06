#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub command: u16,
    pub sequence: u8,
    pub payload: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Parser {
    buffer: Vec<u8>,
    slices: Option<Vec<u8>>,
}

impl Parser {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<Message> {
        self.buffer.extend_from_slice(bytes);
        let mut messages = Vec::new();

        loop {
            let Some(start) = self.buffer.iter().position(|byte| *byte == 0xAA) else {
                self.buffer.clear();
                break;
            };
            if start > 0 {
                self.buffer.drain(..start);
            }

            let Some((total_length, length_bytes)) = read_length(&self.buffer) else {
                break;
            };
            let frame_end = 1 + length_bytes + total_length;
            if self.buffer.len() < frame_end {
                break;
            }

            let frame: Vec<u8> = self.buffer.drain(..frame_end).collect();
            let body_start = 1 + length_bytes;
            let body = &frame[body_start..];
            if let Some(message) = self.consume_frame(body) {
                messages.push(message);
            }
        }

        messages
    }

    fn consume_frame(&mut self, body: &[u8]) -> Option<Message> {
        if body.len() < 2 {
            return None;
        }

        match body[0] {
            0 => parse_message(&body[2..]),
            1 if body.len() >= 3 => {
                self.slices = Some(body[3..].to_vec());
                None
            }
            2 | 3 if body.len() >= 3 => {
                let slices = self.slices.as_mut()?;
                slices.extend_from_slice(&body[3..]);
                if body[0] == 3 {
                    parse_message(&self.slices.take()?)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

fn read_length(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    for (index, byte) in buffer.get(1..)?.iter().take(3).enumerate() {
        value |= ((*byte as usize) & 0x7F) << (index * 7);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

fn parse_message(data: &[u8]) -> Option<Message> {
    if data.len() < 5 {
        return None;
    }
    let payload_length = u16::from_le_bytes([data[3], data[4]]) as usize;
    let available = data.len() - 5;
    let length = payload_length.min(available);
    Some(Message {
        command: u16::from_le_bytes([data[0], data[1]]),
        sequence: data[2],
        payload: data[5..5 + length].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::{Message, Parser};

    #[test]
    fn handles_noise_partial_reads_and_multiple_frames() {
        let frame = [0xAA, 0x0D, 0x00, 0x00, 0x04, 0x02, 0xFF, 0x06, 0x00, 0xF1, 0x01, 0x01, 0x02, 0x06, 0x00];
        let mut parser = Parser::default();
        assert!(parser.push(&[0x01, 0x02, frame[0], frame[1], frame[2]]).is_empty());
        let first = parser.push(&frame[3..]);
        assert_eq!(first, [Message {
            command: 0x0204,
            sequence: 0xFF,
            payload: vec![0xF1, 0x01, 0x01, 0x02, 0x06, 0x00],
        }]);
        assert!(parser.push(&frame).len() == 1);
    }
}
