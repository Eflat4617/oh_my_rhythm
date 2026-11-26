//! Free space on Android without a child process (PHASE6-PLAN §2.6). The
//! desktop asks `df -Pk` (`hardware.rs`); an Android app runs `/system/bin/df`
//! only with SELinux denials in the log, so the same number, the blocks an
//! unprivileged process may still use, comes from `statvfs`. Backup
//! inspection and restore check it before they expand an archive. Tested on
//! the Linux host against `df`.
use std::path::Path;

// The statvfs fields are u64 on 64-bit targets and narrower on 32-bit ones.
#[allow(
    clippy::useless_conversion,
    reason = "the field types differ by target"
)]
pub(super) fn available_space(root: &Path) -> Result<u64, String> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(root.as_os_str().as_bytes())
        .map_err(|_| "사용 가능한 저장 공간을 확인하지 못했습니다.")?;
    let mut status = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path is NUL-terminated and `status` is valid for one write.
    if unsafe { libc::statvfs(path.as_ptr(), status.as_mut_ptr()) } != 0 {
        return Err("사용 가능한 저장 공간을 확인하지 못했습니다.".into());
    }
    // SAFETY: statvfs returned 0, so it filled `status`.
    let status = unsafe { status.assume_init() };
    u64::try_from(status.f_bavail)
        .ok()
        .zip(u64::try_from(status.f_frsize).ok())
        .and_then(|(blocks, size)| blocks.checked_mul(size))
        .ok_or_else(|| "사용 가능한 저장 공간을 읽지 못했습니다.".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn statvfs_reads_what_df_reads() {
        let directory = tempfile::tempdir().unwrap();
        let ours = super::available_space(directory.path()).unwrap();
        let output = std::process::Command::new("df")
            .arg("-Pk")
            .arg(directory.path())
            .output()
            .unwrap();
        let df: u64 = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .last()
            .unwrap()
            .split_whitespace()
            .nth(3)
            .unwrap()
            .parse::<u64>()
            .unwrap()
            * 1024;
        // Other processes write meanwhile; a few MiB either way is the same reading.
        assert!(
            ours.abs_diff(df) < 64 * 1024 * 1024,
            "statvfs {ours}, df {df}"
        );
        assert!(super::available_space(&directory.path().join("missing")).is_err());
    }
}
