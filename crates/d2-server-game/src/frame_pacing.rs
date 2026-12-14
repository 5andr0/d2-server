//! Host scheduling policy for the 40 ms frame loop.
//!
//! `tick::TickGate` runs at most one frame per pass and retains one frame of backlog. Gaps over
//! 80 ms permanently lose frames and delay frame-based timers. Windows hosts request
//! above-normal priority to reduce scheduling delays under CPU load. Linux hosts retain their
//! inherited priority.
//!
//! Both serve modes and library host entry points apply this policy so in-process hosts get the
//! same scheduling behavior.

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn raise_priority() {
    use std::ffi::c_void;
    const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn SetPriorityClass(process: *mut c_void, class: u32) -> i32;
    }
    // SAFETY: the pseudo handle of the current process needs no closing, and
    // SetPriorityClass only reads its two arguments. A refusal keeps the inherited class.
    let _ = unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
}

/// Linux needs a privilege to raise its priority; the host keeps the inherited one.
#[cfg(not(windows))]
pub fn raise_priority() {}

/// CPU time (kernel + user) the calling thread has used so far, in milliseconds, or `None`
/// where the query is not wired. The host loop's stall report uses it to tell a pass that
/// worked from one whose thread waited to run (preempted or paging on a loaded host).
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn thread_cpu_millis() -> Option<u64> {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn GetThreadTimes(
            thread: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let (mut creation, mut exit, mut kernel, mut user) =
        (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
    // SAFETY: the pseudo handle of the current thread needs no closing, and GetThreadTimes
    // writes the four FILETIMEs it is given, all valid stack locals.
    let ok = unsafe { GetThreadTimes(GetCurrentThread(), &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    let ticks = |time: &FileTime| (u64::from(time.high) << 32) | u64::from(time.low);
    // FILETIME counts 100 ns units.
    Some((ticks(&kernel) + ticks(&user)) / 10_000)
}

/// `clock_gettime(CLOCK_THREAD_CPUTIME_ID)` in milliseconds.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn thread_cpu_millis() -> Option<u64> {
    use std::ffi::{c_int, c_long};
    #[repr(C)]
    struct Timespec {
        sec: c_long,
        nsec: c_long,
    }
    const CLOCK_THREAD_CPUTIME_ID: c_int = 3;
    unsafe extern "C" {
        fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    }
    let mut time = Timespec { sec: 0, nsec: 0 };
    // SAFETY: `time` is a valid writable timespec for POSIX clock_gettime.
    if unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut time) } != 0 {
        return None;
    }
    Some((time.sec as u64).wrapping_mul(1_000).wrapping_add(time.nsec as u64 / 1_000_000))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn thread_cpu_millis() -> Option<u64> {
    None
}

/// CPU time (kernel + user) every thread of the process has used so far, in milliseconds, or
/// `None` where the query is not wired. Next to the loop thread's own CPU time it tells a loop
/// that waited while other threads worked from a process that did not run at all.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn process_cpu_millis() -> Option<u64> {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let (mut creation, mut exit, mut kernel, mut user) =
        (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
    // SAFETY: the pseudo handle of the current process needs no closing, and GetProcessTimes
    // writes the four FILETIMEs it is given, all valid stack locals.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    let ticks = |time: &FileTime| (u64::from(time.high) << 32) | u64::from(time.low);
    // FILETIME counts 100 ns units.
    Some((ticks(&kernel) + ticks(&user)) / 10_000)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn process_cpu_millis() -> Option<u64> {
    use std::ffi::{c_int, c_long};
    #[repr(C)]
    struct Timespec {
        sec: c_long,
        nsec: c_long,
    }
    const CLOCK_PROCESS_CPUTIME_ID: c_int = 2;
    unsafe extern "C" {
        fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    }
    let mut time = Timespec { sec: 0, nsec: 0 };
    // SAFETY: `time` is a valid writable timespec for POSIX clock_gettime.
    if unsafe { clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &mut time) } != 0 {
        return None;
    }
    Some((time.sec as u64).wrapping_mul(1_000).wrapping_add(time.nsec as u64 / 1_000_000))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn process_cpu_millis() -> Option<u64> {
    None
}
