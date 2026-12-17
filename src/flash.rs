//! Flash, for both firmwares: which slot is running, from the MMU, and the logging around
//! `thermo_feathers::slots`, which decides everything else and is tested on the host. Each binary
//! includes this file (`#[path]`); the library stays free of hardware.

use esp_bootloader_esp_idf::partitions::{self, PARTITION_TABLE_MAX_LEN};
use esp_storage::FlashStorage;
use log::{error, info, warn};
use thermo_feathers::image;
use thermo_feathers::keys::Creds;
use thermo_feathers::slots::{self, Flash};
pub use thermo_feathers::slots::{SECTOR, Slot};

struct Storage<'a, 'd>(&'a mut FlashStorage<'d>);

impl Flash for Storage<'_, '_> {
    fn read(&mut self, at: u32, b: &mut [u8]) -> bool {
        self.0.read(at, b).is_ok()
    }
    fn write(&mut self, at: u32, b: &[u8]) -> bool {
        self.0.write(at, b).is_ok()
    }
}

/// The slot we booted from. `booted_partition` goes by the MMU, not partition types.
pub fn booted(flash: &mut FlashStorage) -> Option<Slot> {
    let mut buf = [0u8; PARTITION_TABLE_MAX_LEN];
    let pt = partitions::read_partition_table(flash, &mut buf).ok()?;
    let p = pt.booted_partition().ok()??;
    let n = p.raw_subtype().checked_sub(0x10).filter(|&n| n < 2)? as usize; // ota_0, ota_1
    Some(Slot {
        n,
        offset: p.offset(),
        len: p.len(),
    })
}

/// The slot we didn't boot from: where an update goes.
pub fn spare(flash: &mut FlashStorage) -> Option<Slot> {
    let n = 1 - booted(flash)?.n;
    slots::slot(&mut Storage(flash), n)
}

/// The running image's build ID: `version` and the image's own SHA-256.
pub fn build_id(flash: &mut FlashStorage, version: &str) -> [u8; 12] {
    let digest = booted(flash).and_then(|s| slots::digest(&mut Storage(flash), s));
    if digest.is_none() {
        warn!("can't read our own image's digest");
    }
    image::build_id(version, &digest.unwrap_or_default())
}

/// See `slots::verify`.
pub fn verify(flash: &mut FlashStorage, slot: Slot, project: &str) -> Result<u32, &'static str> {
    slots::verify(&mut Storage(flash), slot, project)
}

#[allow(dead_code)] // the gateway works keys out from the master secret
pub fn creds(flash: &mut FlashStorage) -> Option<Creds> {
    slots::creds(&mut Storage(flash))
}

/// See `slots::on_trial`.
pub fn on_trial(flash: &mut FlashStorage) -> bool {
    booted(flash).is_some_and(|b| slots::on_trial(&mut Storage(flash), b.n))
}

/// See `slots::confirm`. Returns whether this image was marked valid.
pub fn confirm(flash: &mut FlashStorage) -> bool {
    let done = booted(flash)
        .ok_or("can't tell which slot is running")
        .and_then(|b| slots::confirm(&mut Storage(flash), b.n));
    match done {
        Ok(()) => {
            info!("update confirmed: this image stays");
            true
        }
        Err(e) => {
            error!("couldn't mark this image valid ({e}); it rolls back at the next boot");
            false
        }
    }
}

/// See `slots::boot_next`.
pub fn boot_next(flash: &mut FlashStorage, slot: Slot) -> Result<(), &'static str> {
    slots::boot_next(&mut Storage(flash), slot)
}

/// See `slots::fall_back`. Returns whether it did; the caller restarts.
pub fn fall_back(flash: &mut FlashStorage, project: &str) -> bool {
    let Some(b) = booted(flash) else {
        return false;
    };
    match slots::fall_back(&mut Storage(flash), b.n, project) {
        Ok(retired) => {
            if !retired {
                warn!("couldn't mark the crashing image invalid");
            }
            error!("crashing: going back to the image in ota_{}", 1 - b.n);
            true
        }
        Err(e) => {
            warn!("crashing, and can't go back: {e}");
            false
        }
    }
}
