//! How busy the computer is: all of it, as models run outside the app.

use sysinfo::System;

const GIB: f64 = (1_u64 << 30) as f64;

/// Rounded to what is shown, so that two that look the same are equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    /// Of all cores together, in percent.
    cpu: u32,
    /// In tenths of a gigabyte.
    memory_used: u64,
    /// In gigabytes.
    memory_total: u64,
}

impl Usage {
    fn new(cpu: f32, memory_used: u64, memory_total: u64) -> Self {
        Self {
            cpu: cpu.round().clamp(0., 100.) as u32,
            memory_used: (memory_used as f64 / GIB * 10.).round() as u64,
            memory_total: (memory_total as f64 / GIB).round() as u64,
        }
    }

    /// For example `16%`.
    pub fn cpu_label(&self) -> String {
        format!("{}%", self.cpu)
    }

    /// For example `13.1 / 18 GB`.
    pub fn memory_label(&self) -> String {
        let (whole, tenth) = (self.memory_used / 10, self.memory_used % 10);
        format!("{whole}.{tenth} / {} GB", self.memory_total)
    }

    /// Processor use from 0 to 1.
    pub fn cpu_ratio(&self) -> f32 {
        (self.cpu as f32 / 100.).clamp(0., 1.)
    }

    /// Memory use from 0 to 1.
    pub fn memory_ratio(&self) -> f32 {
        if self.memory_total == 0 {
            return 0.;
        }
        ((self.memory_used as f32 / 10.) / self.memory_total as f32).clamp(0., 1.)
    }

    /// Memory use in percent, rounded.
    pub fn memory_percent(&self) -> u32 {
        (self.memory_ratio() * 100.).round() as u32
    }
}

pub struct Meter(System);

impl Meter {
    /// Processor use is measured from here to the first reading, which has to
    /// be at least [`sysinfo::MINIMUM_CPU_UPDATE_INTERVAL`] later.
    pub fn start() -> Self {
        let mut system = System::new();
        system.refresh_cpu_usage();
        Self(system)
    }

    /// The memory in use now, and the processor use since the last reading.
    pub fn read(&mut self) -> Usage {
        self.0.refresh_cpu_usage();
        self.0.refresh_memory();
        Usage::new(
            self.0.global_cpu_usage(),
            self.0.used_memory(),
            self.0.total_memory(),
        )
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const BUSY: Usage = Usage {
        cpu: 100,
        memory_used: 1275,
        memory_total: 128,
    };

    #[test]
    fn labels_usage() {
        let gib = 1 << 30;
        let usage = Usage::new(15.6, 13 * gib + gib / 10, 18 * gib);
        assert_eq!(usage.cpu_label(), "16%");
        assert_eq!(usage.memory_label(), "13.1 / 18 GB");
        assert_eq!(Usage::new(100.4, 0, gib).cpu_label(), "100%");
        assert_eq!(BUSY.memory_label(), "127.5 / 128 GB");
        assert_eq!(usage.memory_percent(), 73);
        assert!((usage.memory_ratio() - 13.1 / 18.).abs() < 0.001);
        assert!((usage.cpu_ratio() - 0.16).abs() < 0.001);
        assert_eq!(BUSY.memory_percent(), 100);
        assert!((BUSY.memory_ratio() - 127.5 / 128.).abs() < 0.001);
        assert_eq!(Usage::new(0., 0, 0).memory_ratio(), 0.);
    }

    #[test]
    fn measures_this_computer() {
        let mut meter = Meter::start();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let usage = meter.read();
        println!("{usage:?}");
        assert!(usage.memory_used > 0 && usage.memory_total > 0);
        assert!(usage.memory_used <= usage.memory_total * 10);
    }
}
