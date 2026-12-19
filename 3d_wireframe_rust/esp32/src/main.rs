#![no_std]
#![no_main]

use esp_backtrace as _;
use esp_bootloader_esp_idf::esp_app_desc;
use esp_hal::gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::spi::Mode;
use esp_hal::spi::master::{Config as SpiConfig, Spi};
use esp_hal::time::{Instant, Rate};
use esp_hal::{Blocking, main};
use oak3d_esp32::protocol::PACKET_SIZE;
use oak3d_esp32::receiver::{HANDSHAKE_TIMEOUT_MS, Receiver, SpiXfer, Step};
use oak3d_esp32::stats::{SUMMARY_PERIOD_MS, Stats};

esp_app_desc!();

fn busy_wait_us(micros: u64) {
    let start = Instant::now();
    while start.elapsed().as_micros() < micros {}
}

struct BoardSpi<'d> {
    spi: Spi<'d, Blocking>,
    cs: Output<'d>,
    handshake: Input<'d>,
}

impl SpiXfer for BoardSpi<'_> {
    fn transfer(&mut self, tx: &[u8; PACKET_SIZE], rx: &mut [u8; PACKET_SIZE]) -> bool {
        self.cs.set_low();
        busy_wait_us(1);
        let mut buffer = *tx;
        let result = self.spi.transfer(&mut buffer);
        busy_wait_us(1);
        self.cs.set_high();
        match result {
            Ok(()) => {
                *rx = buffer;
                true
            }
            Err(_) => false,
        }
    }

    fn wait_handshake(&mut self, timeout_ms: u32) -> bool {
        let start = Instant::now();
        while self.handshake.is_high() {
            if start.elapsed().as_millis() >= timeout_ms as u64 {
                return false;
            }
        }
        true
    }
}

#[main]
fn main() -> ! {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    esp_log::init_uart!(peripherals);

    log::info!("oak3d-esp32 passive SPI preview monitor");
    log::info!(
        "SPI2 master 16 MHz mode 1: MOSI=GPIO13 MISO=GPIO12 SCLK=GPIO14 CS=GPIO15 HANDSHAKE=GPIO2"
    );

    let spi = Spi::new(
        peripherals.SPI2,
        SpiConfig::default()
            .with_frequency(Rate::from_mhz(16))
            .with_mode(Mode::_1),
    )
    .expect("SPI2 configuration")
    .with_sck(peripherals.GPIO14)
    .with_mosi(peripherals.GPIO13)
    .with_miso(peripherals.GPIO12);
    let cs = Output::new(peripherals.GPIO15, Level::High, OutputConfig::default());
    let handshake = Input::new(
        peripherals.GPIO2,
        InputConfig::default().with_pull(Pull::Up),
    );

    let board = BoardSpi {
        spi,
        cs,
        handshake,
    };
    let mut receiver = Receiver::new(board, Stats::new(0));
    let mut last_summary_ms = 0_u64;

    loop {
        let now_ms = Instant::now().duration_since_epoch().as_millis();
        if now_ms.saturating_sub(last_summary_ms) >= SUMMARY_PERIOD_MS {
            let summary = receiver.stats_mut().summary(now_ms, now_ms);
            log::info!("{}", summary);
            last_summary_ms = now_ms;
        }

        match receiver.poll_once(now_ms) {
            Step::Completed {
                first_frame: Some(first),
            } => log::info!("{}", first),
            Step::Completed { first_frame: None } => {}
            Step::NoMessage => {}
            Step::Aborted => {}
        }
    }
}

// Keep the handshake timeout constant referenced by this target's build.
const _: () = assert!(HANDSHAKE_TIMEOUT_MS == 250);
