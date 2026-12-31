//! Threads that wait for their next piece of work instead of ending.
//!
//! An analysis needs some hundred threads for a short while: for every decoder, every batch of pictures, every file. Where a virus scanner
//! looks at each new thread it can take a quarter of a second to start one, and as long again to end it. So they stay, and FFmpeg gets
//! its threads here too.
use crate::io::lock;
use crate::sys::{answer_first, lets_answer_first, survive};
use std::io;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{Builder, JoinHandle};

/// Bytes for the stack of a thread, as FFmpeg gets them from Windows.
const STACK: usize = 2 << 20;

/// For the work itself.
static WORKERS: Crew = Crew::new(false, 512);
/// For questions, which must be answered however busy the others are.
static CALLERS: Crew = Crew::new(true, 8);

type Step = Box<dyn FnOnce() + Send>;

struct Task {
    work: Step,
    /// Tells whoever waits for it. By then the thread is free again, so it can have the next task of theirs.
    tell: Step,
}

/// Where a thread waits.
#[derive(Default)]
struct Seat {
    task: Mutex<Option<Task>>,
    given: Condvar,
}

struct Crew {
    /// The seats of those that wait.
    free: Mutex<Vec<Arc<Seat>>>,
    /// They get their turn first: see [`answer_first`].
    first: bool,
    /// So many may wait, any more end.
    most: usize,
}

impl Crew {
    const fn new(first: bool, most: usize) -> Crew {
        Crew { free: Mutex::new(Vec::new()), first, most }
    }

    /// Gives it to a thread that is free, or to a new one. It comes back when there can be no more threads.
    fn give(&'static self, task: Task) -> Result<(), (Task, io::Error)> {
        let free = lock(&self.free).pop();
        let is_new = free.is_none();
        let seat = free.unwrap_or_default();
        *lock(&seat.task) = Some(task);
        if !is_new {
            seat.given.notify_one();
            return Ok(());
        }
        let own = seat.clone();
        match Builder::new().name("crew".into()).stack_size(STACK).spawn(move || self.sit(&own)) {
            Ok(thread) if self.first => lets_answer_first(&thread),
            Ok(_) => {}
            Err(e) => return lock(&seat.task).take().map_or(Ok(()), |task| Err((task, e))),
        }
        Ok(())
    }

    /// The life of a thread.
    fn sit(&self, seat: &Arc<Seat>) {
        let mut stays = true;
        while stays {
            let mut task = lock(&seat.task);
            let Task { work, tell } = loop {
                match task.take() {
                    Some(task) => break task,
                    None => task = seat.given.wait(task).unwrap_or_else(PoisonError::into_inner),
                }
            };
            drop(task);
            survive(work);
            if self.first {
                answer_first(true); // the work may have changed that
            }
            let mut free = lock(&self.free);
            stays = free.len() < self.most;
            if stays {
                free.push(seat.clone());
            }
            drop(free);
            survive(tell);
        }
    }

    fn scope<'env, T>(&'static self, work: impl for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T) -> T {
        let scope = Scope { crew: self, open: Arc::default(), scope: PhantomData, env: PhantomData };
        let done = catch_unwind(AssertUnwindSafe(|| work(&scope)));
        let state = scope.open.wait_for(|state| state.done.iter().all(|&d| d));
        match done {
            Ok(done) if state.wrong == 0 => done,
            Ok(_) => panic!("a thread ran into a mistake"),
            Err(e) => resume_unwind(e),
        }
    }
}

/// Has it done by a thread of its own.
pub fn start(work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    WORKERS.give(Task { work: Box::new(work), tell: Box::new(|| ()) }).map_err(|e| e.1)
}

/// The same for the answer to a question.
pub fn answer(work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    CALLERS.give(Task { work: Box::new(work), tell: Box::new(|| ()) }).map_err(|e| e.1)
}

/// Starts so many threads that stay, each with its number. Only the first is there afterwards: the others can take seconds, and it may
/// begin without them.
pub fn settle(count: usize, begin: impl Fn(usize) -> io::Result<JoinHandle<()>> + Send + 'static) -> io::Result<()> {
    begin(0)?;
    if count > 1 {
        // Without the others it only takes longer.
        _ = start(move || (1..count).for_each(|k| _ = begin(k)));
    }
    Ok(())
}

/// Like [`std::thread::scope`]: what is borrowed outside can be used inside, because this does not return before all threads are done.
pub fn scope<'env, T>(work: impl for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T) -> T {
    WORKERS.scope(work)
}

pub struct Scope<'scope, 'env: 'scope> {
    crew: &'static Crew,
    open: Arc<Open>,
    scope: PhantomData<&'scope mut &'scope ()>,
    env: PhantomData<&'env mut &'env ()>,
}

/// The threads of a scope.
#[derive(Default)]
struct Open {
    state: Mutex<State>,
    change: Condvar,
}

#[derive(Default)]
struct State {
    /// For each of them.
    done: Vec<bool>,
    /// So many ran into a mistake that nobody has heard of.
    wrong: usize,
}

impl Open {
    fn wait_for(&self, enough: impl Fn(&State) -> bool) -> std::sync::MutexGuard<'_, State> {
        let mut state = lock(&self.state);
        while !enough(&state) {
            state = self.change.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        state
    }
}

/// A thread of a scope.
pub struct Handle<T> {
    open: Arc<Open>,
    number: usize,
    result: Arc<Mutex<Option<std::thread::Result<T>>>>,
}

impl<'scope> Scope<'scope, '_> {
    pub fn spawn<T: Send + 'scope>(&'scope self, work: impl FnOnce() -> T + Send + 'scope) -> Handle<T> {
        let mut state = lock(&self.open.state);
        let number = state.done.len();
        state.done.push(false);
        drop(state);
        let (open, result) = (self.open.clone(), Arc::new(Mutex::new(None)));
        let to = result.clone();
        let work: Box<dyn FnOnce() + Send + 'scope> = Box::new(move || {
            let done = catch_unwind(AssertUnwindSafe(work));
            lock(&open.state).wrong += usize::from(done.is_err());
            *lock(&to) = Some(done);
        });
        // SAFETY: only the lifetime changes. Crew::scope() does not return, not even after a panic, before every `tell` was called, and
        // by then the work is over and nothing of it is left.
        let work = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'scope>, Step>(work) };
        let open = self.open.clone();
        let tell = Box::new(move || {
            lock(&open.state).done[number] = true;
            open.change.notify_all();
        });
        if let Err((task, _)) = self.crew.give(Task { work, tell }) {
            // There can be no more threads: then it is done here.
            survive(task.work);
            survive(task.tell);
        }
        Handle { open: self.open.clone(), number, result }
    }
}

impl<T> Handle<T> {
    /// What came out of it, or what it ran into.
    pub fn join(self) -> std::thread::Result<T> {
        let mut state = self.open.wait_for(|state| state.done[self.number]);
        let result = lock(&self.result).take().unwrap_or_else(|| Err(Box::new("nothing came back")));
        state.wrong = state.wrong.saturating_sub(usize::from(result.is_err()));
        result
    }
}

#[cfg(windows)]
mod for_ffmpeg {
    use super::{STACK, Task, WORKERS};
    use std::arch::asm;
    use std::ffi::c_void;
    use std::ptr::null;

    // SAFETY: it is called once, with the argument that was given together with it.
    type Main = unsafe extern "system" fn(*mut c_void) -> u32;
    // SAFETY: the same as for `_beginthreadex`: the function and its argument have to fit together.
    type Begin = unsafe extern "C" fn(*const c_void, u32, Main, *mut c_void, u32, *mut u32) -> usize;

    #[link(name = "kernel32")]
    // SAFETY: these are the forms Windows has for them.
    unsafe extern "system" {
        fn CreateThread(safety: *const c_void, stack: usize, main: Main, argument: *mut c_void, flags: u32, number: *mut u32) -> *mut c_void;
        fn CreateEventW(safety: *const c_void, stays: i32, given: i32, name: *const u16) -> *mut c_void;
        fn SetEvent(event: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    /// Where FFmpeg and dav1d look for `_beginthreadex` of the C library, with which they start their threads. The linker takes this one,
    /// because it comes first.
    #[used]
    // SAFETY: what is looked for under this name is a pointer to a function of just this form.
    #[unsafe(export_name = "__imp__beginthreadex")]
    static BEGIN: Begin = begin;

    /// So many threads were asked for.
    #[cfg(test)]
    pub static GIVEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Something of the caller that goes to another thread.
    struct Own(*mut c_void);

    // SAFETY: it is only handed on. Whoever starts a thread wants it to be used there.
    unsafe impl Send for Own {}

    impl Own {
        fn get(self) -> *mut c_void {
            self.0
        }
    }

    /// All they do with the thread they get is to wait for its end and to close it, so an event does as well.
    ///
    /// # Safety
    /// `main` must be a function that can be called with `argument` on another thread.
    // SAFETY: only FFmpeg and dav1d call it, and with what they would give to a new thread.
    unsafe extern "C" fn begin(safety: *const c_void, stack: u32, main: Main, argument: *mut c_void, flags: u32, number: *mut u32) -> usize {
        const SUSPENDED: u32 = 4;
        if !safety.is_null() || stack as usize > STACK || flags & SUSPENDED != 0 || !number.is_null() {
            // SAFETY: what is asked for here only a thread of its own can do, and this is how Windows is asked for one.
            return unsafe { CreateThread(safety, stack as usize, main, argument, flags, number) } as usize;
        }
        // SAFETY: an event without a name, that stays when it was given once.
        let over = unsafe { CreateEventW(null(), 1, 0, null()) };
        if over.is_null() {
            return 0;
        }
        #[cfg(test)]
        GIVEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (argument, event) = (Own(argument), Own(over));
        let work = Box::new(move || {
            // SAFETY: that is what the caller wants.
            unsafe { main(argument.get()) };
            // SAFETY: some of their code leaves the old MMX registers in use, which did not matter while the thread ended with it. Whoever
            // is next may calculate with them, and this only says that they are free.
            unsafe {
                asm!(
                    "emms",
                    out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                    out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
                    options(nomem, nostack)
                );
            }
        });
        // SAFETY: the caller closes it after it was given, and not before.
        let tell = Box::new(move || _ = unsafe { SetEvent(event.get()) });
        if WORKERS.give(Task { work, tell }).is_err() {
            // SAFETY: nobody else knows of it.
            unsafe { CloseHandle(over) };
            return 0;
        }
        over as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::{ThreadId, current, sleep};
    use std::time::Duration;

    /// Who does it when so many are needed at once.
    fn together(crew: &'static Crew, count: usize) -> HashSet<ThreadId> {
        let all = Barrier::new(count);
        let work = || {
            all.wait();
            current().id()
        };
        crew.scope(|scope| {
            let threads: Vec<_> = (0..count).map(|_| scope.spawn(work)).collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        })
    }

    #[test]
    fn threads_are_used_again() {
        static CREW: Crew = Crew::new(true, 4);
        let first = together(&CREW, 4);
        assert_eq!(first.len(), 4);
        assert!((0..200).all(|_| together(&CREW, 4) == first));
        // No more than four stay.
        assert_eq!(together(&CREW, 9).len(), 9);
        let now = together(&CREW, 4);
        assert!((0..200).all(|_| together(&CREW, 4) == now));
        assert_eq!(lock(&CREW.free).len(), 4);
    }

    #[test]
    fn a_scope_waits_for_its_threads() {
        let mut numbers = vec![0; 1000];
        scope(|s| {
            for (k, part) in numbers.chunks_mut(70).enumerate() {
                s.spawn(move || part.iter_mut().enumerate().for_each(|(i, n)| *n = k * 70 + i));
            }
        });
        assert!(numbers.iter().enumerate().all(|(k, &n)| k == n));
        let done = AtomicUsize::new(0);
        let slowly = || {
            sleep(Duration::from_millis(50));
            done.fetch_add(1, Ordering::Relaxed)
        };
        let mistake = || -> usize { panic!("a mistake, as a test") };
        // One that somebody hears of costs nothing else.
        assert_eq!(scope(|s| [s.spawn(slowly).join().is_ok(), s.spawn(mistake).join().is_ok()]), [true, false]);
        let unheard = || {
            scope(|s| {
                s.spawn(mistake);
                s.spawn(slowly);
            });
        };
        assert!(catch_unwind(AssertUnwindSafe(unheard)).is_err());
        assert_eq!(done.load(Ordering::Relaxed), 2);
        let own = || {
            scope(|s| {
                s.spawn(slowly);
                mistake()
            })
        };
        assert!(catch_unwind(AssertUnwindSafe(own)).is_err());
        assert_eq!(done.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn the_others_come_later() {
        static HERE: AtomicUsize = AtomicUsize::new(0);
        let begin = |k: usize| Builder::new().spawn(move || _ = HERE.fetch_add(10 + k, Ordering::Relaxed));
        settle(4, begin).unwrap();
        while HERE.load(Ordering::Relaxed) < 46 {
            sleep(Duration::from_millis(5));
        }
    }

    /// When the linker takes the function of the C library everything still works, only slowly.
    #[cfg(windows)]
    #[test]
    fn ffmpeg_gets_its_threads_here() {
        use crate::ffi::{Decoder, Media};
        use crate::io::{Blocks, Rank};
        let clip = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip.mkv");
        let track = Media::open(Blocks::open(clip.as_ref()).unwrap().stream(Rank::Later, None), clip, 0).unwrap().track().unwrap();
        let before = for_ffmpeg::GIVEN.load(Ordering::Relaxed);
        drop(Decoder::new(&track, 5, None).unwrap());
        assert!(for_ffmpeg::GIVEN.load(Ordering::Relaxed) >= before + 5);
    }
}
