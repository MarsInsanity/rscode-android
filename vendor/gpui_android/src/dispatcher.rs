//! Main-thread, background and timer dispatch for the Android backend.
//!
//! The design mirrors `gpui_linux`'s dispatcher: a priority queue of
//! `RunnableVariant`s drained on the Android main thread, a pool of worker
//! threads for background tasks, and a dedicated timer thread for
//! `dispatch_after`.
//!
//! The Android main thread is blocked inside `AndroidApp::poll_events` most of
//! the time, so every send to the main queue also wakes the looper through
//! `AndroidAppWaker`. That is the Android equivalent of the calloop `Ping` used
//! by the Linux backend.

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use android_activity::AndroidAppWaker;
use gpui::{PlatformDispatcher, Priority, RunnableVariant};

use crate::queue::{PriorityQueueReceiver, PriorityQueueSender};

const MIN_BACKGROUND_THREADS: usize = 2;

enum TimerRequest {
    After(Duration, RunnableVariant),
}

/// The receiving end of the main-thread queue.
///
/// Kept out of [`AndroidDispatcher`] because the receiver is not `Sync` and the
/// dispatcher is shared with worker threads through `Arc<dyn PlatformDispatcher>`.
pub(crate) struct MainQueue {
    receiver: PriorityQueueReceiver<RunnableVariant>,
}

impl MainQueue {
    /// Runs every queued main-thread runnable, in priority order.
    ///
    /// Runs are executed without holding a borrow of the queue so a runnable may
    /// itself post to the main queue.
    pub(crate) fn drain(&self) {
        while let Some(runnable) = self.receiver.try_pop() {
            runnable.run();
        }
    }
}

pub(crate) struct AndroidDispatcher {
    main_sender: PriorityQueueSender<RunnableVariant>,
    waker: AndroidAppWaker,
    background_sender: PriorityQueueSender<RunnableVariant>,
    timer_sender: mpsc::Sender<TimerRequest>,
    main_thread_id: thread::ThreadId,
    quit: Arc<AtomicBool>,
}

impl AndroidDispatcher {
    /// Creates the dispatcher and the matching [`MainQueue`].
    pub(crate) fn new(waker: AndroidAppWaker, quit: Arc<AtomicBool>) -> (Arc<Self>, MainQueue) {
        let (main_sender, main_receiver) = PriorityQueueReceiver::new();
        let (background_sender, background_receiver) = PriorityQueueReceiver::new();

        let thread_count = std::thread::available_parallelism()
            .map_or(MIN_BACKGROUND_THREADS, |count| {
                count.get().max(MIN_BACKGROUND_THREADS)
            });
        for index in 0..thread_count {
            let receiver: PriorityQueueReceiver<RunnableVariant> = background_receiver.clone();
            let _ = thread::Builder::new()
                .name(format!("gpui-android-worker-{index}"))
                .spawn(move || {
                    while let Some(runnable) = receiver.recv() {
                        runnable.run();
                    }
                });
        }

        let (timer_sender, timer_receiver) = mpsc::channel::<TimerRequest>();
        let _ = thread::Builder::new()
            .name("gpui-android-timer".to_owned())
            .spawn(move || timer_thread(timer_receiver));

        let dispatcher = Arc::new(Self {
            main_sender,
            waker,
            background_sender,
            timer_sender,
            main_thread_id: thread::current().id(),
            quit,
        });

        (
            dispatcher,
            MainQueue {
                receiver: main_receiver,
            },
        )
    }

    fn wake_main_thread(&self) {
        self.waker.wake();
    }
}

impl PlatformDispatcher for AndroidDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread_id
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        if self.background_sender.send(priority, runnable).is_err() {
            // All receivers are gone: the process is exiting.
        }
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, priority: Priority) {
        if let Err(runnable) = self.main_sender.send(priority, runnable) {
            // Same reasoning as `gpui_linux`: a runnable wrapping a `!Send`
            // future must not be dropped on the wrong thread during shutdown.
            // Leaking keeps its task pending instead of panicking an awaiter.
            std::mem::forget(runnable);
            return;
        }
        self.wake_main_thread();
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        if let Err(error) = self
            .timer_sender
            .send(TimerRequest::After(duration, runnable))
        {
            // The timer thread has shut down; leak rather than drop a task
            // future on the wrong thread.
            std::mem::forget(error.0);
        }
    }

    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>) {
        // Android apps may not raise their own threads to SCHED_FIFO without
        // CAP_SYS_NICE. A plain thread is the best available behaviour; the
        // runtime agent can switch this to `libc::setpriority` for UI-adjacent
        // work if the app ever needs it.
        let _ = thread::Builder::new()
            .name("gpui-android-realtime".to_owned())
            .spawn(f);
    }

    fn prevent_app_nap(&self, _reason: &str) -> gpui::ActivityGuard {
        gpui::ActivityGuard::noop()
    }

    fn idle_time_remaining(&self) -> Option<Duration> {
        // Let scheduler metrics be collected if `quit` was set by `Platform::quit`.
        if self.quit.load(Ordering::Relaxed) {
            Some(Duration::ZERO)
        } else {
            None
        }
    }
}

fn timer_thread(receiver: mpsc::Receiver<TimerRequest>) {
    let mut pending: BinaryHeap<Reverse<(Instant, u64)>> = BinaryHeap::new();
    let mut runnables: HashMap<u64, RunnableVariant> = HashMap::new();
    let mut next_id: u64 = 0;

    loop {
        let wait = pending
            .peek()
            .map(|Reverse((deadline, _))| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3600));

        match receiver.recv_timeout(wait) {
            Ok(TimerRequest::After(delay, runnable)) => {
                next_id = next_id.wrapping_add(1);
                pending.push(Reverse((Instant::now() + delay, next_id)));
                runnables.insert(next_id, runnable);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        while let Some(Reverse((deadline, id))) = pending.peek().copied() {
            if deadline > now {
                break;
            }
            pending.pop();
            if let Some(runnable) = runnables.remove(&id) {
                runnable.run();
            }
        }
    }
}
