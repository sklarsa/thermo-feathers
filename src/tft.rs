//! Hardware drivers for the Adafruit 3.5" 480×320 TFT FeatherWing V2 (PID 3651) on the
//! ESP32-S3 Feather:
//! - HX8357D display over SPI2 (CS = GPIO9, DC = GPIO10, SCK = GPIO36, MOSI = GPIO35, MISO = GPIO37)
//! - TSC2007 resistive touch controller over I2C0 at 0x48 (SDA = GPIO3, SCL = GPIO4)

use embassy_futures::yield_now;
use embassy_time::Timer;
use esp_hal::{Blocking, gpio::Output, i2c::master::I2c, spi::master::Spi};
use log::{info, warn};
use thermo_feathers::display::WIDTH;

/// HX8357D command bytes (from Adafruit_HX8357).
const SWRESET: u8 = 0x01;
const SLPOUT: u8 = 0x11;
const DISPON: u8 = 0x29;
const CASET: u8 = 0x2A;
const PASET: u8 = 0x2B;
const RAMWR: u8 = 0x2C;
const TEON: u8 = 0x35;
const MADCTL: u8 = 0x36;
const COLMOD: u8 = 0x3A;
const TEARLINE: u8 = 0x44;
const SETOSC: u8 = 0xB0;
const SETPWR1: u8 = 0xB1;
const SETRGB: u8 = 0xB3;
const SETCYC: u8 = 0xB4;
const SETCOM: u8 = 0xB6;
const SETC: u8 = 0xB9;
const SETSTBA: u8 = 0xC0;
const SETPANEL: u8 = 0xCC;
const SETGAMMA: u8 = 0xE0;

/// Landscape 480×320 (`MADCTL_MV | MADCTL_MY | MADCTL_RGB`, rotation 1).
/// Use `0x60` (`MADCTL_MX | MADCTL_MV`) to rotate 180° if mounted upside down.
const MADCTL_LANDSCAPE: u8 = 0xA0;

const SPI_CHUNK: usize = 4096;

pub struct Hx8357d {
    spi: Spi<'static, Blocking>,
    cs: Output<'static>,
    dc: Output<'static>,
    /// MicroSD CS kept HIGH so an inserted card never drives MISO during TFT transfers.
    _sd_cs: Output<'static>,
}

impl Hx8357d {
    pub fn new(
        spi: Spi<'static, Blocking>,
        cs: Output<'static>,
        dc: Output<'static>,
        sd_cs: Output<'static>,
    ) -> Self {
        Self {
            spi,
            cs,
            dc,
            _sd_cs: sd_cs,
        }
    }

    fn cmd(&mut self, c: u8, data: &[u8]) {
        self.cs.set_low();
        self.dc.set_low();
        let _ = self.spi.write(&[c]);
        if !data.is_empty() {
            self.dc.set_high();
            let _ = self.spi.write(data);
        }
        self.cs.set_high();
    }

    pub async fn init(&mut self) {
        self.cmd(SWRESET, &[]);
        Timer::after_millis(150).await;

        self.cmd(SETC, &[0xFF, 0x83, 0x57]);
        Timer::after_millis(300).await;

        self.cmd(SETRGB, &[0x80, 0x00, 0x06, 0x06]);
        self.cmd(SETCOM, &[0x25]);
        self.cmd(SETOSC, &[0x68]);
        self.cmd(SETPANEL, &[0x05]);
        self.cmd(SETPWR1, &[0x00, 0x15, 0x1C, 0x1C, 0x83, 0xAA]);
        self.cmd(SETSTBA, &[0x50, 0x50, 0x01, 0x3C, 0x1E, 0x08]);
        self.cmd(SETCYC, &[0x02, 0x40, 0x00, 0x2A, 0x2A, 0x0D, 0x78]);
        self.cmd(
            SETGAMMA,
            &[
                0x02, 0x0A, 0x11, 0x1D, 0x23, 0x35, 0x41, 0x4B, 0x4B, 0x42, 0x3A, 0x27, 0x1B, 0x08,
                0x09, 0x03, 0x02, 0x0A, 0x11, 0x1D, 0x23, 0x35, 0x41, 0x4B, 0x4B, 0x42, 0x3A, 0x27,
                0x1B, 0x08, 0x09, 0x03, 0x00, 0x01,
            ],
        );
        self.cmd(COLMOD, &[0x55]); // 16-bit RGB565
        self.cmd(MADCTL, &[MADCTL_LANDSCAPE]);
        self.cmd(TEON, &[0x00]);
        self.cmd(TEARLINE, &[0x00, 0x02]);
        self.cmd(SLPOUT, &[]);
        Timer::after_millis(150).await;
        self.cmd(DISPON, &[]);
        Timer::after_millis(50).await;
        info!("tft: HX8357D initialized (480x320)");
    }

    /// Streams a horizontal band (`y0 .. y0 + h`, big-endian RGB565) to the panel, yielding
    /// between chunks so WiFi, ESP-NOW, and the watchdog never stall.
    pub async fn write_band(&mut self, y0: u16, h: u16, bytes: &[u8]) {
        let x1 = (WIDTH - 1) as u16;
        let y1 = y0 + h - 1;
        self.cmd(CASET, &[0, 0, (x1 >> 8) as u8, x1 as u8]);
        self.cmd(
            PASET,
            &[(y0 >> 8) as u8, y0 as u8, (y1 >> 8) as u8, y1 as u8],
        );

        self.cs.set_low();
        self.dc.set_low();
        let _ = self.spi.write(&[RAMWR]);
        self.dc.set_high();
        for chunk in bytes.chunks(SPI_CHUNK) {
            let _ = self.spi.write(chunk);
            yield_now().await;
        }
        self.cs.set_high();
    }
}

/// TSC2007 I2C resistive touch controller (FeatherWing V2, default address 0x48).
const TSC2007_ADDR: u8 = 0x48;
/// 12-bit mode, ADC on / IRQ off during sampling.
const TSC_MEASURE_X: u8 = 0xC4;
const TSC_MEASURE_Y: u8 = 0xD4;
const TSC_MEASURE_Z1: u8 = 0xE4;
/// Power down between reads, PENIRQ enabled.
const TSC_POWERDOWN: u8 = 0x00;

/// Minimum Z1 pressure reading to count as a press.
const Z1_MIN: u16 = 120;
/// Typical 12-bit ADC edges on the 3.5" resistive panel.
const RAW_MIN: i32 = 240;
const RAW_MAX: i32 = 3860;

pub struct Tsc2007 {
    i2c: I2c<'static, Blocking>,
    _i2c_power: Output<'static>,
    present: bool,
    was_down: bool,
}

impl Tsc2007 {
    pub fn new(mut i2c: I2c<'static, Blocking>, i2c_power: Output<'static>) -> Self {
        let mut buf = [0u8; 2];
        let present = i2c.write(TSC2007_ADDR, &[TSC_POWERDOWN]).is_ok()
            && i2c.read(TSC2007_ADDR, &mut buf).is_ok();
        if present {
            info!("touch: TSC2007 detected at 0x{TSC2007_ADDR:02x}");
        } else {
            warn!("touch: TSC2007 not detected at 0x{TSC2007_ADDR:02x} (touch disabled)");
        }
        Self {
            i2c,
            _i2c_power: i2c_power,
            present,
            was_down: false,
        }
    }

    async fn read_adc(&mut self, cmd: u8) -> Option<u16> {
        self.i2c.write(TSC2007_ADDR, &[cmd]).ok()?;
        Timer::after_micros(300).await;
        let mut b = [0u8; 2];
        self.i2c.read(TSC2007_ADDR, &mut b).ok()?;
        Some(((b[0] as u16) << 4) | ((b[1] as u16) >> 4))
    }

    /// Returns `Some((x, y))` in 480×320 display coordinates while touched, `None` when released.
    pub async fn sample(&mut self) -> Option<(i32, i32)> {
        if !self.present {
            return None;
        }
        let z1 = self.read_adc(TSC_MEASURE_Z1).await?;
        if !(Z1_MIN..4090).contains(&z1) {
            let _ = self.i2c.write(TSC2007_ADDR, &[TSC_POWERDOWN]);
            self.was_down = false;
            return None;
        }
        let rx1 = self.read_adc(TSC_MEASURE_X).await?;
        let ry1 = self.read_adc(TSC_MEASURE_Y).await?;
        let rx2 = self.read_adc(TSC_MEASURE_X).await?;
        let ry2 = self.read_adc(TSC_MEASURE_Y).await?;
        let z_end = self.read_adc(TSC_MEASURE_Z1).await?;
        let _ = self.i2c.write(TSC2007_ADDR, &[TSC_POWERDOWN]);

        if !(Z1_MIN..4090).contains(&z_end) {
            self.was_down = false;
            return None;
        }
        let rx = ((rx1 as i32 + rx2 as i32) / 2).clamp(RAW_MIN, RAW_MAX);
        let ry = ((ry1 as i32 + ry2 as i32) / 2).clamp(RAW_MIN, RAW_MAX);

        // Rotation 1 (MADCTL 0xA0): raw Y spans 480px width, inverted raw X spans 320px height.
        let sx = ((ry - RAW_MIN) * 479 / (RAW_MAX - RAW_MIN)).clamp(0, 479);
        let sy = ((RAW_MAX - rx) * 319 / (RAW_MAX - RAW_MIN)).clamp(0, 319);
        if !self.was_down {
            info!("touch: raw=({rx},{ry},z={z1}) -> ({sx},{sy})");
            self.was_down = true;
        }
        Some((sx, sy))
    }
}
