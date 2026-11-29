//! ESP app images, as espflash writes them: a 24-byte header, segments, a checksum padded to 16
//! bytes, then the image's own SHA-256 of everything before it. The app description sits at the
//! start of the first segment.

use crate::sha256::Sha256;

/// The project names in node and gateway images' app descriptions.
pub const NODE_PROJECT: &str = "thermo-node";
pub const GATEWAY_PROJECT: &str = "thermo-gateway";

const MAGIC: u8 = 0xE9;
const HEADER: u32 = 24;
const SEGMENTS_MAX: u8 = 16;
const DESC: usize = 32;
const DESC_MAGIC: u32 = 0xABCD_5432;
/// Bytes from the start of an image that hold its app description's version and project name.
pub const DESC_END: usize = DESC + 80;

/// Where the image's own SHA-256 starts. `read(offset, buf)` fills `buf` from the image and
/// returns false past its end; `max` is the most bytes the image can have.
pub fn digest_offset(mut read: impl FnMut(u32, &mut [u8]) -> bool, max: u32) -> Option<u32> {
    let mut h = [0u8; HEADER as usize];
    if !read(0, &mut h) || h[0] != MAGIC || h[23] != 1 || h[1] > SEGMENTS_MAX {
        return None;
    }
    let mut pos = HEADER;
    for _ in 0..h[1] {
        let mut s = [0u8; 8];
        if !read(pos, &mut s) {
            return None;
        }
        let len = u32::from_le_bytes([s[4], s[5], s[6], s[7]]);
        pos = pos.checked_add(8)?.checked_add(len)?;
        if pos > max {
            return None;
        }
    }
    let end = (pos & !15) + 16; // the checksum is the padding's last byte
    (end.checked_add(32)? <= max).then_some(end)
}

/// (version, project name) from the first DESC_END bytes of an image.
pub fn app_desc(b: &[u8]) -> Option<(&str, &str)> {
    let b = b.get(..DESC_END)?;
    if u32::from_le_bytes(b[DESC..DESC + 4].try_into().ok()?) != DESC_MAGIC {
        return None;
    }
    Some((
        field(&b[DESC + 16..DESC + 48])?,
        field(&b[DESC + 48..DESC + 80])?,
    ))
}

/// A NUL-padded string field.
fn field(f: &[u8]) -> Option<&str> {
    let n = f.iter().position(|&c| c == 0).unwrap_or(f.len());
    core::str::from_utf8(&f[..n]).ok()
}

/// Checks an image through `read` (as for `digest_offset`): an app image of `project`, whose own
/// SHA-256 holds. Returns its length and that digest. The project goes first, so a wrong image
/// isn't hashed.
pub fn verify(
    mut read: impl FnMut(u32, &mut [u8]) -> bool,
    max: u32,
    project: &str,
) -> Result<(u32, [u8; 32]), &'static str> {
    let mut head = [0u8; DESC_END];
    if !read(0, &mut head) {
        return Err("can't read the image");
    }
    if app_desc(&head).map(|d| d.1) != Some(project) {
        return Err(if project == NODE_PROJECT {
            "that isn't node firmware"
        } else {
            "that isn't gateway firmware"
        });
    }
    let at = digest_offset(&mut read, max).ok_or("not an ESP app image")?;
    let mut sha = Sha256::new();
    let mut buf = [0u8; 1024];
    let mut o = 0;
    while o < at {
        let n = (at - o).min(buf.len() as u32) as usize;
        if !read(o, &mut buf[..n]) {
            return Err("can't read the image");
        }
        sha.update(&buf[..n]);
        o += n as u32;
    }
    let mut want = [0u8; 32];
    if !read(at, &mut want) {
        return Err("can't read the image");
    }
    let got = sha.finalize();
    if got != want {
        return Err("the image is damaged: its SHA-256 doesn't match");
    }
    Ok((at + 32, got))
}

/// An uploaded image, whole in `img`: checked as `verify` does, with nothing after its end.
/// Returns its version and digest.
pub fn check_upload<'a>(img: &'a [u8], project: &str) -> Result<(&'a str, [u8; 32]), &'static str> {
    let read = |o: u32, b: &mut [u8]| match img.get(o as usize..o as usize + b.len()) {
        Some(s) => {
            b.copy_from_slice(s);
            true
        }
        None => false,
    };
    let (len, digest) = verify(read, img.len() as u32, project)?;
    if len as usize != img.len() {
        return Err("bytes after the image's end");
    }
    let (version, _) = app_desc(img).ok_or("no app description")?;
    Ok((version, digest))
}

/// What a node reports as its firmware: `<version>-<hex>`, the hex from the image's own SHA-256,
/// as much as fits in 12 bytes. Every build differs, even at the same version.
pub fn build_id(version: &str, digest: &[u8; 32]) -> [u8; 12] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut id = [0u8; 12];
    let v = version.len().min(12);
    id[..v].copy_from_slice(&version.as_bytes()[..v]);
    if v < 11 {
        id[v] = b'-';
        for (i, slot) in id[v + 1..].iter_mut().enumerate() {
            let b = digest[i / 2];
            *slot = HEX[(if i % 2 == 0 { b >> 4 } else { b & 15 }) as usize];
        }
    }
    id
}

/// A small image as espflash writes them, of `project` at `version`, with a real digest: a
/// header, two segments (the first with an app description), checksum padding, then the digest.
#[cfg(test)]
pub(crate) fn test_image(project: &str, version: &str) -> Vec<u8> {
    let mut b = vec![0u8; 24];
    b[0] = MAGIC;
    b[1] = 2;
    b[23] = 1;
    let mut seg1 = vec![0u8; 120];
    seg1[..4].copy_from_slice(&DESC_MAGIC.to_le_bytes());
    seg1[16..16 + version.len()].copy_from_slice(version.as_bytes());
    seg1[48..48 + project.len()].copy_from_slice(project.as_bytes());
    for seg in [seg1, vec![0xAA; 37]] {
        b.extend_from_slice(&0x3C00_0000u32.to_le_bytes());
        b.extend_from_slice(&(seg.len() as u32).to_le_bytes());
        b.extend_from_slice(&seg);
    }
    b.resize((b.len() & !15) + 16, 0); // padding and checksum
    let d = crate::sha256::sha256(&b);
    b.extend_from_slice(&d);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Vec<u8> {
        test_image(NODE_PROJECT, "0.4.0")
    }

    fn image_of(project: &str) -> Vec<u8> {
        test_image(project, "0.4.0")
    }

    fn reader(b: &[u8]) -> impl FnMut(u32, &mut [u8]) -> bool + '_ {
        |o, buf| match b.get(o as usize..o as usize + buf.len()) {
            Some(s) => {
                buf.copy_from_slice(s);
                true
            }
            None => false,
        }
    }

    #[test]
    fn finds_digest_and_description() {
        let b = image();
        let at = digest_offset(reader(&b), b.len() as u32).unwrap();
        assert_eq!(at as usize, b.len() - 32);
        assert_eq!(app_desc(&b), Some(("0.4.0", NODE_PROJECT)));
    }

    #[test]
    fn refuses_what_isnt_an_image() {
        let b = image();
        assert_eq!(digest_offset(reader(&b), b.len() as u32 - 1), None); // cut short
        let mut x = b.clone();
        x[23] = 0; // no digest appended
        assert_eq!(digest_offset(reader(&x), x.len() as u32), None);
        let mut x = b.clone();
        x[24 + 4..24 + 8].copy_from_slice(&u32::MAX.to_le_bytes()); // a segment past the end
        assert_eq!(digest_offset(reader(&x), x.len() as u32), None);
        assert_eq!(digest_offset(reader(&[0xFF; 64]), 64), None); // erased flash
        let mut x = b;
        x[DESC] ^= 1;
        assert_eq!(app_desc(&x), None);
    }

    #[test]
    fn uploads_checked() {
        let b = image();
        let (v, d) = check_upload(&b, NODE_PROJECT).unwrap();
        assert_eq!(v, "0.4.0");
        assert_eq!(d[..], b[b.len() - 32..]);
        let g = image_of(GATEWAY_PROJECT);
        assert!(check_upload(&g, GATEWAY_PROJECT).is_ok());

        // each project only takes its own
        assert_eq!(
            check_upload(&g, NODE_PROJECT),
            Err("that isn't node firmware")
        );
        assert_eq!(
            check_upload(&b, GATEWAY_PROJECT),
            Err("that isn't gateway firmware")
        );
        let mut x = b.clone();
        x.push(0);
        assert_eq!(
            check_upload(&x, NODE_PROJECT),
            Err("bytes after the image's end")
        );
        assert_eq!(
            check_upload(&b[..b.len() - 1], NODE_PROJECT),
            Err("not an ESP app image")
        );
        assert_eq!(
            check_upload(&b[..40], NODE_PROJECT),
            Err("can't read the image")
        );
        assert_eq!(check_upload(&[], NODE_PROJECT), Err("can't read the image"));
        // a flipped bit anywhere the digest covers, or in the digest itself
        for at in [0x40, 0x90, b.len() - 33, b.len() - 1] {
            let mut x = b.clone();
            x[at] ^= 0x10;
            assert_eq!(
                check_upload(&x, NODE_PROJECT),
                Err("the image is damaged: its SHA-256 doesn't match"),
                "flip at {at:#x}"
            );
        }
    }

    #[test]
    fn verify_reads_a_slot_bigger_than_the_image() {
        // as flash::verify does: the slot runs on past the image, erased
        let b = image();
        let mut slot = b.clone();
        slot.resize(4096, 0xFF);
        assert_eq!(
            verify(reader(&slot), slot.len() as u32, NODE_PROJECT),
            Ok((b.len() as u32, b[b.len() - 32..].try_into().unwrap()))
        );
        assert_eq!(
            verify(reader(&[0xFF; 4096]), 4096, NODE_PROJECT),
            Err("that isn't node firmware")
        ); // an erased slot
    }

    #[test]
    fn build_ids() {
        let d = [0xAB; 32];
        assert_eq!(&build_id("0.3.0", &d), b"0.3.0-ababab");
        assert_eq!(&build_id("0.10.0", &d), b"0.10.0-ababa");
        assert_eq!(&build_id("10.20.300-rc1", &d), b"10.20.300-rc"); // no room for the hex
    }
}
