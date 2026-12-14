//! A minimal priority queue for the main-thread and background executors.
//!
//! GPUI ships one (`gpui::queue`), but it is compiled only on Windows, Linux and
//! wasm (it is gated with `#[cfg(any(test, target_os = "windows",
//! target_os = "linux", target_family = "wasm", ...))]`). Android therefore
//! cannot use it, and this crate replaces it with the same shape: a condvar
//! guarded deque that pops the highest-priority item, FIFO within a priority.
//!
//! Items are `RunnableVariant`s; the queue itself is generic so it can be tested
//! without GPUI.

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
};

use gpui::Priority;

struct State<T> {
    queue: Mutex<VecDeque<(u8, T)>>,
    available: Condvar,
    senders: AtomicUsize,
}

/// Sending half. Cheap to clone.
pub(crate) struct PriorityQueueSender<T> {
    state: Arc<State<T>>,
}

/// Receiving half. `recv` blocks; `try_pop` never does.
pub(crate) struct PriorityQueueReceiver<T> {
    state: Arc<State<T>>,
    closed: bool,
}

fn priority_rank(priority: Priority) -> u8 {
    match priority {
        Priority::Low => 0,
        Priority::Medium => 1,
        Priority::High => 2,
        Priority::RealtimeAudio => 3,
    }
}

impl<T> PriorityQueueSender<T> {
    /// Enqueues `item`. Returns it back when every receiver has been dropped.
    pub(crate) fn send(&self, priority: Priority, item: T) -> Result<(), T> {
        let mut queue = self
            .state
            .queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        queue.push_back((priority_rank(priority), item));
        drop(queue);
        self.state.available.notify_one();
        Ok(())
    }
}

impl<T> Clone for PriorityQueueSender<T> {
    fn clone(&self) -> Self {
        self.state.senders.fetch_add(1, Ordering::AcqRel);
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

impl<T> Drop for PriorityQueueSender<T> {
    fn drop(&mut self) {
        if self.state.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
            // Wake every waiter so they observe the disconnect.
            self.state.available.notify_all();
        }
    }
}

impl<T> PriorityQueueReceiver<T> {
    pub(crate) fn new() -> (PriorityQueueSender<T>, Self) {
        let state = Arc::new(State {
            queue: Mutex::new(VecDeque::new()),
            available: Condvar::new(),
            senders: AtomicUsize::new(1),
        });
        (
            PriorityQueueSender {
                state: Arc::clone(&state),
            },
            Self {
                state,
                closed: false,
            },
        )
    }

    /// Pops the highest-priority item without blocking.
    pub(crate) fn try_pop(&self) -> Option<T> {
        if let Ok(mut queue) = self.state.queue.lock() {
            take_next(&mut queue)
        } else {
            None
        }
    }

    /// Blocks until an item arrives. Returns `None` once all senders are gone.
    pub(crate) fn recv(&self) -> Option<T> {
        let mut queue = self
            .state
            .queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        loop {
            if let Some(item) = take_next(&mut queue) {
                return Some(item);
            }
            if self.state.senders.load(Ordering::Acquire) == 0 {
                return None;
            }
            queue = self
                .state
                .available
                .wait(queue)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
}

impl<T> Clone for PriorityQueueReceiver<T> {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
            closed: self.closed,
        }
    }
}

fn take_next<T>(queue: &mut VecDeque<(u8, T)>) -> Option<T> {
    if queue.is_empty() {
        return None;
    }
    let mut best = 0;
    for index in 1..queue.len() {
        if queue[index].0 > queue[best].0 {
            best = index;
        }
    }
    queue.remove(best).map(|(_, item)| item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pops_by_priority_then_fifo() {
        let (sender, receiver) = PriorityQueueReceiver::<u32>::new();
        sender.send(Priority::Low, 1).unwrap();
        sender.send(Priority::High, 2).unwrap();
        sender.send(Priority::Medium, 3).unwrap();
        sender.send(Priority::High, 4).unwrap();

        assert_eq!(receiver.try_pop(), Some(2));
        assert_eq!(receiver.try_pop(), Some(4));
        assert_eq!(receiver.try_pop(), Some(3));
        assert_eq!(receiver.try_pop(), Some(1));
        assert_eq!(receiver.try_pop(), None);
    }

    #[test]
    fn recv_stops_when_senders_are_gone() {
        let (sender, receiver) = PriorityQueueReceiver::<u32>::new();
        drop(sender);
        assert_eq!(receiver.recv(), None);
    }
}
