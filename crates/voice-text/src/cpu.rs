//! Whether this processor can recognize speech at a useful speed, and which of its cores do it.

/// Most threads recognition uses, itself included.
#[cfg_attr(windows, allow(dead_code))]
const MAX_THREADS: usize = 4;

/// What is missing here, or None when recognition can run: a 64-bit processor and, on ARM, the
/// dot product instructions (phones from about 2018 on). Without them the recognizer still works,
/// several times slower.
pub fn missing() -> Option<&'static str> {
    #[cfg(not(target_pointer_width = "64"))]
    return Some("64bit");
    #[cfg(all(target_pointer_width = "64", target_arch = "aarch64"))]
    return if std::arch::is_aarch64_feature_detected!("dotprod") { None } else { Some("dotprod") };
    #[cfg(all(target_pointer_width = "64", target_arch = "x86_64"))]
    return if std::arch::is_x86_feature_detected!("avx2") { None } else { Some("avx2") };
    #[cfg(all(target_pointer_width = "64", not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
    return Some("processor");
}

/// With this much memory or less the feature is not offered: the model would push everything else
/// out of it. In bytes.
pub const LOW_MEMORY: u64 = 4 << 30;

/// The memory of this device, in bytes; None where the system does not say.
#[cfg(target_vendor = "apple")]
pub fn total_memory() -> Option<u64> {
    let mut bytes = 0u64;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: the name is NUL-terminated and `bytes` has the size given.
    let ok = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut bytes).cast(), &mut size, std::ptr::null_mut(), 0) == 0 };
    (ok && bytes > 0).then_some(bytes)
}

#[cfg(any(target_os = "android", target_os = "linux"))]
pub fn total_memory() -> Option<u64> {
    meminfo_total(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(windows)]
pub fn total_memory() -> Option<u64> {
    let mut status = windows::MemoryStatusEx { length: std::mem::size_of::<windows::MemoryStatusEx>() as u32, ..Default::default() };
    // SAFETY: the structure has the layout the call expects and says its own size.
    let ok = unsafe { windows::GlobalMemoryStatusEx(&mut status) != 0 };
    ok.then_some(status.total_phys)
}

#[cfg(not(any(target_vendor = "apple", target_os = "android", target_os = "linux", windows)))]
pub fn total_memory() -> Option<u64> {
    None
}

/// "MemTotal:       16384256 kB", the first line of /proc/meminfo.
#[cfg_attr(not(any(target_os = "android", target_os = "linux")), allow(dead_code))]
fn meminfo_total(text: &str) -> Option<u64> {
    let line = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
    line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|kb| kb * 1024)
}

/// The few calls of the Windows API used here.
#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    /// MEMORYSTATUSEX.
    #[repr(C)]
    #[derive(Default)]
    pub struct MemoryStatusEx {
        pub length: u32,
        pub memory_load: u32,
        pub total_phys: u64,
        pub avail_phys: u64,
        pub total_page_file: u64,
        pub avail_page_file: u64,
        pub total_virtual: u64,
        pub avail_virtual: u64,
        pub avail_extended_virtual: u64,
    }

    /// FILETIME: a number of 100 ns steps in two halves.
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }

    impl FileTime {
        pub fn seconds(self) -> f64 {
            ((u64::from(self.high) << 32) | u64::from(self.low)) as f64 / 1e7
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
        pub fn GetCurrentThread() -> *mut c_void;
        pub fn GetThreadTimes(thread: *mut c_void, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    }
}

/// Prepares the calling thread to recognize and says how many threads to use. The recognizer's
/// steps wait for their slowest thread, so only cores of about the same speed are worth using.
#[cfg(any(target_os = "android", target_os = "linux"))]
pub fn prepare_thread() -> usize {
    let speeds: Vec<u32> = (0..64)
        .map_while(|n| std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{n}/cpu_capacity")).ok())
        .map(|s| s.trim().parse().unwrap_or(0))
        .collect();
    let big = big_cores(&speeds);
    if big.is_empty() {
        return 2;
    }
    // SAFETY: `set` is a plain bit set, zeroed before use; the indexes are below 64.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for &core in &big {
            libc::CPU_SET(core, &mut set);
        }
        // Refused (a core that is off): the system places the threads.
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set);
    }
    big.len().min(MAX_THREADS)
}

#[cfg(target_vendor = "apple")]
pub fn prepare_thread() -> usize {
    let mut cores: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-terminated and `cores` has the size given.
    let ok = unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
        libc::sysctlbyname(c"hw.perflevel0.physicalcpu".as_ptr(), (&raw mut cores).cast(), &mut size, std::ptr::null_mut(), 0) == 0
    };
    if ok { (cores.max(1) as usize).min(MAX_THREADS) } else { 2 }
}

#[cfg(not(any(target_os = "android", target_os = "linux", target_vendor = "apple")))]
pub fn prepare_thread() -> usize {
    2
}

/// Seconds this thread has worked. Unlike a clock it stands still while the thread waits: while the
/// app is suspended, or another app has the core.
#[cfg(any(target_os = "android", target_os = "linux", target_vendor = "apple"))]
pub fn thread_seconds() -> f64 {
    // SAFETY: a plain struct of numbers, filled in by the call.
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

/// Counted by the system in steps of about 15 ms, a small part of what is timed (crate::probe).
#[cfg(windows)]
pub fn thread_seconds() -> f64 {
    let mut times = [windows::FileTime::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle stands for the calling thread, and the four results are ours.
    unsafe { windows::GetThreadTimes(windows::GetCurrentThread(), created, exited, kernel, user) };
    kernel.seconds() + user.seconds()
}

#[cfg(not(any(target_os = "android", target_os = "linux", target_vendor = "apple", windows)))]
pub fn thread_seconds() -> f64 {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    START.elapsed().as_secs_f64()
}

/// The cores about as fast as the fastest one, by the system's own measure.
#[cfg_attr(not(any(target_os = "android", target_os = "linux")), allow(dead_code))]
fn big_cores(speeds: &[u32]) -> Vec<usize> {
    let max = speeds.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return Vec::new();
    }
    (0..speeds.len()).filter(|&n| speeds[n] * 10 >= max * 9).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_fastest_cores_are_used() {
        assert_eq!(big_cores(&[300, 300, 760, 760, 1024, 1024]), [4, 5]);
        assert_eq!(big_cores(&[1024, 1024, 960, 400]), [0, 1, 2]);
        assert_eq!(big_cores(&[0, 0]), [0usize; 0]);
        assert_eq!(big_cores(&[]), [0usize; 0]);
    }

    #[test]
    fn how_much_memory_there_is() {
        assert_eq!(meminfo_total("MemTotal:        8042512 kB\nMemFree:          212000 kB\n"), Some(8042512 * 1024));
        assert_eq!(meminfo_total("MemFree: 1 kB\n"), None);
        if cfg!(any(target_os = "macos", target_os = "linux", windows)) {
            assert!(total_memory().unwrap() > 1 << 30);
        }
    }

    #[test]
    fn waiting_is_not_work() {
        let start = thread_seconds();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let slept = thread_seconds() - start;
        assert!((0.0..0.1).contains(&slept), "{slept}");
        let until = std::time::Instant::now() + std::time::Duration::from_millis(50);
        while std::time::Instant::now() < until {}
        assert!(thread_seconds() > start + slept);
    }

    #[test]
    fn a_few_threads_at_most() {
        assert!((1..=MAX_THREADS).contains(&std::thread::spawn(prepare_thread).join().unwrap()));
    }
}
