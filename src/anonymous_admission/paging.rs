//! AP1-only inventory paging envelope. Direct P2P codecs are unchanged.
//! At most 128 IDs and 128 active block heights are examined per page. `next`
//! represents scan progress, including holes, so an empty page is not EOF.
use super::Service;
use std::io;
pub const PAGE: usize = 128;
pub const MAX: usize = 13 + 37 + PAGE * 32;
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    Request {
        service: Service,
        cursor: Option<[u8; 32]>,
    },
    Response {
        service: Service,
        next: Option<[u8; 32]>,
        done: bool,
        ids: Vec<[u8; 32]>,
    },
}
fn crc(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for b in bytes {
        c ^= *b as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (0x82f63b78u32.wrapping_mul(c & 1));
        }
    }
    !c
}
pub fn frame_len(prefix: &[u8]) -> io::Result<usize> {
    if prefix.len() != 9 || &prefix[..4] != b"VAP1" || !matches!(prefix[4], 1 | 2) {
        return Err(io::Error::other("AP1 page prefix"));
    }
    let n = u32::from_le_bytes(prefix[5..9].try_into().unwrap()) as usize;
    if n > MAX - 13 {
        return Err(io::Error::other("AP1 page size"));
    }
    Ok(n + 13)
}
pub fn encode(msg: &Message) -> io::Result<Vec<u8>> {
    let (tag, service, cursor, done, ids): (_, _, _, _, &[[u8; 32]]) = match msg {
        Message::Request { service, cursor } => (1, *service, *cursor, false, &[]),
        Message::Response {
            service,
            next,
            done,
            ids,
        } => (2, *service, *next, *done, ids),
    };
    if ids.len() > PAGE || (tag == 2 && !done && cursor.is_none()) {
        return Err(io::Error::other("AP1 page bounds"));
    }
    let mut out = Vec::with_capacity(MAX);
    out.extend_from_slice(b"VAP1");
    out.push(tag);
    out.extend_from_slice(&(37u32 + ids.len() as u32 * 32).to_le_bytes());
    out.extend_from_slice(&[service as u8, done as u8, cursor.is_some() as u8]);
    out.extend_from_slice(&cursor.unwrap_or([0; 32]));
    out.extend_from_slice(&(ids.len() as u16).to_le_bytes());
    for id in ids {
        out.extend_from_slice(id)
    }
    let sum = crc(&out[4..]);
    out.extend_from_slice(&sum.to_le_bytes());
    Ok(out)
}
pub fn decode(frame: &[u8]) -> io::Result<Message> {
    let bad = || io::Error::other("AP1 page encoding");
    if frame.len() < 50 || frame_len(&frame[..9])? != frame.len() {
        return Err(bad());
    }
    let end = frame.len() - 4;
    if crc(&frame[4..end]) != u32::from_le_bytes(frame[end..].try_into().unwrap()) {
        return Err(bad());
    }
    let service = match frame[9] {
        1 => Service::Blocks,
        2 => Service::Transactions,
        _ => return Err(bad()),
    };
    if frame[10] > 1 || frame[11] > 1 {
        return Err(bad());
    }
    let raw: [u8; 32] = frame[12..44].try_into().unwrap();
    let cursor = if frame[11] == 1 {
        Some(raw)
    } else {
        if raw != [0; 32] {
            return Err(bad());
        }
        None
    };
    let count = u16::from_le_bytes(frame[44..46].try_into().unwrap()) as usize;
    if count > PAGE || end != 46 + 32 * count {
        return Err(bad());
    }
    if frame[4] == 1 {
        if count != 0 || frame[10] != 0 {
            return Err(bad());
        }
        Ok(Message::Request { service, cursor })
    } else {
        if frame[10] == 0 && cursor.is_none() {
            return Err(bad());
        }
        Ok(Message::Response {
            service,
            next: cursor,
            done: frame[10] == 1,
            ids: frame[46..end]
                .chunks_exact(32)
                .map(|x| x.try_into().unwrap())
                .collect(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phase3_paging_codec_canonical_bounds_and_empty_progress() {
        let m = Message::Response {
            service: Service::Blocks,
            next: Some([9; 32]),
            done: false,
            ids: vec![],
        };
        let f = encode(&m).unwrap();
        assert_eq!(decode(&f).unwrap(), m);
        let big = Message::Response {
            service: Service::Transactions,
            next: None,
            done: true,
            ids: vec![[0; 32]; PAGE],
        };
        let f = encode(&big).unwrap();
        assert_eq!(f.len(), MAX);
        assert_eq!(decode(&f).unwrap(), big);
        assert!(
            encode(&Message::Response {
                service: Service::Blocks,
                next: None,
                done: false,
                ids: vec![]
            })
            .is_err()
        );
        let mut bad = f.clone();
        bad[10] = 7;
        assert!(decode(&bad).is_err());
        let mut bad = f;
        bad.extend_from_slice(&[0]);
        assert!(decode(&bad).is_err());
        assert!(
            encode(&Message::Response {
                service: Service::Blocks,
                next: None,
                done: true,
                ids: vec![[0; 32]; PAGE + 1]
            })
            .is_err()
        );
    }
}
