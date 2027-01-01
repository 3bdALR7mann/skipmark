//! What only the operating system knows.
use crate::letters::is_hidden;
use std::io;
use std::path::Path;
use std::process::{Child, ExitStatus};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

// SAFETY: it can be called with any number.
type Log = unsafe extern "C" fn(f64) -> f64;

/// The natural logarithm of the C library the Python engine used. Another library can differ in the last bit.
static LOG: LazyLock<Option<Log>> = LazyLock::new(system_log);

pub fn ln(x: f64) -> f64 {
    match *LOG {
        // SAFETY: the function takes one number and gives one back, whatever the number is.
        Some(log) => unsafe { log(x) },
        None => x.ln(),
    }
}

#[cfg(not(windows))]
fn system_log() -> Option<Log> {
    None
}

#[cfg(windows)]
fn system_log() -> Option<Log> {
    let log = win::procedure("ucrtbase.dll", c"log")?;
    // SAFETY: `log` of the C library has this form.
    Some(unsafe { std::mem::transmute::<win::Proc, Log>(log) })
}

/// An error with a file in the words the Python engine had for it.
pub fn complaint(e: &io::Error, path: &str) -> String {
    let Some(code) = e.raw_os_error() else { return format!("{e}: {}", quoted(path)) };
    let said = e.to_string();
    let said = said.split(" (os error ").next().unwrap_or_default().trim_end_matches(['.', ' ', '\r', '\n']);
    format!("[{} {code}] {said}: {}", if cfg!(windows) { "WinError" } else { "Errno" }, quoted(path))
}

/// Number and words the C library has for an error with a file, on every system the same.
pub fn reason(e: &io::Error) -> (i32, &'static str) {
    match e.kind() {
        io::ErrorKind::NotFound => (2, "No such file or directory"),
        io::ErrorKind::PermissionDenied => (13, "Permission denied"),
        io::ErrorKind::AlreadyExists => (17, "File exists"),
        io::ErrorKind::StorageFull => (28, "No space left on device"),
        // Another program has the file open.
        _ if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) => (13, "Permission denied"),
        _ => (5, "Input/output error"),
    }
}

/// The complaint about a file that could not be opened: there it was the C library that spoke, not Windows.
pub fn open_complaint(e: &io::Error, path: &str) -> String {
    let (code, said) = reason(e);
    format!("[Errno {code}] {said}: {}", quoted(path))
}

/// A text as Python shows it.
pub fn quoted(text: &str) -> String {
    let mark = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::from(mark);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == mark => out.extend(['\\', c]),
            c if !is_hidden(c) => out.push(c),
            c => {
                let code = u32::from(c);
                out.push_str(&match code {
                    0..0x100 => format!("\\x{code:02x}"),
                    0x100..0x10000 => format!("\\u{code:04x}"),
                    _ => format!("\\U{code:08x}"),
                });
            }
        }
    }
    out.push(mark);
    out
}

/// So many threads run at once on this computer, or so many are allowed by SKIPMARK_THREADS.
pub fn cores() -> usize {
    static CORES: LazyLock<usize> = LazyLock::new(|| {
        let asked = std::env::var("SKIPMARK_THREADS").ok().and_then(|n| n.parse().ok());
        asked.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, usize::from)).max(1)
    });
    *CORES
}

/// Bytes of memory of this computer, or so many megabytes as SKIPMARK_MEMORY says.
fn memory() -> usize {
    static MEMORY: LazyLock<usize> = LazyLock::new(|| {
        let asked = std::env::var("SKIPMARK_MEMORY").ok().and_then(|n| n.parse::<usize>().ok()?.checked_mul(1 << 20));
        asked.or_else(installed).unwrap_or(4 << 30)
    });
    *MEMORY
}

/// Bytes for one purpose: such a part of the memory of this computer, but not more than `most`. An episode has to go through on a small
/// one too, only slower.
pub fn share(part: usize, most: usize) -> usize {
    (memory() / part).min(most)
}

#[cfg(windows)]
use win::installed;

#[cfg(not(windows))]
fn installed() -> Option<usize> {
    let all = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = all.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
    line.split_whitespace().next()?.parse::<usize>().ok()?.checked_mul(1024)
}

/// None when the work ran into a mistake of this program: one film must not take the engine with it, or leave somebody waiting.
pub fn survive<T>(work: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok()
}

static BEGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
/// When the last piece of work was done, in seconds.
static MOVED: AtomicU64 = AtomicU64::new(0);

/// A piece of work is done: something was read, a picture decoded.
pub fn moved() {
    MOVED.store(BEGIN.elapsed().as_secs(), Ordering::Relaxed);
}

/// So long nothing was done.
pub fn still_for() -> Duration {
    BEGIN.elapsed().saturating_sub(Duration::from_secs(MOVED.load(Ordering::Relaxed)))
}

/// What a program fell over. None: it ended because it, or somebody else, wanted that.
pub fn fall(status: ExitStatus) -> Option<String> {
    #[cfg(windows)]
    {
        /// Its window was closed; PowerShell ended it.
        const WANTED: [u32; 2] = [0xc000_013a, u32::MAX];
        let code = status.code()? as u32;
        // 3 is what the C library says when it gives up, and 101 what Rust says.
        let fell = matches!(code, 3 | 101) || (code >= 0x8000_0000 && !WANTED.contains(&code));
        fell.then(|| format!("{code:#x}"))
    }
    #[cfg(unix)]
    {
        const MISTAKES: [i32; 5] = [4, 6, 7, 8, 11];
        let signal = std::os::unix::process::ExitStatusExt::signal(&status);
        let by_signal = signal.filter(|s| MISTAKES.contains(s)).map(|s| format!("signal {s}"));
        by_signal.or_else(|| status.code().filter(|c| matches!(c, 3 | 101)).map(|c| c.to_string()))
    }
}

/// The other program ends with this one, whatever ends it.
pub fn tie(program: &Child) {
    #[cfg(windows)]
    win::tie(program);
    #[cfg(not(windows))]
    let _ = program;
}

/// For the program that is tied: Windows shows no window when it falls, which would keep it from ending. other: the number of the
/// process that started it.
pub fn let_fall(other: Option<u32>) {
    #[cfg(windows)]
    {
        let _ = other;
        win::let_fall();
    }
    #[cfg(unix)]
    unix::end_with(other);
}

/// Does this as soon as another process gives the sign.
pub fn when_told(sign: &str, work: impl FnOnce() + Send + 'static) {
    #[cfg(windows)]
    let sign = win::Sign::new(sign);
    #[cfg(unix)]
    let sign = unix::Sign::new(sign);
    if let Some(sign) = sign {
        _ = std::thread::Builder::new().name("sign".into()).spawn(move || sign.wait().then(work));
    }
}

/// Gives the sign. False: there is nobody any more who waits for it, or holds it.
pub fn tell(sign: &str) -> bool {
    give(sign).is_ok()
}

/// Is there somebody who waits for the sign but has more rights, so that it cannot be given from here?
pub fn is_out_of_reach(sign: &str) -> bool {
    const FORBIDDEN: i32 = 5;
    give(sign).is_err_and(|e| cfg!(windows) && e.raw_os_error() == Some(FORBIDDEN))
}

fn give(sign: &str) -> io::Result<()> {
    #[cfg(windows)]
    return win::tell(sign);
    #[cfg(unix)]
    return unix::tell(sign);
}

/// As long as this process lives it counts like one that waits for the sign: its files are free only after that. Linux does not mind.
pub fn hold(sign: &str) {
    #[cfg(windows)]
    std::mem::forget(win::Sign::new(sign));
    #[cfg(not(windows))]
    let _ = sign;
}

/// Ends the program at once. A graphics driver can hang while it is asked to clean up after itself, and threads that still work must not
/// find their libraries gone.
pub fn leave(code: i32) -> ! {
    #[cfg(windows)]
    win::end(code);
    #[cfg(unix)]
    unix::end(code);
    std::process::exit(code)
}

/// "30/Dec/2026 01:14:51", as web servers write it.
pub fn local_time() -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let [year, month, day, hour, minute, second] = clock();
    format!("{day:02}/{}/{year:04} {hour:02}:{minute:02}:{second:02}", MONTHS.get(month.wrapping_sub(1)).unwrap_or(&"?"))
}

#[cfg(windows)]
fn clock() -> [usize; 6] {
    let t = win::now();
    [t[0], t[1], t[3], t[4], t[5], t[6]].map(usize::from)
}

#[cfg(unix)]
fn clock() -> [usize; 6] {
    unix::now()
}

/// A program without a window writes to the one it was started from, unless its output goes somewhere else.
pub fn use_the_window_around() {
    #[cfg(windows)]
    win::attach();
}

/// Which disk a file is on. `quick`: a solid state disk inside this computer, which reads many places at once. Everything else, and
/// everything that does not say what it is, counts as a hard disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub name: String,
    pub quick: bool,
}

pub fn drive(path: &Path) -> Drive {
    #[cfg(windows)]
    return win::drive(path);
    #[cfg(unix)]
    return unix::drive(path);
}

/// Is it a symbolic link? A junction, or a disk that was put into a folder, is none, although the standard library says so.
pub fn is_link(path: &Path) -> bool {
    #[cfg(windows)]
    return win::is_link(path);
    #[cfg(unix)]
    return path.is_symlink();
}

/// Leaves the computer to the media server and the people in front of it: this work can wait, theirs cannot.
pub fn step_back() {
    #[cfg(windows)]
    win::step_back();
    #[cfg(unix)]
    unix::step_back();
    ease(false);
}

/// yes: the work is done where it takes the least electricity and makes the least noise. Otherwise what nobody else needs is used fully:
/// Windows would move a program without a window to the slow cores.
pub fn ease(yes: bool) {
    #[cfg(windows)]
    win::ease(yes);
    #[cfg(not(windows))]
    let _ = yes;
}

/// For threads that only hand work to a device: they need little time, but when they have to wait for it the device has nothing to do.
pub fn go_first() {
    #[cfg(windows)]
    win::go_first();
}

/// Questions must be answered however busy the computer is: a thread that does so gets its turn like those of any other program.
/// yes: false before it begins with the work itself.
pub fn answer_first(yes: bool) {
    #[cfg(windows)]
    win::answer_first(yes);
    #[cfg(not(windows))]
    let _ = yes;
}

/// The same for a new thread, which would have to wait for its turn before it could say so itself.
pub fn lets_answer_first(thread: &JoinHandle<()>) {
    #[cfg(windows)]
    win::lets_answer_first(thread);
    #[cfg(not(windows))]
    let _ = thread;
}

#[cfg(unix)]
mod unix {
    use super::Drive;
    use std::ffi::{c_int, c_long};
    use std::fs;
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    use std::path::Path;

    pub fn drive(path: &Path) -> Drive {
        let number = fs::metadata(path).map_or(0, |m| m.dev());
        let (major, minor) = ((number >> 8 & 0xfff) | (number >> 32 & !0xfff), (number & 0xff) | (number >> 12 & !0xff));
        let slow = Drive { name: format!("{major}:{minor}"), quick: false };
        let Ok(mut place) = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")) else { return slow };
        if place.join("partition").exists() {
            place.pop();
        }
        let turns = fs::read_to_string(place.join("queue/rotational")).map_or(true, |t| t.trim() != "0");
        let name = place.to_string_lossy().into_owned();
        let outside = name.contains("/usb") || fs::read_to_string(place.join("removable")).map_or(true, |t| t.trim() != "0");
        Drive { name, quick: !turns && !outside }
    }

    /// `struct tm`, with room for what some systems add to it.
    #[repr(C)]
    #[derive(Default)]
    struct Moment {
        parts: [c_int; 9],
        rest: [c_long; 4],
    }

    // SAFETY: these are the forms the C library has for them.
    unsafe extern "C" {
        fn time(at: *mut c_long) -> c_long;
        fn localtime_r(at: *const c_long, to: *mut Moment) -> *mut Moment;
        fn nice(by: c_int) -> c_int;
        fn prctl(what: c_int, ...) -> c_int;
        fn _exit(code: c_int);
    }

    pub fn end(code: i32) {
        // SAFETY: it ends this process and nothing else. Every line was written out when it was complete.
        unsafe { _exit(code) };
    }

    /// A socket with a name but without a file.
    pub struct Sign(UnixDatagram);

    impl Sign {
        pub fn new(name: &str) -> Option<Sign> {
            UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name).ok()?).ok().map(Sign)
        }

        /// False: nobody can give it any more.
        pub fn wait(&self) -> bool {
            self.0.recv(&mut [0]).is_ok()
        }
    }

    pub fn tell(name: &str) -> std::io::Result<()> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        match socket.send_to_addr(&[1], &SocketAddr::from_abstract_name(name)?) {
            // There is somebody, but he was stopped and takes nothing.
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
            done => done.map(drop),
        }
    }

    pub fn end_with(other: Option<u32>) {
        const WHEN_IT_ENDS_SEND_ME: c_int = 1;
        const KILL: std::ffi::c_ulong = 9;
        // SAFETY: it only takes numbers.
        unsafe { prctl(WHEN_IT_ENDS_SEND_ME, KILL) };
        // It can have ended before that.
        if other.is_some_and(|other| other != std::os::unix::process::parent_id()) {
            end(0);
        }
    }

    pub fn now() -> [usize; 6] {
        let mut to = Moment::default();
        // SAFETY: both pointers are good for the call, and the room is larger than what is written.
        unsafe {
            let at = time(std::ptr::null_mut());
            localtime_r(&at, &mut to);
        }
        let [second, minute, hour, day, month, year, ..] = to.parts.map(|p| usize::try_from(p).unwrap_or(0));
        [year + 1900, month + 1, day, hour, minute, second]
    }

    pub fn step_back() {
        // SAFETY: it only takes a number.
        unsafe { nice(5) };
    }
}

#[cfg(windows)]
pub mod win {
    //! The few doors to Windows that the standard library does not have.
    use super::Drive;
    use std::ffi::{CStr, OsStr, c_char, c_void};
    use std::fs::OpenOptions;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
    use std::path::Path;
    use std::process::Child;
    use std::thread::JoinHandle;

    // SAFETY: nobody calls it in this form: who asked for a function knows the right one.
    pub type Proc = unsafe extern "system" fn() -> isize;

    #[link(name = "kernel32")]
    // SAFETY: these are the forms Windows has for them.
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> Option<Proc>;
        fn GetCurrentProcess() -> *mut c_void;
        fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
        fn GetLocalTime(to: *mut [u16; 8]);
        fn GlobalMemoryStatusEx(to: *mut [u64; 8]) -> i32;
        fn SetPriorityClass(process: *mut c_void, class: u32) -> i32;
        fn SetProcessInformation(process: *mut c_void, what: i32, value: *const c_void, size: u32) -> i32;
        fn WerSetFlags(flags: u32) -> i32;
        fn CreateJobObjectW(safety: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, what: i32, value: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
        fn AttachConsole(process: u32) -> i32;
        fn GetVolumePathNameW(path: *const u16, to: *mut u16, size: u32) -> i32;
        fn GetVolumeNameForVolumeMountPointW(root: *const u16, to: *mut u16, size: u32) -> i32;
        fn CreateFileW(name: *const u16, access: u32, share: u32, safety: *const c_void, how: u32, flags: u32, like: *mut c_void) -> *mut c_void;
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            from: *const c_void,
            from_size: u32,
            to: *mut c_void,
            to_size: u32,
            got: *mut u32,
            later: *mut c_void,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn CreateEventW(safety: *const c_void, stays: i32, given: i32, name: *const u16) -> *mut c_void;
        fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn SetEvent(event: *mut c_void) -> i32;
        fn WaitForSingleObject(handle: *mut c_void, thousandths: u32) -> u32;
        fn GetFileInformationByHandleEx(file: *mut c_void, what: i32, to: *mut c_void, size: u32) -> i32;
    }

    pub fn is_link(path: &Path) -> bool {
        const ITSELF: u32 = 0x0020_0000;
        const FOLDERS_TOO: u32 = 0x0200_0000;
        const ATTRIBUTES_AND_TAG: i32 = 9;
        const SYMBOLIC: u32 = 0xa000_000c;
        let Ok(file) = OpenOptions::new().access_mode(0).custom_flags(ITSELF | FOLDERS_TOO).open(path) else { return false };
        let mut found = [0u32; 2];
        let (to, size) = (found.as_mut_ptr().cast(), size_of_val(&found) as u32);
        // SAFETY: the file is open, and the answer is two numbers of this size.
        let known = unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), ATTRIBUTES_AND_TAG, to, size) };
        known != 0 && found[1] == SYMBOLIC
    }

    /// The name of the volume is good for telling disks apart, but two volumes can be on one disk: its number is better, where there is
    /// one. None of these questions needs any rights.
    pub fn drive(path: &Path) -> Drive {
        let full = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let (path, mut root, mut volume) = (wide(&full), [0u16; 1024], [0u16; 64]);
        // SAFETY: the texts end with a zero, and the sizes are those of the rooms.
        let known = unsafe {
            GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
                && GetVolumeNameForVolumeMountPointW(root.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) != 0
        };
        let text = |t: &[u16]| String::from_utf16_lossy(&t[..t.iter().position(|&c| c == 0).unwrap_or(t.len())]).to_lowercase();
        let slow = Drive { name: text(&root), quick: false };
        if !known {
            return slow;
        }
        let device = wide(text(&volume).trim_end_matches('\\'));
        // SAFETY: the name ends with a zero. No access is asked for: it is enough for questions about the disk.
        let handle = unsafe { CreateFileW(device.as_ptr(), 0, 7, std::ptr::null(), 3, 0, std::ptr::null_mut()) };
        if handle.is_null() || handle as isize == -1 {
            return slow;
        }
        let ask = |code: u32, question: &[u32]| {
            let (mut answer, mut got) = ([0u32; 256], 0u32);
            let sizes = (size_of_val(question) as u32, size_of_val(&answer) as u32);
            // SAFETY: the handle is open, and question and answer are as large as said.
            let ok = unsafe {
                DeviceIoControl(handle, code, question.as_ptr().cast(), sizes.0, answer.as_mut_ptr().cast(), sizes.1, &mut got, std::ptr::null_mut())
            };
            (ok != 0 && got >= 12).then_some(answer)
        };
        const NUMBER: u32 = 0x2d_1080;
        const PROPERTY: u32 = 0x2d_1400;
        let number = ask(NUMBER, &[]);
        let seeks = ask(PROPERTY, &[7, 0, 0]).is_none_or(|a| a[2] & 0xff != 0);
        // ATA, RAID, SATA, storage spaces, NVMe: a box on a USB cable can say anything about the disk inside.
        let inside = ask(PROPERTY, &[0, 0, 0]).is_some_and(|a| [3, 8, 11, 16, 17].contains(&a[7]));
        // SAFETY: it was opened above and is not used after this.
        unsafe { CloseHandle(handle) };
        Drive { name: number.map_or(slow.name, |n| format!("disk {} {}", n[0], n[1])), quick: !seeks && inside }
    }

    pub fn installed() -> Option<usize> {
        // It begins with its size, in 32 bits, and the third number of 32 bits is where all memory stands.
        let mut to = [64, 0, 0, 0, 0, 0, 0, 0];
        // SAFETY: MEMORYSTATUSEX takes 64 bytes.
        let known = unsafe { GlobalMemoryStatusEx(&mut to) } != 0;
        usize::try_from(to[1]).ok().filter(|_| known)
    }

    pub fn end(code: i32) {
        const NORMAL: u32 = 0x20;
        // SAFETY: it ends this process and nothing else. To end, every thread needs its turn once more.
        unsafe {
            SetPriorityClass(GetCurrentProcess(), NORMAL);
            TerminateProcess(GetCurrentProcess(), code as u32);
        }
    }

    pub fn tie(program: &Child) {
        const LIMITS: i32 = 9;
        const END_WITH_THE_LAST_HANDLE: u32 = 0x2000;
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION has 144 bytes, and what is limited stands behind two numbers of 64 bits.
        let mut limits = [0u32; 36];
        limits[4] = END_WITH_THE_LAST_HANDLE;
        // SAFETY: the size is that of the numbers, and the other process is open. The handle of the job stays open as long as this process
        // lives: that is what ties them.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            SetInformationJobObject(job, LIMITS, limits.as_ptr().cast(), size_of_val(&limits) as u32);
            AssignProcessToJobObject(job, program.as_raw_handle());
        }
    }

    /// An event with a name, for all programs of the one who is logged on.
    pub struct Sign(OwnedHandle);

    fn event(name: &str) -> Vec<u16> {
        wide(format!("Local\\{name}"))
    }

    impl Sign {
        pub fn new(name: &str) -> Option<Sign> {
            // SAFETY: the name ends with a zero.
            let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, event(name).as_ptr()) };
            // SAFETY: it is open and belongs to nobody else.
            (!handle.is_null()).then(|| Sign(unsafe { OwnedHandle::from_raw_handle(handle) }))
        }

        /// False: it cannot be waited for.
        pub fn wait(&self) -> bool {
            // SAFETY: the handle is open.
            unsafe { WaitForSingleObject(self.0.as_raw_handle(), u32::MAX) == 0 }
        }
    }

    pub fn tell(name: &str) -> std::io::Result<()> {
        const CHANGE: u32 = 2;
        let name = event(name);
        // SAFETY: the name ends with a zero, and the handle is not used after it was closed.
        unsafe {
            let handle = OpenEventW(CHANGE, 0, name.as_ptr());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            SetEvent(handle);
            CloseHandle(handle);
        }
        Ok(())
    }

    pub fn let_fall() {
        const NO_WINDOW: u32 = 0x20;
        // SAFETY: it only takes a number.
        unsafe { WerSetFlags(NO_WINDOW) };
    }

    /// Year, month, day of the week, day, hour, minute, second, thousandths.
    pub fn now() -> [u16; 8] {
        let mut to = [0; 8];
        // SAFETY: SYSTEMTIME is eight numbers of this size.
        unsafe { GetLocalTime(&mut to) };
        to
    }

    pub fn step_back() {
        const BELOW_NORMAL: u32 = 0x4000;
        // SAFETY: it only changes when this process gets its turn.
        unsafe { SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL) };
    }

    pub fn ease(yes: bool) {
        const POWER_THROTTLING: i32 = 4;
        // The version, what is decided here (the speed), and whether it is to be held back.
        let speed = [1, 1, u32::from(yes)];
        // SAFETY: it only changes how fast this process works, and on which cores. The size is that of the numbers.
        unsafe { SetProcessInformation(GetCurrentProcess(), POWER_THROTTLING, speed.as_ptr().cast(), size_of_val(&speed) as u32) };
    }

    pub fn go_first() {
        const ABOVE_NORMAL: i32 = 1;
        // SAFETY: it only changes when this thread gets its turn.
        unsafe { SetThreadPriority(GetCurrentThread(), ABOVE_NORMAL) };
    }

    /// Two above the others of a process below normal: as if the process were a normal one.
    const NORMAL_AFTER_ALL: i32 = 2;

    pub fn answer_first(yes: bool) {
        // SAFETY: it only changes when this thread gets its turn.
        unsafe { SetThreadPriority(GetCurrentThread(), if yes { NORMAL_AFTER_ALL } else { 0 }) };
    }

    pub fn lets_answer_first(thread: &JoinHandle<()>) {
        // SAFETY: the thread is open as long as there is a reference to it.
        unsafe { SetThreadPriority(thread.as_raw_handle(), NORMAL_AFTER_ALL) };
    }

    pub fn attach() {
        const OUTPUTS: [u32; 2] = [-11i32 as u32, -12i32 as u32];
        const PARENT: u32 = u32::MAX;
        // SAFETY: these calls only ask for handles and set them. The console stays open for the life of the process.
        unsafe {
            let missing = OUTPUTS.map(|which| GetStdHandle(which).is_null());
            if missing != [true; 2] || AttachConsole(PARENT) == 0 {
                return;
            }
            for which in OUTPUTS.into_iter().filter(|&which| GetStdHandle(which).is_null()) {
                if let Ok(window) = OpenOptions::new().write(true).open("CONOUT$") {
                    SetStdHandle(which, window.into_raw_handle());
                }
            }
        }
    }

    /// The text as Windows wants it, with a zero at the end.
    pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    /// A function of a library that belongs to Windows. The library stays loaded.
    pub fn procedure(library: &str, name: &CStr) -> Option<Proc> {
        const SYSTEM32: u32 = 0x800;
        let library = wide(library);
        // SAFETY: both names end with a zero, and only the folder of Windows is searched.
        unsafe {
            let module = LoadLibraryExW(library.as_ptr(), std::ptr::null_mut(), SYSTEM32);
            if module.is_null() { None } else { GetProcAddress(module, name.as_ptr()) }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn logarithm() {
        assert_eq!(super::ln(1.0), 0.0);
        assert!((super::ln(256.0) - 5.545177444479562).abs() < 1e-15);
    }

    #[test]
    fn who_fell_and_who_wanted_to_end() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        let ends: &[(i64, _)] = if cfg!(windows) {
            &[(0, None), (1, None), (2, None), (0xffff_ffff, None), (0xc000_013a, None), (3, Some("0x3")), (0xc000_0374, Some("0xc0000374"))]
        } else {
            &[(0, None), (1 << 8, None), (2 << 8, None), (9, None), (15, None), (11, Some("signal 11")), (3 << 8, Some("3")), (101 << 8, Some("101"))]
        };
        for &(number, want) in ends {
            assert_eq!(super::fall(ExitStatusExt::from_raw(number as _)).as_deref(), want, "{number:#x}");
        }
    }

    #[test]
    fn one_process_tells_another() {
        let (sign, (told, hear)) = (format!("skipmark-test-{}", std::process::id()), std::sync::mpsc::channel());
        assert!(!super::tell(&sign), "nobody waits");
        super::when_told(&sign, move || told.send(()).unwrap());
        assert!(super::tell(&sign));
        assert!(hear.recv_timeout(std::time::Duration::from_secs(20)).is_ok());
        assert!((0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            !super::tell(&sign)
        }));
    }

    #[test]
    fn the_disk_of_a_file() {
        let here = std::env::current_dir().unwrap();
        let drive = super::drive(&here);
        assert!(!drive.name.is_empty());
        assert_eq!(super::drive(&here.join("src").join("lib.rs")), drive);
        let nowhere = super::drive(std::path::Path::new(if cfg!(windows) { r"\\.\nothing\film.mkv" } else { "/nobody/film.mkv" }));
        assert!(!nowhere.quick && nowhere.name != drive.name, "{nowhere:?}");
    }

    #[test]
    fn errors_sound_like_python() {
        assert_eq!(super::quoted("C:\\it's"), "\"C:\\\\it's\"");
        assert_eq!(super::quoted("a'\"\n"), "'a\\'\"\\n'");
        assert_eq!(super::quoted("\u{200f}مسلسل\u{a0}\u{64e}é\u{1}😀\u{e0001}"), "'\\u200fمسلسل\\xa0\u{64e}é\\x01😀\\U000e0001'");
        let e = std::fs::read_dir("no such folder").unwrap_err();
        let said = super::complaint(&e, "no such folder");
        assert!(said.starts_with(if cfg!(windows) { "[WinError 3] " } else { "[Errno 2] " }) && said.ends_with(": 'no such folder'"), "{said}");
        let e = std::fs::File::open("no such file").unwrap_err();
        assert_eq!(super::open_complaint(&e, "x"), "[Errno 2] No such file or directory: 'x'");
    }
}
