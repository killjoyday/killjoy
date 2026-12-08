//! The little of the DNS wire format the guard's resolver needs: reading the
//! question of a query, pulling addresses out of an answer, and writing an
//! empty reply. Every read is bounds-checked and every loop moves forward
//! through the packet, so malformed input ends in `None`, not a panic.
//!
//! This runs only in the unprivileged DNS worker, never as root.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const TYPE_A: u16 = 1;
pub const TYPE_AAAA: u16 = 28;
const CLASS_IN: u16 = 1;
pub const RCODE_SERVFAIL: u8 = 2;
pub const RCODE_NXDOMAIN: u8 = 3;
/// Most answer records read from one reply.
const MAX_ANSWERS: usize = 64;

/// The question of a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Lower case, labels joined by dots, no trailing dot. A byte that can't
    /// be part of a host name is shown as `?`, so such a name never matches a
    /// leased domain's own labels.
    pub name: String,
    pub qtype: u16,
    /// Where the question ends in the packet.
    pub end: usize,
}

fn u16_at(packet: &[u8], at: usize) -> Option<u16> {
    let bytes = packet.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Reads a standard query with exactly one question. Anything else is `None`.
pub fn parse_query(packet: &[u8]) -> Option<Question> {
    let flags = *packet.get(2)?;
    let is_query = flags & 0x80 == 0;
    let opcode = (flags >> 3) & 0x0f;
    if !is_query || opcode != 0 || u16_at(packet, 4)? != 1 {
        return None;
    }
    let mut name = String::new();
    let mut at = 12;
    loop {
        let length = usize::from(*packet.get(at)?);
        at += 1;
        if length == 0 {
            break;
        }
        // Compression pointers have no place in a question.
        if length > 63 || name.len() + length + 1 > 255 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        for byte in packet.get(at..at + length)? {
            let host_byte = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
            name.push(if host_byte {
                char::from(byte.to_ascii_lowercase())
            } else {
                '?'
            });
        }
        at += length;
    }
    let qtype = u16_at(packet, at)?;
    u16_at(packet, at + 2)?;
    Some(Question {
        name,
        qtype,
        end: at + 4,
    })
}

/// A reply to `query` with no records and the given response code.
pub fn empty_reply(query: &[u8], question: &Question, rcode: u8) -> Vec<u8> {
    let mut reply = query[..question.end.min(query.len())].to_vec();
    if reply.len() >= 12 {
        // Response, recursion desired as asked, recursion available.
        reply[2] = 0x80 | (reply[2] & 0x01);
        reply[3] = 0x80 | (rcode & 0x0f);
        reply[6..12].fill(0);
    }
    reply
}

fn skip_name(packet: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let length = *packet.get(at)?;
        if length == 0 {
            return Some(at + 1);
        }
        if length & 0xc0 == 0xc0 {
            packet.get(at + 1)?;
            return Some(at + 2);
        }
        if length & 0xc0 != 0 {
            return None;
        }
        at += 1 + usize::from(length);
    }
}

/// Every A and AAAA record in the answer section of `reply`, with its
/// lifetime in seconds. Stops quietly at the first thing it can't read.
pub fn addresses(reply: &[u8]) -> Vec<(IpAddr, u32)> {
    let mut found = Vec::new();
    let _ = read_addresses(reply, &mut found);
    found
}

fn read_addresses(reply: &[u8], found: &mut Vec<(IpAddr, u32)>) -> Option<()> {
    let questions = u16_at(reply, 4)?;
    let answers = usize::from(u16_at(reply, 6)?).min(MAX_ANSWERS);
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(reply, at)? + 4;
    }
    for _ in 0..answers {
        at = skip_name(reply, at)?;
        let rtype = u16_at(reply, at)?;
        let ttl = reply.get(at + 4..at + 8)?;
        let ttl = u32::from_be_bytes([ttl[0], ttl[1], ttl[2], ttl[3]]);
        let length = usize::from(u16_at(reply, at + 8)?);
        let data = reply.get(at + 10..at + 10 + length)?;
        if rtype == TYPE_A {
            if let Ok(bytes) = <[u8; 4]>::try_from(data) {
                found.push((IpAddr::V4(Ipv4Addr::from(bytes)), ttl));
            }
        } else if rtype == TYPE_AAAA {
            if let Ok(bytes) = <[u8; 16]>::try_from(data) {
                found.push((IpAddr::V6(Ipv6Addr::from(bytes)), ttl));
            }
        }
        at += 10 + length;
    }
    Some(())
}

/// The response code of a reply.
pub fn rcode(reply: &[u8]) -> Option<u8> {
    reply.get(3).map(|flags| flags & 0x0f)
}

/// A recursive query for `name`. `None` if `name` can't be encoded.
pub fn query(id: u16, name: &str, qtype: u16) -> Option<Vec<u8>> {
    let mut packet = Vec::with_capacity(name.len() + 18);
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.split('.') {
        let length = u8::try_from(label.len())
            .ok()
            .filter(|l| (1..=63).contains(l))?;
        packet.push(length);
        packet.extend_from_slice(label.as_bytes());
    }
    packet.push(0);
    packet.extend_from_slice(&qtype.to_be_bytes());
    packet.extend_from_slice(&CLASS_IN.to_be_bytes());
    (packet.len() <= 512).then_some(packet)
}

/// An answer to `query` giving those of `addresses` that fit its type. Used
/// by the tests' stand-in for the internet's DNS.
pub fn answer(query: &[u8], question: &Question, addresses: &[IpAddr], ttl: u32) -> Vec<u8> {
    let mut reply = empty_reply(query, question, 0);
    let mut count: u16 = 0;
    for address in addresses {
        let (rtype, data) = match address {
            IpAddr::V4(v4) if question.qtype == TYPE_A => (TYPE_A, v4.octets().to_vec()),
            IpAddr::V6(v6) if question.qtype == TYPE_AAAA => (TYPE_AAAA, v6.octets().to_vec()),
            _ => continue,
        };
        // A pointer back to the name in the question.
        reply.extend_from_slice(&[0xc0, 12]);
        reply.extend_from_slice(&rtype.to_be_bytes());
        reply.extend_from_slice(&CLASS_IN.to_be_bytes());
        reply.extend_from_slice(&ttl.to_be_bytes());
        reply.extend_from_slice(&u16::try_from(data.len()).unwrap_or(0).to_be_bytes());
        reply.extend_from_slice(&data);
        count += 1;
    }
    if reply.len() >= 12 {
        reply[6..8].copy_from_slice(&count.to_be_bytes());
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_round_trips() {
        let packet = query(0x1234, "Video.Example.com", TYPE_AAAA).unwrap();
        let question = parse_query(&packet).unwrap();
        assert_eq!(question.name, "video.example.com");
        assert_eq!(question.qtype, TYPE_AAAA);
        assert_eq!(question.end, packet.len());
    }

    #[test]
    fn answers_carry_addresses_of_the_asked_type() {
        let packet = query(7, "example.com", TYPE_A).unwrap();
        let question = parse_query(&packet).unwrap();
        let v4: IpAddr = "192.0.2.1".parse().unwrap();
        let v6: IpAddr = "2001:db8::1".parse().unwrap();
        let reply = answer(&packet, &question, &[v4, v6], 120);
        assert_eq!(addresses(&reply), vec![(v4, 120)]);
        assert_eq!(rcode(&reply), Some(0));
        assert_eq!(&reply[..2], &packet[..2]);

        let packet = query(7, "example.com", TYPE_AAAA).unwrap();
        let question = parse_query(&packet).unwrap();
        let reply = answer(&packet, &question, &[v4, v6], 5);
        assert_eq!(addresses(&reply), vec![(v6, 5)]);
    }

    #[test]
    fn an_empty_reply_keeps_the_question_and_sets_the_code() {
        let packet = query(9, "example.com", TYPE_A).unwrap();
        let question = parse_query(&packet).unwrap();
        let reply = empty_reply(&packet, &question, RCODE_NXDOMAIN);
        assert_eq!(rcode(&reply), Some(RCODE_NXDOMAIN));
        assert_eq!(reply[2] & 0x80, 0x80);
        assert_eq!(reply.len(), packet.len());
        assert!(addresses(&reply).is_empty());
        // A reply isn't a query.
        assert_eq!(parse_query(&reply), None);
    }

    #[test]
    fn odd_bytes_in_a_name_cannot_match_a_domain() {
        let mut packet = query(1, "exa.mple.com", TYPE_A).unwrap();
        // Turn the first two labels into one label containing a dot.
        packet[12] = 8;
        packet[16] = b'.';
        assert_eq!(parse_query(&packet).unwrap().name, "exa?mple.com");
    }

    #[test]
    fn malformed_packets_are_refused_without_panicking() {
        let good = query(1, "a.example.com", TYPE_A).unwrap();
        for cut in 0..good.len() {
            assert_eq!(parse_query(&good[..cut]), None, "cut at {cut}");
        }
        // A compression pointer in the question, two questions, a bad opcode.
        let mut pointer = good.clone();
        pointer[12] = 0xc0;
        assert_eq!(parse_query(&pointer), None);
        let mut two = good.clone();
        two[5] = 2;
        assert_eq!(parse_query(&two), None);
        let mut opcode = good.clone();
        opcode[2] = 0x28;
        assert_eq!(parse_query(&opcode), None);

        // Answers that claim more than the packet holds.
        let question = parse_query(&good).unwrap();
        let reply = answer(&good, &question, &["192.0.2.1".parse().unwrap()], 60);
        for cut in 0..reply.len() {
            assert!(addresses(&reply[..cut]).is_empty(), "cut at {cut}");
        }
        let mut lying = reply.clone();
        lying[7] = 200;
        assert_eq!(addresses(&lying).len(), 1);
        // Every byte value in every position: no panic.
        for at in 0..reply.len() {
            for value in [0u8, 0x3f, 0x40, 0xc0, 0xff] {
                let mut fuzzed = reply.clone();
                fuzzed[at] = value;
                let _ = addresses(&fuzzed);
                let _ = parse_query(&fuzzed);
            }
        }
    }
}
