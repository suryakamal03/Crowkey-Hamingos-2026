use super::wire::Message;

pub(crate) const EVENT_INTERACTION: u8 = 0xF1;
pub(crate) const ACTION_DOUBLE_TAP: u8 = 0x02;

const HANDSHAKE: u16 = 0x0100;
const QUERY_EVENTS: u16 = 0x0200;
const REGISTER_EVENTS: u16 = 0x0205;
const ACTIVE_REPORT: u16 = 0x0204;

pub(crate) fn handshake() -> Vec<u8> {
    encode(HANDSHAKE, 0, &[])
}

pub(crate) fn query_events() -> Vec<u8> {
    encode(QUERY_EVENTS, 1, &[])
}

pub(crate) fn register_interaction() -> Vec<u8> {
    encode(REGISTER_EVENTS, 2, &[1, EVENT_INTERACTION])
}

pub(crate) fn encode(command: u16, sequence: u8, payload: &[u8]) -> Vec<u8> {
    let total_length = 7 + payload.len();
    let mut frame = Vec::with_capacity(2 + total_length);
    frame.push(0xAA);
    write_leb128(total_length, &mut frame);
    frame.extend_from_slice(&[0, 0, command as u8, (command >> 8) as u8, sequence]);
    frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

fn write_leb128(mut value: usize, output: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        output.push(if value == 0 { byte } else { byte | 0x80 });
        if value == 0 {
            break;
        }
    }
}

pub(crate) fn offered_events(message: &Message) -> Option<Vec<u8>> {
    if message.command != 0x8200 || message.payload.len() < 2 || message.payload[0] != 0 {
        return None;
    }
    let count = message.payload[1] as usize;
    let end = 2 + count;
    (message.payload.len() >= end).then(|| message.payload[2..end].to_vec())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Gesture {
    pub side: u8,
    pub button: u8,
    pub action: u8,
    pub function: u8,
    pub raw: Vec<u8>,
}

pub(crate) fn decode_gesture(message: &Message) -> Option<Gesture> {
    if message.command != ACTIVE_REPORT || message.payload.len() < 5 {
        return None;
    }
    let payload = &message.payload;
    (payload[0] == EVENT_INTERACTION).then(|| Gesture {
        side: payload[1],
        button: payload[2],
        action: payload[3],
        function: payload[4],
        raw: payload.to_vec(),
    })
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::{decode_gesture, Gesture};
    use crate::earbuds::wire::Message;

    #[test]
    fn decodes_f1_double_tap() {
        let gesture = decode_gesture(&Message {
            command: 0x0204,
            sequence: 0xFF,
            payload: vec![0xF1, 1, 1, 2, 6, 0],
        });
        assert_eq!(gesture, Some(Gesture {
            side: 1,
            button: 1,
            action: 2,
            function: 6,
            raw: vec![0xF1, 1, 1, 2, 6, 0],
        }));
    }
}
