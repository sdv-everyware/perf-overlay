// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! What the process and the whole device use: CPU time and memory, as the kernel counts
//! them in /proc. Reading the files is apart from making numbers of them, so the numbers
//! are tested on texts.

use std::fs;
use std::time::Instant;

/// The counters at one moment. A counter that could not be read (a file the process may not
/// open) is None, and so is every number made from it: the rest still shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// When the counters were read.
    pub at: Instant,
    /// CPU time of this process so far, user and kernel, in clock ticks.
    pub process_ticks: Option<u64>,
    /// CPU time of the device so far, all cores together: (busy, total) in clock ticks.
    pub device_ticks: Option<(u64, u64)>,
    /// Memory of this process that is in RAM now, in kB.
    pub resident_kb: Option<u64>,
    /// Memory the device can still give out without swapping, in kB.
    pub available_kb: Option<u64>,
}

impl Reading {
    /// Reads the counters of this process and of the device.
    pub fn take(at: Instant) -> Self {
        let read = |path: &str| fs::read_to_string(path).ok();
        Self {
            at,
            process_ticks: read("/proc/self/stat").as_deref().and_then(process_ticks),
            device_ticks: read("/proc/stat").as_deref().and_then(device_ticks),
            resident_kb: read("/proc/self/status").as_deref().and_then(|s| kilobytes(s, "VmRSS")),
            available_kb: read("/proc/meminfo")
                .as_deref()
                .and_then(|s| kilobytes(s, "MemAvailable")),
        }
    }

    /// A reading without counters.
    pub fn none(at: Instant) -> Self {
        Self { at, process_ticks: None, device_ticks: None, resident_kb: None, available_kb: None }
    }
}

/// What was used between two readings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// CPU time of this process, in percent of one core: 200 is two cores busy.
    pub process_cpu: Option<f32>,
    /// CPU time of the device, in percent of all its cores.
    pub device_cpu: Option<f32>,
    /// Memory of this process in RAM, in MB.
    pub resident_mb: Option<f32>,
    /// Memory the device can still give out, in MB.
    pub available_mb: Option<f32>,
}

/// The usage from `before` to `now`. `ticks_per_second` is the kernel's clock tick rate
/// (`clock_ticks_per_second`). The memory is that of `now`.
pub fn usage(before: &Reading, now: &Reading, ticks_per_second: u64) -> Usage {
    let seconds = now.at.saturating_duration_since(before.at).as_secs_f32();
    let process_cpu = match (before.process_ticks, now.process_ticks) {
        (Some(a), Some(b)) if seconds > 0.0 && ticks_per_second > 0 => {
            Some(b.saturating_sub(a) as f32 / ticks_per_second as f32 / seconds * 100.0)
        }
        _ => None,
    };
    let device_cpu = match (before.device_ticks, now.device_ticks) {
        (Some((busy_a, total_a)), Some((busy_b, total_b))) if total_b > total_a => {
            Some(busy_b.saturating_sub(busy_a) as f32 / (total_b - total_a) as f32 * 100.0)
        }
        _ => None,
    };
    Usage {
        process_cpu,
        device_cpu,
        resident_mb: now.resident_kb.map(|kb| kb as f32 / 1024.0),
        available_mb: now.available_kb.map(|kb| kb as f32 / 1024.0),
    }
}

/// The kernel's clock ticks in a second, the unit of the CPU times in /proc.
pub fn clock_ticks_per_second() -> u64 {
    // SAFETY: sysconf reads a constant of the system and touches no memory of ours.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    // 100 is what Linux reports on every architecture when the call fails
    u64::try_from(ticks).ok().filter(|t| *t > 0).unwrap_or(100)
}

/// The CPU time of a process, user and kernel, from its `/proc/<pid>/stat`.
pub fn process_ticks(stat: &str) -> Option<u64> {
    // The name of the program is in brackets and may hold spaces and brackets itself: the
    // numbered fields start after the last closing one.
    let fields = &stat[stat.rfind(')')? + 1..];
    let mut fields = fields.split_ascii_whitespace();
    // The first field here is the state, field 3 of the file: utime is field 14, stime 15.
    let user: u64 = fields.nth(11)?.parse().ok()?;
    let kernel: u64 = fields.next()?.parse().ok()?;
    Some(user + kernel)
}

/// The CPU time of the device from `/proc/stat`, all cores together: (busy, total).
pub fn device_ticks(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|line| line.starts_with("cpu "))?;
    // user nice system idle iowait irq softirq steal; the guest times after them are in user
    let times: Vec<u64> = line
        .split_ascii_whitespace()
        .skip(1)
        .take(8)
        .map(|field| field.parse().ok())
        .collect::<Option<_>>()?;
    if times.len() < 5 {
        return None;
    }
    let total: u64 = times.iter().sum();
    let idle = times[3] + times[4];
    Some((total - idle, total))
}

/// A value in kB of `/proc/meminfo` or `/proc/<pid>/status`: the line `<key>:   <number> kB`.
pub fn kilobytes(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let value = line.strip_prefix(key)?.strip_prefix(':')?;
        value.split_ascii_whitespace().next()?.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // /proc/<pid>/stat of a process whose name holds a space and brackets: 250 ticks in user
    // mode (field 14) and 50 in the kernel (field 15)
    const PROCESS: &str = "4242 (my (odd) app) S 1 4242 4242 0 -1 4194560 900 0 3 0 250 50 7 8 20 0 23 0 1200 \
                           300000000 5000 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0";

    const DEVICE: &str = "cpu  1000 20 300 8000 80 10 30 0 0 0\n\
                          cpu0 500 10 150 4000 40 5 15 0 0 0\n\
                          cpu1 500 10 150 4000 40 5 15 0 0 0\n\
                          intr 12345\n";

    const MEMINFO: &str = "MemTotal:        3724664 kB\n\
                           MemFree:          812340 kB\n\
                           MemAvailable:    1945600 kB\n";

    const STATUS: &str = "Name:\tapp\nVmPeak:\t  300000 kB\nVmRSS:\t  217088 kB\nThreads:\t23\n";

    #[test]
    fn the_cpu_time_of_a_process_is_read_past_a_name_with_brackets() {
        assert_eq!(process_ticks(PROCESS), Some(300));
        assert_eq!(process_ticks("1 (short) S 1 2"), None, "a file that ends too early");
        assert_eq!(process_ticks(""), None);
    }

    #[test]
    fn the_cpu_time_of_the_device_is_busy_and_total_of_all_cores() {
        // total: 1000 + 20 + 300 + 8000 + 80 + 10 + 30 + 0; idle: 8000 + 80
        assert_eq!(device_ticks(DEVICE), Some((1360, 9440)));
        assert_eq!(device_ticks("cpu0 1 2 3 4 5\n"), None, "no line for all cores");
        assert_eq!(device_ticks("cpu  1 2 x 4 5\n"), None, "not a number");
    }

    #[test]
    fn a_value_is_found_by_its_whole_key() {
        assert_eq!(kilobytes(MEMINFO, "MemAvailable"), Some(1945600));
        assert_eq!(kilobytes(STATUS, "VmRSS"), Some(217088));
        assert_eq!(kilobytes(MEMINFO, "Mem"), None, "a key is not a prefix of another");
        assert_eq!(kilobytes(MEMINFO, "SwapFree"), None);
    }

    #[test]
    fn the_usage_is_what_was_spent_between_two_readings() {
        let start = Instant::now();
        let before = Reading {
            at: start,
            process_ticks: Some(300),
            device_ticks: Some((1360, 9440)),
            resident_kb: Some(100 * 1024),
            available_kb: Some(2048 * 1024),
        };
        // two seconds later: the process ran 100 ticks of 100 a second, the device was busy
        // for 200 of its 800 ticks
        let now = Reading {
            at: start + Duration::from_secs(2),
            process_ticks: Some(400),
            device_ticks: Some((1560, 10240)),
            resident_kb: Some(212 * 1024),
            available_kb: Some(1900 * 1024),
        };
        let usage = usage(&before, &now, 100);
        assert_eq!(usage.process_cpu, Some(50.0), "half a core");
        assert_eq!(usage.device_cpu, Some(25.0), "a quarter of all cores");
        assert_eq!(usage.resident_mb, Some(212.0), "the memory of the later reading");
        assert_eq!(usage.available_mb, Some(1900.0));
    }

    #[test]
    fn a_counter_that_is_missing_leaves_only_its_number_out() {
        let start = Instant::now();
        let before = Reading { process_ticks: Some(300), ..Reading::none(start) };
        let now = Reading {
            process_ticks: Some(350),
            resident_kb: Some(1024),
            ..Reading::none(start + Duration::from_secs(1))
        };
        let usage = usage(&before, &now, 100);
        assert_eq!(usage.process_cpu, Some(50.0));
        assert_eq!(usage.device_cpu, None);
        assert_eq!(usage.resident_mb, Some(1.0));
        assert_eq!(usage.available_mb, None);
    }

    #[test]
    fn two_readings_of_the_same_moment_give_no_cpu_number() {
        let at = Instant::now();
        let reading =
            Reading { process_ticks: Some(300), device_ticks: Some((1, 2)), ..Reading::none(at) };
        let usage = usage(&reading, &reading, 100);
        assert_eq!((usage.process_cpu, usage.device_cpu), (None, None));
    }

    #[test]
    fn this_process_and_this_machine_can_be_read() {
        let reading = Reading::take(Instant::now());
        assert!(reading.process_ticks.is_some(), "{reading:?}");
        assert!(reading.device_ticks.is_some_and(|(busy, total)| busy <= total), "{reading:?}");
        assert!(reading.resident_kb.is_some_and(|kb| kb > 0), "{reading:?}");
        assert!(reading.available_kb.is_some_and(|kb| kb > 0), "{reading:?}");
        assert!(clock_ticks_per_second() > 0);
    }
}
