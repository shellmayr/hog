//! Which folders changed since an earlier scan, from the macOS FSEvents log.
//! Every change on a volume gets a global event id. A saved id lets a later run
//! replay the log and rescan only the folders that changed.

use std::ffi::{c_char, c_void, CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

type StreamRef = *mut c_void;
type Callback = extern "C" fn(StreamRef, *mut c_void, usize, *mut c_void, *const u32, *const u64);

#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

const FLAG_NO_DEFER: u32 = 0x02;
const EVENT_MUST_SCAN_SUBDIRS: u32 = 0x01;
const EVENT_USER_DROPPED: u32 = 0x02;
const EVENT_KERNEL_DROPPED: u32 = 0x04;
const EVENT_IDS_WRAPPED: u32 = 0x08;
const EVENT_HISTORY_DONE: u32 = 0x10;
const EVENT_ROOT_CHANGED: u32 = 0x20;
const EVENT_MOUNT: u32 = 0x40;
const EVENT_UNMOUNT: u32 = 0x80;
const CF_STRING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn FSEventStreamCreate(
        allocator: *const c_void,
        callback: Callback,
        context: *const Context,
        paths: *const c_void,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> StreamRef;
    fn FSEventStreamScheduleWithRunLoop(stream: StreamRef, run_loop: *const c_void, mode: *const c_void);
    fn FSEventStreamStart(stream: StreamRef) -> u8;
    fn FSEventStreamStop(stream: StreamRef);
    fn FSEventStreamInvalidate(stream: StreamRef);
    fn FSEventStreamRelease(stream: StreamRef);
    fn FSEventsGetCurrentEventId() -> u64;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    static kCFTypeArrayCallBacks: c_void;
    fn CFArrayCreate(
        allocator: *const c_void,
        values: *const *const c_void,
        count: isize,
        callbacks: *const c_void,
    ) -> *const c_void;
    fn CFStringCreateWithCString(allocator: *const c_void, s: *const c_char, encoding: u32) -> *const c_void;
    fn CFRunLoopGetCurrent() -> *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: u8) -> i32;
    fn CFRelease(cf: *const c_void);
}

pub struct Changes {
    pub dirs: Vec<PathBuf>,
    /// False when the log does not reach back to the saved id or dropped events.
    /// Only a full scan is safe then.
    pub complete: bool,
}

struct State {
    dirs: Vec<PathBuf>,
    roots: Vec<PathBuf>,
    done: bool,
    complete: bool,
}

const FATAL: u32 =
    EVENT_USER_DROPPED | EVENT_KERNEL_DROPPED | EVENT_IDS_WRAPPED | EVENT_ROOT_CHANGED | EVENT_MOUNT | EVENT_UNMOUNT;

extern "C" fn on_events(
    _: StreamRef,
    info: *mut c_void,
    n: usize,
    paths: *mut c_void,
    flags: *const u32,
    _: *const u64,
) {
    let st = unsafe { &mut *(info as *mut State) };
    let paths = paths as *const *const libc::c_char;
    for i in 0..n {
        let flag = unsafe { *flags.add(i) };
        let path = unsafe { CStr::from_ptr(*paths.add(i)) };
        let path = PathBuf::from(OsStr::from_bytes(path.to_bytes()));
        if flag & EVENT_HISTORY_DONE != 0 {
            st.done = true;
            continue;
        }
        let whole_root = flag & EVENT_MUST_SCAN_SUBDIRS != 0 && st.roots.iter().any(|r| r == &path);
        if flag & FATAL != 0 || whole_root {
            st.complete = false;
        }
        st.dirs.push(path);
    }
}

pub fn current_id() -> u64 {
    unsafe { FSEventsGetCurrentEventId() }
}

pub fn since(roots: &[PathBuf], since: u64, timeout: Duration) -> Changes {
    let mut st = State {
        dirs: Vec::new(),
        roots: roots.to_vec(),
        done: false,
        complete: true,
    };
    unsafe {
        let cf_paths: Vec<*const c_void> = roots
            .iter()
            .map(|p| {
                let c = CString::new(p.as_os_str().as_bytes()).unwrap_or_default();
                CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), CF_STRING_UTF8)
            })
            .collect();
        let arr = CFArrayCreate(
            std::ptr::null(),
            cf_paths.as_ptr(),
            cf_paths.len() as isize,
            &kCFTypeArrayCallBacks,
        );
        let ctx = Context {
            version: 0,
            info: &mut st as *mut State as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        let stream = FSEventStreamCreate(std::ptr::null(), on_events, &ctx, arr, since, 0.0, FLAG_NO_DEFER);
        if stream.is_null() {
            st.complete = false;
        } else {
            FSEventStreamScheduleWithRunLoop(stream, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
            if FSEventStreamStart(stream) == 0 {
                st.complete = false;
            } else {
                let deadline = Instant::now() + timeout;
                while !st.done && Instant::now() < deadline {
                    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 1);
                }
                if !st.done {
                    st.complete = false;
                }
                FSEventStreamStop(stream);
            }
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
        }
        CFRelease(arr);
        for p in cf_paths {
            CFRelease(p);
        }
    }
    Changes {
        dirs: st.dirs,
        complete: st.complete,
    }
}
