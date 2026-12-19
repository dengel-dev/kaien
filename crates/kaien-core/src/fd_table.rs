//! Grow the controller's Linux descriptor table before spawning any workers.
//! A resize under load can block concurrent accepts and upstream connects
//! behind the same RCU grace period (NMA-3095).
use rustix::io::{fcntl_dupfd_cloexec, Errno};

pub(super) fn reserve() {
    // One temporary duplicate grows the table without occupying the intervening
    // slots or replacing an inherited descriptor. Linux retains the allocation
    // after close. This is a startup optimization, never a new file limit.
    let Ok(file) = std::fs::File::open("/dev/null") else {
        return;
    };
    for capacity in [1024, 512, 256, 128] {
        match fcntl_dupfd_cloexec(&file, capacity - 1) {
            Err(Errno::INVAL) => continue, // Above this process's soft limit.
            _ => return,                   // Drop the duplicate, or fall back on error.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn reserve_grows_table_without_leaks() {
        // Use a fresh process for each soft limit so other tests cannot
        // change its descriptor count or inherit a lower limit.
        const KEY: &str = "KAIEN_TEST_FD_CAPACITY";
        if let Ok(limit) = std::env::var(KEY) {
            let count = || fs::read_dir("/proc/self/fd").unwrap().count();
            let capacity = || {
                let status = fs::read_to_string("/proc/self/status").unwrap();
                status
                    .lines()
                    .find_map(|s| s.strip_prefix("FDSize:"))
                    .unwrap()
                    .trim()
                    .parse::<usize>()
                    .unwrap()
            };
            let before = count();
            let inherited_capacity = capacity();
            reserve();
            reserve();
            assert_eq!(count(), before);
            // Lowering the soft limit does not shrink an inherited Linux table.
            assert_eq!(
                capacity(),
                inherited_capacity.max(limit.parse::<usize>().unwrap())
            );
            return;
        }
        for limit in ["1024", "256", "64"] {
            let result = Command::new("sh")
                .args(["-c", r#"ulimit -Sn "$1" && exec "$2" --exact fd_table::tests::reserve_grows_table_without_leaks"#,
                       "test",limit])
                .arg(std::env::current_exe().unwrap())
                .env(KEY, limit)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        }
    }
}
