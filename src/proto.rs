//! What nodes and the gateway say to each other over ESP-NOW. Every frame starts
//! `[MAGIC, VERSION, kind]`; fields follow little-endian, one by one.

use crate::keys::{self, Dir};
use crate::{Clock, Sample, SampleRing};

pub const MAGIC: u8 = b'T';
pub const VERSION: u8 = 1;
/// ESP-NOW v1's payload limit.
pub const FRAME_MAX: usize = 250;
pub const MAX_SAMPLES: usize = 16;
/// Firmware image bytes per `Chunk`: 32 fill a flash sector.
pub const CHUNK: usize = 128;
/// `Reply::flags`: stay awake and fetch the gateway's firmware image.
pub const UPDATE: u8 = 1;

const DISCOVER: u8 = 1;
const HELLO: u8 = 2;
const DATA: u8 = 3;
const REPLY: u8 = 4;
const FETCH: u8 = 5;
const CHUNK_KIND: u8 = 6;

const HEADER: usize = 3;
const STATUS_LEN: usize = 48;
const SAMPLE_LEN: usize = 9;
const DATA_FIXED: usize = HEADER + 2 + STATUS_LEN + 1;
/// `Link`, after the samples. Frames from nodes older than it end at the samples.
const LINK_LEN: usize = 20;
const REPLY_LEN: usize = HEADER + 2 + 1 + 8 + 2 + 1;
const FETCH_LEN: usize = HEADER + 4;
const CHUNK_FIXED: usize = HEADER + 32 + 4 + 4 + 1;

/// Everything a node reports about itself, once per frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeStatus {
    /// The node's epoch time at wake, the same in every frame of a wake; 0 if it has none yet.
    pub t_us: i64,
    pub battery_v: f32,
    pub battery_pct: f32,
    pub charge_rate: f32,
    pub rtc_drift_ppm: i32,
    /// Ring length when the frame was built.
    pub buffered: u16,
    pub dropped_samples: u32,
    pub boot_count: u32,
    pub reset_reason: u8,
    pub battery_chip: u8,
    /// Firmware version, NUL-padded.
    pub fw: [u8; 12],
    pub link: Link,
}

/// How the node's radio has done, counted since power-on (all 0 from nodes that predate it).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Link {
    /// Data frames sent, retries included.
    pub sends: u32,
    /// Of those, ones ESP-NOW got no MAC-layer ack for.
    pub send_fails: u32,
    /// Acked ones the gateway didn't reply to in time.
    pub no_replies: u32,
    /// Sweeps of every channel for the gateway, and those that didn't find it.
    pub sweeps: u32,
    pub sweep_misses: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reply {
    /// The `Data` frame's nonce, echoed.
    pub nonce: u16,
    /// How many of that frame's samples the gateway has stored.
    pub stored: u8,
    /// The gateway's epoch time; 0 until it has synced.
    pub epoch_us: i64,
    pub wake_s: u16,
    /// `UPDATE`, or 0.
    pub flags: u8,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a frame is at most 250 B; boxing needs a heap"
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Frame {
    /// Node → broadcast: "where's the gateway?"
    Discover,
    /// Gateway → node: the gateway's own WiFi channel. Its MAC is the frame's source address. The
    /// node keeps this channel, not the one it heard the Hello on: neighbouring channels overlap.
    Hello {
        channel: u8,
    },
    Data {
        nonce: u16,
        status: NodeStatus,
        n: u8,
        samples: [Sample; MAX_SAMPLES],
    },
    Reply(Reply),
    /// Node → gateway, during an update: "send the image from `offset`".
    Fetch {
        offset: u32,
    },
    /// Gateway → node: up to CHUNK bytes of the image at `offset`. Every chunk names the whole
    /// image's SHA-256 and length, so a node notices if the image changes mid-transfer.
    Chunk {
        sha: [u8; 32],
        total: u32,
        offset: u32,
        n: u8,
        data: [u8; CHUNK],
    },
}

struct W<'a> {
    b: &'a mut [u8; FRAME_MAX],
    n: usize,
}

impl W<'_> {
    fn put(&mut self, x: &[u8]) {
        self.b[self.n..self.n + x.len()].copy_from_slice(x);
        self.n += x.len();
    }
}

struct R<'a> {
    b: &'a [u8],
}

impl R<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let (h, t) = self.b.split_at(N);
        self.b = t;
        h.try_into().unwrap()
    }
    fn u8(&mut self) -> u8 {
        self.take::<1>()[0]
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take())
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take())
    }
    fn i64(&mut self) -> i64 {
        i64::from_le_bytes(self.take())
    }
    fn f32(&mut self) -> f32 {
        f32::from_le_bytes(self.take())
    }
}

/// Writes `f` into `out`; returns its length.
pub fn encode(f: &Frame, out: &mut [u8; FRAME_MAX]) -> usize {
    let mut w = W { b: out, n: 0 };
    let kind = match f {
        Frame::Discover => DISCOVER,
        Frame::Hello { .. } => HELLO,
        Frame::Data { .. } => DATA,
        Frame::Reply(_) => REPLY,
        Frame::Fetch { .. } => FETCH,
        Frame::Chunk { .. } => CHUNK_KIND,
    };
    w.put(&[MAGIC, VERSION, kind]);
    match f {
        Frame::Discover => {}
        Frame::Hello { channel } => w.put(&[*channel]),
        Frame::Data {
            nonce,
            status: s,
            n,
            samples,
        } => {
            w.put(&nonce.to_le_bytes());
            w.put(&s.t_us.to_le_bytes());
            w.put(&s.battery_v.to_le_bytes());
            w.put(&s.battery_pct.to_le_bytes());
            w.put(&s.charge_rate.to_le_bytes());
            w.put(&s.rtc_drift_ppm.to_le_bytes());
            w.put(&s.buffered.to_le_bytes());
            w.put(&s.dropped_samples.to_le_bytes());
            w.put(&s.boot_count.to_le_bytes());
            w.put(&[s.reset_reason, s.battery_chip]);
            w.put(&s.fw);
            let n = (*n as usize).min(MAX_SAMPLES);
            w.put(&[n as u8]);
            for x in &samples[..n] {
                w.put(&x.ts_s.to_le_bytes());
                w.put(&x.temp_cc.to_le_bytes());
                w.put(&x.rh_cp.to_le_bytes());
                w.put(&[x.flags]);
            }
            let l = &s.link;
            for x in [
                l.sends,
                l.send_fails,
                l.no_replies,
                l.sweeps,
                l.sweep_misses,
            ] {
                w.put(&x.to_le_bytes());
            }
        }
        Frame::Reply(r) => {
            w.put(&r.nonce.to_le_bytes());
            w.put(&[r.stored]);
            w.put(&r.epoch_us.to_le_bytes());
            w.put(&r.wake_s.to_le_bytes());
            w.put(&[r.flags]);
        }
        Frame::Fetch { offset } => w.put(&offset.to_le_bytes()),
        Frame::Chunk {
            sha,
            total,
            offset,
            n,
            data,
        } => {
            let n = (*n as usize).min(CHUNK);
            w.put(sha);
            w.put(&total.to_le_bytes());
            w.put(&offset.to_le_bytes());
            w.put(&[n as u8]);
            w.put(&data[..n]);
        }
    }
    w.n
}

/// `None` for anything that isn't exactly one of our frames: other devices share ESP-NOW.
pub fn decode(b: &[u8]) -> Option<Frame> {
    if b.len() < HEADER || b[0] != MAGIC || b[1] != VERSION {
        return None;
    }
    let mut r = R { b: &b[HEADER..] };
    match b[2] {
        DISCOVER if b.len() == HEADER => Some(Frame::Discover),
        HELLO if b.len() == HEADER + 1 && (1..=13).contains(&b[HEADER]) => {
            Some(Frame::Hello { channel: b[HEADER] })
        }
        DATA if b.len() >= DATA_FIXED => {
            let nonce = r.u16();
            let status = NodeStatus {
                t_us: r.i64(),
                battery_v: r.f32(),
                battery_pct: r.f32(),
                charge_rate: r.f32(),
                rtc_drift_ppm: r.u32() as i32,
                buffered: r.u16(),
                dropped_samples: r.u32(),
                boot_count: r.u32(),
                reset_reason: r.u8(),
                battery_chip: r.u8(),
                fw: r.take(),
                link: Link::default(),
            };
            let n = r.u8();
            let len = DATA_FIXED + n as usize * SAMPLE_LEN;
            if n as usize > MAX_SAMPLES || (b.len() != len && b.len() != len + LINK_LEN) {
                return None;
            }
            let mut status = status;
            let mut samples = [Sample::default(); MAX_SAMPLES];
            for s in &mut samples[..n as usize] {
                s.ts_s = r.u32();
                s.temp_cc = r.u16() as i16;
                s.rh_cp = r.u16();
                s.flags = r.u8();
            }
            if b.len() == len + LINK_LEN {
                status.link = Link {
                    sends: r.u32(),
                    send_fails: r.u32(),
                    no_replies: r.u32(),
                    sweeps: r.u32(),
                    sweep_misses: r.u32(),
                };
            }
            Some(Frame::Data {
                nonce,
                status,
                n,
                samples,
            })
        }
        REPLY if b.len() == REPLY_LEN => Some(Frame::Reply(Reply {
            nonce: r.u16(),
            stored: r.u8(),
            epoch_us: r.i64(),
            wake_s: r.u16(),
            flags: r.u8(),
        })),
        FETCH if b.len() == FETCH_LEN => Some(Frame::Fetch { offset: r.u32() }),
        CHUNK_KIND if b.len() >= CHUNK_FIXED => {
            let sha = r.take();
            let total = r.u32();
            let offset = r.u32();
            let n = r.u8();
            if n as usize > CHUNK || b.len() != CHUNK_FIXED + n as usize {
                return None;
            }
            let mut data = [0; CHUNK];
            data[..n as usize].copy_from_slice(&r.b[..n as usize]);
            Some(Frame::Chunk {
                sha,
                total,
                offset,
                n,
                data,
            })
        }
        _ => None,
    }
}

/// How many samples from the front of the ring can go in the next frame: those with epoch time,
/// up to the first without, at most `max`. Frames carry a prefix so a reply's count pops exactly
/// what was sent.
pub fn sendable_prefix(ring: &SampleRing, max: usize) -> usize {
    (0..ring.len().min(max))
        .take_while(|&i| Clock::sendable(&ring.get(i)))
        .count()
}

/// Applies the gateway's reply to a `Data` frame that carried `sent` samples under `nonce`. A
/// reply to some other frame changes nothing and returns `None`. Otherwise the ack always counts,
/// and the result is the clock sync's: `Err(step)` when the gateway's time was more than a day off
/// and was refused. Time from a gateway that has none yet (0), or none plausible, is skipped, as
/// `Ok(0)`.
pub fn apply_reply(
    clock: &mut Clock,
    ring: &mut SampleRing,
    nonce: u16,
    sent: u8,
    r: &Reply,
    rtc_us: i64,
) -> Option<Result<i64, i64>> {
    if r.nonce != nonce {
        return None;
    }
    let sync = if (crate::EPOCH_MIN_US..crate::EPOCH_MAX_US).contains(&r.epoch_us) {
        clock.sync(rtc_us, r.epoch_us)
    } else {
        Ok(0)
    };
    if sync.is_ok() && clock.synced != 0 {
        clock.freeze_unsynced(ring);
    }
    ring.pop(r.stored.min(sent) as usize);
    Some(sync)
}

/// A frame the gateway heard, by what `heard` makes of it.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // moved once per frame, like decode's Option<Frame>; no heap to box into
pub enum Heard<'a> {
    /// Tagged with its sender's key: the frame, and its tag, which a reply to it answers.
    Ours(Frame, &'a [u8]),
    /// One of ours, untagged or tagged with another key: a node flashed without its key, with
    /// another master's, or someone spoofing a node's MAC.
    Unsigned,
    /// Someone else's ESP-NOW, or ours from a newer version.
    Other,
}

/// What `b`, from the node whose key is `key`, is. Nothing but `Ours` is acted on.
pub fn heard<'a>(key: &[u8; 16], b: &'a [u8]) -> Heard<'a> {
    if let Some(f) = keys::open(key, Dir::ToGateway, b).and_then(decode) {
        return Heard::Ours(f, &b[b.len() - keys::TAG..]);
    }
    let untagged = b.len().checked_sub(keys::TAG).map_or(b, |n| &b[..n]);
    if decode(b).is_some() || decode(untagged).is_some() {
        Heard::Unsigned
    } else {
        Heard::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_round_trips_full() {
        let mut samples = [Sample::default(); MAX_SAMPLES];
        for (i, s) in samples.iter_mut().enumerate() {
            *s = Sample::new(1_700_000_000 + i as u32, 21.5, 40.0, 0);
        }
        let status = NodeStatus {
            t_us: 1_700_000_000_000_000,
            battery_v: 3.9,
            rtc_drift_ppm: -12,
            boot_count: 7,
            fw: *b"0.3.0\0\0\0\0\0\0\0",
            link: Link {
                sends: 5,
                send_fails: 1,
                no_replies: 2,
                sweeps: 3,
                sweep_misses: 4,
            },
            ..Default::default()
        };
        let f = Frame::Data {
            nonce: 9,
            status,
            n: MAX_SAMPLES as u8,
            samples,
        };
        let mut b = [0; FRAME_MAX];
        let len = encode(&f, &mut b);
        assert!(len + crate::keys::TAG <= FRAME_MAX);
        assert_eq!(decode(&b[..len]), Some(f));
        // a node from before Link: same frame, minus it
        let Some(Frame::Data { status: old, .. }) = decode(&b[..len - LINK_LEN]) else {
            panic!("old-format Data refused");
        };
        assert_eq!(old.link, Link::default());
        assert_eq!(old.boot_count, 7);
        assert_eq!(decode(&b[..len - 1]), None);
    }

    #[test]
    fn reply_and_hello_round_trip() {
        let mut b = [0; FRAME_MAX];
        for f in [
            Frame::Discover,
            Frame::Hello { channel: 6 },
            Frame::Reply(Reply {
                nonce: 3,
                stored: 16,
                epoch_us: 1_700_000_000_000_000,
                wake_s: 60,
                flags: 0,
            }),
        ] {
            let len = encode(&f, &mut b);
            assert_eq!(decode(&b[..len]), Some(f));
        }
    }

    #[test]
    fn update_frames_round_trip() {
        let mut b = [0; FRAME_MAX];
        let mut data = [0; CHUNK];
        data[..3].copy_from_slice(&[1, 2, 3]);
        for f in [
            Frame::Fetch { offset: 4096 },
            Frame::Chunk {
                sha: [7; 32],
                total: 500_000,
                offset: 4096,
                n: 3,
                data,
            },
            Frame::Chunk {
                sha: [7; 32],
                total: 500_000,
                offset: 0,
                n: CHUNK as u8,
                data: [9; CHUNK],
            },
        ] {
            let len = encode(&f, &mut b);
            assert!(len <= FRAME_MAX);
            assert_eq!(decode(&b[..len]), Some(f));
        }
        let len = encode(&Frame::Fetch { offset: 1 }, &mut b);
        assert_eq!(decode(&b[..len - 1]), None);
        let full = Frame::Chunk {
            sha: [0; 32],
            total: 1,
            offset: 0,
            n: 1,
            data,
        };
        let len = encode(&full, &mut b);
        b[len - 2] = 2; // claims a byte that isn't there
        assert_eq!(decode(&b[..len]), None);
    }

    #[test]
    fn decode_rejects_garbage() {
        let mut b = [0; FRAME_MAX];
        let r = Reply {
            nonce: 1,
            stored: 1,
            epoch_us: 1,
            wake_s: 60,
            flags: 0,
        };
        let len = encode(&Frame::Reply(r), &mut b);
        assert_eq!(decode(&b[..len - 1]), None); // truncated
        b[1] = VERSION + 1;
        assert_eq!(decode(&b[..len]), None); // other version
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&[0xAA; 40]), None); // someone else's ESP-NOW
        let n = encode(&Frame::Hello { channel: 14 }, &mut b);
        assert_eq!(decode(&b[..n]), None); // no such 2.4 GHz channel here
        let n = encode(&Frame::Hello { channel: 0 }, &mut b);
        assert_eq!(decode(&b[..n]), None);
        let mut d = [0; FRAME_MAX];
        let empty = Frame::Data {
            nonce: 0,
            status: NodeStatus::default(),
            n: 0,
            samples: [Sample::default(); MAX_SAMPLES],
        };
        let n = encode(&empty, &mut d);
        d[DATA_FIXED - 1] = MAX_SAMPLES as u8 + 1; // claims more samples than fit
        assert_eq!(decode(&d[..n]), None);
        d[DATA_FIXED - 1] = 1; // claims a sample that isn't there
        assert_eq!(decode(&d[..n]), None);
    }

    #[test]
    fn gateway_acts_only_on_tagged_frames() {
        let master = [7u8; 32];
        let mac = [1, 2, 3, 4, 5, 6];
        let key = keys::node_key(&master, &mac);
        let fetch = Frame::Fetch { offset: 128 };
        let mut b = [0; FRAME_MAX];
        let len = encode(&fetch, &mut b);
        let plain = b;
        let sealed = keys::seal(&key, Dir::ToGateway, &mut b, len);
        let tag = &b[len..sealed];
        assert_eq!(heard(&key, &b[..sealed]), Heard::Ours(fetch, tag));

        assert_eq!(heard(&key, &plain[..len]), Heard::Unsigned); // no key flashed
        let other = keys::node_key(&[8; 32], &mac);
        assert_eq!(heard(&other, &b[..sealed]), Heard::Unsigned); // another master's
        let neighbour = keys::node_key(&master, &[1, 2, 3, 4, 5, 7]);
        assert_eq!(heard(&neighbour, &b[..sealed]), Heard::Unsigned); // another node's MAC
        let mut toward_node = plain;
        let n = keys::seal(&key, Dir::ToNode, &mut toward_node, len);
        assert_eq!(heard(&key, &toward_node[..n]), Heard::Unsigned); // the gateway's own, bounced back
        for i in 0..sealed {
            let mut x = b;
            x[i] ^= 1;
            assert_ne!(
                heard(&key, &x[..sealed]),
                Heard::Ours(fetch, tag),
                "flip at {i}"
            );
        }
        assert_eq!(heard(&key, &b[..sealed - 1]), Heard::Other); // tag cut short: not a frame at all
        assert_eq!(heard(&key, &[]), Heard::Other);
        assert_eq!(heard(&key, &[0xAA; 40]), Heard::Other); // someone else's ESP-NOW
    }
}
