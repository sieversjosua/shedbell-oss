//! Takes H.264 out of RTP packets (RFC 6184) the way str0m does: single units, bundles (STAP-A) and
//! fragments (FU-A), written out with start codes. str0m's own version isn't part of its stable API.

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const PICTURE: u8 = 5;
const PARAMETERS: u8 = 7;
const BUNDLE: u8 = 24;
const FRAGMENT: u8 = 28;

#[derive(Default)]
pub struct Unpacked {
    pub data: Vec<u8>,
    pub keyframe: bool,
    fragments: Vec<u8>,
}

impl Unpacked {
    /// Adds the next packet of a frame; None if it is broken.
    pub fn add(&mut self, packet: &[u8]) -> Option<()> {
        let (&first, mut rest) = packet.split_first()?;
        match first & 0x1f {
            1..=23 => self.unit(first, rest),
            BUNDLE => {
                while let Some((length, after)) = rest.split_first_chunk() {
                    let (unit, after) = after.split_at_checked(u16::from_be_bytes(*length).into())?;
                    if let Some((&first, body)) = unit.split_first() {
                        self.unit(first, body);
                    }
                    rest = after;
                }
            }
            FRAGMENT => {
                let (&kind, piece) = rest.split_first()?;
                self.fragments.extend_from_slice(piece);
                if kind & 0x40 != 0 {
                    let body = std::mem::take(&mut self.fragments);
                    self.unit(first & 0x60 | kind & 0x1f, &body);
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn unit(&mut self, first: u8, body: &[u8]) {
        self.keyframe |= first & 0x1f == PICTURE;
        self.data.extend_from_slice(&START_CODE);
        self.data.push(first);
        self.data.extend_from_slice(body);
    }
}

/// Whether a packet starts with parameter sets, alone or bundled.
pub fn begins_parameters(packet: &[u8]) -> bool {
    match packet {
        [first, ..] if first & 0x1f == PARAMETERS => true,
        [first, _, _, bundled, ..] => first & 0x1f == BUNDLE && bundled & 0x1f == PARAMETERS,
        _ => false,
    }
}

/// Whether a packet starts a unit of a picture that needs no other, whole or in fragments.
pub fn begins_picture(packet: &[u8]) -> bool {
    match packet {
        [first, ..] if first & 0x1f == PICTURE => true,
        [first, kind, ..] => first & 0x1f == FRAGMENT && kind & 0x9f == 0x80 | PICTURE,
        _ => false,
    }
}
