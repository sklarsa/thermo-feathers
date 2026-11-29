//! App slots, otadata and creds as they sit in flash, through `Flash`: everything the firmware
//! decides about updates and rollbacks, apart from which slot is running, which only the MMU knows
//! (`booted()` in src/flash.rs). That's passed in, so the host tests can pretend any boot.

use crate::keys::{CREDS_LEN, Creds};
use crate::{image, otadata};

/// Flash, by byte address. `write` erases as it needs to, as esp-storage's `FlashStorage` does.
pub trait Flash {
    fn read(&mut self, at: u32, b: &mut [u8]) -> bool;
    fn write(&mut self, at: u32, b: &[u8]) -> bool;
}

pub const SECTOR: u32 = 4096;

/// The partition table: ESP-IDF's default place for it, and esp-bootloader-esp-idf's.
const TABLE: u32 = 0x8000;
const TABLE_MAX: u32 = 0xC00;
const ENTRY_MAGIC: [u8; 2] = [0xAA, 0x50];

/// Partition types and subtypes, as in partitions.csv.
const APP: u8 = 0;
const OTA_0: u8 = 0x10;
const DATA: u8 = 1;
const OTADATA: u8 = 0;
const CUSTOM: u8 = 0x40;
const CREDS: u8 = 0;

/// An app slot: which one (0 or 1), and where it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub n: usize,
    pub offset: u32,
    pub len: u32,
}

/// (offset, len), by raw type and subtype. Ours: esp-bootloader-esp-idf 0.6's `find_partition`
/// panics (`unreachable!`) on the first custom-type partition it passes, and partitions.csv starts
/// with three (0x40).
// ponytail: the table's MD5 entry isn't checked; the bootloader checks it before we run.
fn find(f: &mut impl Flash, ty: u8, sub: u8) -> Option<(u32, u32)> {
    let mut e = [0u8; 32];
    let word = |e: &[u8; 32], i: usize| u32::from_le_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]);
    for at in (TABLE..TABLE + TABLE_MAX).step_by(32) {
        if !f.read(at, &mut e) || e[..2] != ENTRY_MAGIC {
            return None;
        }
        if e[2] == ty && e[3] == sub {
            return Some((word(&e, 4), word(&e, 8)));
        }
    }
    None
}

/// App slot `n`.
pub fn slot(f: &mut impl Flash, n: usize) -> Option<Slot> {
    let (offset, len) = find(f, APP, OTA_0 + n as u8)?;
    Some(Slot { n, offset, len })
}

fn reader<F: Flash>(f: &mut F, base: u32) -> impl FnMut(u32, &mut [u8]) -> bool + '_ {
    move |o, b| f.read(base + o, b)
}

/// Checks the image in `slot`: see `image::verify`. Returns its length.
pub fn verify(f: &mut impl Flash, slot: Slot, project: &str) -> Result<u32, &'static str> {
    image::verify(reader(f, slot.offset), slot.len, project).map(|(len, _)| len)
}

/// The SHA-256 the image in `slot` carries, unchecked: what its build ID is made from.
pub fn digest(f: &mut impl Flash, slot: Slot) -> Option<[u8; 32]> {
    let at = image::digest_offset(reader(f, slot.offset), slot.len)?;
    let mut d = [0u8; 32];
    f.read(slot.offset + at, &mut d).then_some(d)
}

/// The node's keys, from its creds partition, which scripts/flash-node.sh writes.
pub fn creds(f: &mut impl Flash) -> Option<Creds> {
    let (at, _) = find(f, CUSTOM, CREDS)?;
    let mut b = [0u8; CREDS_LEN];
    f.read(at, &mut b).then_some(())?;
    Creds::from_bytes(&b)
}

/// otadata's address and its two entries.
fn read_otadata(f: &mut impl Flash) -> Option<(u32, [u8; 32], [u8; 32])> {
    let (at, _) = find(f, DATA, OTADATA)?;
    let (mut e0, mut e1) = ([0u8; 32], [0u8; 32]);
    (f.read(at, &mut e0) && f.read(at + otadata::ENTRY_1, &mut e1)).then_some((at, e0, e1))
}

fn write_entry(f: &mut impl Flash, at: u32, (which, e): (usize, [u8; 32])) -> bool {
    f.write(at + which as u32 * otadata::ENTRY_1, &e)
}

/// otadata's current entry, `(at, which, seq, state)`, if it names `booted`. When the bootloader
/// couldn't load the new image and fell through to the old one, it doesn't.
fn current_booted(f: &mut impl Flash, booted: usize) -> Option<(u32, usize, u32, u32)> {
    let (at, e0, e1) = read_otadata(f)?;
    let (which, seq, state) = otadata::current(&e0, &e1)?;
    (otadata::slot_of(seq) == booted).then_some((at, which, seq, state))
}

/// Whether this boot of slot `booted` is a new image's trial: the bootloader marked it pending,
/// and abandons it at the next boot unless it's confirmed first.
pub fn on_trial(f: &mut impl Flash, booted: usize) -> bool {
    current_booted(f, booted).is_some_and(|c| c.3 == otadata::PENDING_VERIFY)
}

/// Keeps the image in slot `booted`: the bootloader won't roll it back.
pub fn confirm(f: &mut impl Flash, booted: usize) -> Result<(), &'static str> {
    let (at, which, seq, _) = current_booted(f, booted).ok_or("otadata doesn't name this slot")?;
    write_entry(f, at, (which, otadata::entry(seq, otadata::VALID)))
        .then_some(())
        .ok_or("otadata write")
}

/// Points otadata at `slot`, on trial, for the next boot.
pub fn boot_next(f: &mut impl Flash, slot: Slot) -> Result<(), &'static str> {
    let (at, e0, e1) = read_otadata(f).ok_or("no otadata")?;
    write_entry(f, at, otadata::switch_to(&e0, &e1, slot.n))
        .then_some(())
        .ok_or("otadata write")
}

/// For a confirmed image in slot `booted` that keeps crashing: boot the other slot again if
/// otadata still names it as a good image and it's an intact `project` image (a failed update may
/// have half overwritten it since). Returns whether the crashing image was also marked invalid;
/// the switch alone boots the other. The caller restarts.
pub fn fall_back(f: &mut impl Flash, booted: usize, project: &str) -> Result<bool, &'static str> {
    let other = slot(f, 1 - booted).ok_or("no other app slot")?;
    verify(f, other, project)?;
    let (at, e0, e1) = read_otadata(f).ok_or("no otadata")?;
    let [switch, retire] =
        otadata::fall_back(&e0, &e1, booted).ok_or("no earlier image to go back to")?;
    // the first write does the switching; the second only keeps the two from taking turns
    if !write_entry(f, at, switch) {
        return Err("otadata write");
    }
    Ok(write_entry(f, at, retire))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{GATEWAY_PROJECT, NODE_PROJECT, test_image};
    use otadata::{ABORTED, NEW, PENDING_VERIFY};

    /// 4 MB of flash, as on the boards, erased; `writes_left` makes the next writes fail.
    struct Mem {
        b: Vec<u8>,
        writes_left: usize,
    }

    impl Flash for Mem {
        fn read(&mut self, at: u32, b: &mut [u8]) -> bool {
            match self.b.get(at as usize..at as usize + b.len()) {
                Some(s) => {
                    b.copy_from_slice(s);
                    true
                }
                None => false,
            }
        }
        fn write(&mut self, at: u32, b: &[u8]) -> bool {
            if self.writes_left == 0 {
                return false;
            }
            self.writes_left -= 1;
            match self.b.get_mut(at as usize..at as usize + b.len()) {
                Some(s) => {
                    s.copy_from_slice(b);
                    true
                }
                None => false,
            }
        }
    }

    /// A partition table entry's field from partitions.csv: a name or a number.
    fn field(s: &str) -> u32 {
        match s {
            "app" | "ota" => 0,
            "data" => 1,
            "ota_0" => 0x10,
            "ota_1" => 0x11,
            _ => u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap(),
        }
    }

    /// Erased flash with partitions.csv's table written where the bootloader reads it.
    fn board() -> Mem {
        let mut m = Mem {
            b: vec![0xFF; 0x40_0000],
            writes_left: usize::MAX,
        };
        let csv = include_str!("../partitions.csv");
        let rows = csv
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty());
        for (i, row) in rows.enumerate() {
            let f: Vec<&str> = row.split(',').map(str::trim).collect();
            let mut e = [0xFFu8; 32];
            e[..2].copy_from_slice(&ENTRY_MAGIC);
            e[2] = field(f[1]) as u8;
            e[3] = field(f[2]) as u8;
            e[4..8].copy_from_slice(&field(f[3]).to_le_bytes());
            e[8..12].copy_from_slice(&field(f[4]).to_le_bytes());
            assert!(m.write(TABLE + 32 * i as u32, &e));
        }
        m
    }

    fn put(m: &mut Mem, n: usize, img: &[u8]) {
        let s = slot(m, n).unwrap();
        assert!(m.write(s.offset, img));
    }

    fn otadata(m: &mut Mem) -> ([u8; 32], [u8; 32]) {
        let (_, e0, e1) = read_otadata(m).unwrap();
        (e0, e1)
    }

    /// ESP-IDF's bootloader, as far as these tests need it: the current entry picks the slot
    /// (slot 0 with none), a NEW image boots PENDING_VERIFY, and one still pending at the next
    /// boot is ABORTED and the slot before it boots. Returns the slot it boots.
    fn bootloader(m: &mut Mem) -> usize {
        let (at, e0, e1) = read_otadata(m).unwrap();
        let Some((which, seq, state)) = otadata::current(&e0, &e1) else {
            return 0;
        };
        let next = match state {
            NEW => PENDING_VERIFY,
            PENDING_VERIFY => ABORTED,
            _ => return otadata::slot_of(seq),
        };
        assert!(write_entry(m, at, (which, otadata::entry(seq, next))));
        if next == ABORTED {
            return bootloader(m);
        }
        otadata::slot_of(seq)
    }

    #[test]
    fn finds_partitions_csv() {
        let mut m = board();
        let s = |offset, len| (offset, len);
        assert_eq!(
            slot(&mut m, 0),
            Some(Slot {
                n: 0,
                offset: 0x10000,
                len: 0x1F0000
            })
        );
        assert_eq!(
            slot(&mut m, 1),
            Some(Slot {
                n: 1,
                offset: 0x200000,
                len: 0x1F0000
            })
        );
        assert_eq!(find(&mut m, DATA, OTADATA), Some(s(0xC000, 0x2000)));
        assert_eq!(find(&mut m, CUSTOM, CREDS), Some(s(0x9000, 0x1000)));
        assert_eq!(slot(&mut m, 2), None);
        assert_eq!(
            find(
                &mut Mem {
                    b: vec![0xFF; 0x10000],
                    writes_left: 0
                },
                APP,
                OTA_0
            ),
            None
        );
    }

    #[test]
    fn creds_from_their_partition() {
        let mut m = board();
        assert_eq!(creds(&mut m), None); // a board flashed without them
        let c = Creds::for_node(&[7; 32], &[1, 2, 3, 4, 5, 6]);
        assert!(m.write(0x9000, &c.to_bytes()));
        assert_eq!(creds(&mut m), Some(c));
    }

    /// Updates take turns between the slots: a confirmed update to `n`, from whatever runs now.
    fn update(m: &mut Mem, n: usize, version: &str) {
        put(m, n, &test_image(NODE_PROJECT, version));
        let s = slot(m, n).unwrap();
        boot_next(m, s).unwrap();
        assert_eq!(bootloader(m), n);
        assert!(on_trial(m, n));
        confirm(m, n).unwrap();
        assert!(!on_trial(m, n));
    }

    /// USB flash, then two updates: slot 0 runs 0.6.0, confirmed; slot 1 holds 0.5.0, which
    /// otadata still names as good.
    fn two_updates() -> Mem {
        let mut m = usb_flashed();
        update(&mut m, 1, "0.5.0");
        update(&mut m, 0, "0.6.0");
        m
    }

    /// 0.4.0 in slot 0 as scripts/flash-node.sh leaves a board: otadata's first entry says
    /// slot 0 is good.
    fn usb_flashed() -> Mem {
        let mut m = board();
        put(&mut m, 0, &test_image(NODE_PROJECT, "0.4.0"));
        let (at, _) = find(&mut m, DATA, OTADATA).unwrap();
        assert!(write_entry(
            &mut m,
            at,
            (0, otadata::entry(1, otadata::VALID))
        ));
        assert_eq!(bootloader(&mut m), 0);
        m
    }

    /// The whole life of an update, then a confirmed image crashing and going back by hand.
    #[test]
    fn updates_then_fall_back() {
        let mut m = usb_flashed();
        assert!(!on_trial(&mut m, 0));
        let v1 = test_image(NODE_PROJECT, "0.4.0");
        let s0 = slot(&mut m, 0).unwrap();
        assert_eq!(digest(&mut m, s0).unwrap()[..], v1[v1.len() - 32..]);
        let v2 = test_image(NODE_PROJECT, "0.5.0");
        put(&mut m, 1, &v2);
        let s1 = slot(&mut m, 1).unwrap();
        assert_eq!(verify(&mut m, s1, NODE_PROJECT), Ok(v2.len() as u32));
        update(&mut m, 1, "0.5.0");
        assert_eq!(bootloader(&mut m), 1); // kept
        // the first update keeps crashing: back to the USB-flashed image, whose entry the script
        // wrote, and slot 1 can't be gone back to after
        assert_eq!(fall_back(&mut m, 1, NODE_PROJECT), Ok(true));
        assert_eq!(bootloader(&mut m), 0);
        assert!(!on_trial(&mut m, 0));
        assert_eq!(
            fall_back(&mut m, 0, NODE_PROJECT),
            Err("no earlier image to go back to")
        );
        // and updates carry on from there
        update(&mut m, 1, "0.6.0");
        assert_eq!(fall_back(&mut m, 1, NODE_PROJECT), Ok(true));
        assert_eq!(bootloader(&mut m), 0);
    }

    /// Flashed with espflash alone, otadata erased: nothing says the image is good, so a first
    /// update that keeps crashing can't be gone back from. scripts/flash-node.sh is why not.
    #[test]
    fn no_fall_back_without_flash_node_script() {
        let mut m = board();
        put(&mut m, 0, &test_image(NODE_PROJECT, "0.4.0"));
        assert_eq!(bootloader(&mut m), 0);
        update(&mut m, 1, "0.5.0");
        assert_eq!(
            fall_back(&mut m, 1, NODE_PROJECT),
            Err("no earlier image to go back to")
        );
    }

    #[test]
    fn unconfirmed_update_rolls_back_and_the_next_one_still_works() {
        let mut m = board();
        put(&mut m, 0, &test_image(NODE_PROJECT, "0.4.0"));
        put(&mut m, 1, &test_image(NODE_PROJECT, "0.5.0"));
        let spare = slot(&mut m, 1).unwrap();
        boot_next(&mut m, spare).unwrap();
        assert_eq!(bootloader(&mut m), 1);
        // never reached the gateway: the next boot goes back, and nothing names slot 1 as ours
        assert_eq!(bootloader(&mut m), 0);
        assert!(!on_trial(&mut m, 0));
        assert_eq!(confirm(&mut m, 1), Err("otadata doesn't name this slot"));
        // and a second try at slot 1 boots it on trial again
        boot_next(&mut m, spare).unwrap();
        assert_eq!(bootloader(&mut m), 1);
        assert!(on_trial(&mut m, 1));
    }

    /// The bootloader couldn't load the new image and fell through to the old one: otadata names
    /// slot 1 while slot 0 runs. Slot 0 mustn't think it's on trial, or confirm slot 1's entry.
    #[test]
    fn bootloader_fell_through() {
        let mut m = board();
        put(&mut m, 0, &test_image(NODE_PROJECT, "0.4.0"));
        let s1 = slot(&mut m, 1).unwrap();
        boot_next(&mut m, s1).unwrap(); // slot 1 never written
        assert_eq!(bootloader(&mut m), 1); // names it; the real one would fall through to 0
        let before = otadata(&mut m);
        assert!(!on_trial(&mut m, 0));
        assert_eq!(confirm(&mut m, 0), Err("otadata doesn't name this slot"));
        assert_eq!(otadata(&mut m), before);
    }

    #[test]
    fn no_fall_back_onto_a_bad_image() {
        let mut m = two_updates();
        let before = otadata(&mut m);
        // a later update to slot 1 died part way: its first sector is new, the rest old
        let mut half = test_image(NODE_PROJECT, "0.7.0");
        half.truncate(64);
        put(&mut m, 1, &half);
        assert_eq!(
            fall_back(&mut m, 0, NODE_PROJECT),
            Err("the image is damaged: its SHA-256 doesn't match")
        );
        // gateway firmware in a node's slot
        put(&mut m, 1, &test_image(GATEWAY_PROJECT, "0.5.0"));
        assert_eq!(
            fall_back(&mut m, 0, NODE_PROJECT),
            Err("that isn't node firmware")
        );
        assert_eq!(otadata(&mut m), before); // neither touched otadata

        put(&mut m, 1, &test_image(NODE_PROJECT, "0.5.0"));
        assert_eq!(fall_back(&mut m, 0, NODE_PROJECT), Ok(true));
        assert_eq!(bootloader(&mut m), 1);
    }

    #[test]
    fn fall_back_when_writes_fail() {
        let mut m = two_updates();
        let before = otadata(&mut m);
        m.writes_left = 0;
        assert_eq!(fall_back(&mut m, 0, NODE_PROJECT), Err("otadata write"));
        assert_eq!(otadata(&mut m), before);
        // the switch written, the retire not (a power cut between): slot 1 boots anyway
        m.writes_left = 1;
        assert_eq!(fall_back(&mut m, 0, NODE_PROJECT), Ok(false));
        m.writes_left = usize::MAX;
        assert_eq!(bootloader(&mut m), 1);
    }
}
