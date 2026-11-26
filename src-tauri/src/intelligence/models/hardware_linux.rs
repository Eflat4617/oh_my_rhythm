//! Physical memory on Linux, for the install screen's 이 기기 row.

/// `MemTotal` of `/proc/meminfo` in bytes, or 0 when it cannot be read.
pub(super) fn ram_bytes() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| mem_total(&text))
        .unwrap_or(0)
}

fn mem_total(meminfo: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.trim().strip_suffix("kB"))
        .and_then(|kib| kib.trim().parse::<u64>().ok())
        .and_then(|kib| kib.checked_mul(1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_total_is_read_in_bytes() {
        let meminfo = "MemTotal:       15453560 kB\nMemFree:         5294484 kB\n";
        assert_eq!(mem_total(meminfo), Some(15_453_560 * 1024));
        for invalid in ["", "MemFree: 1 kB\n", "MemTotal: x kB\n", "MemTotal: 12\n"] {
            assert_eq!(mem_total(invalid), None, "{invalid:?}");
        }
        assert!(ram_bytes() > 0);
    }
}
