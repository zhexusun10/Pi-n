//! FIFO backpressure by both frame count and bytes. A single oversized Pi
//! frame can pass an empty queue; never split, drop or reorder protocol frames.
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

pub(crate) trait Size {
    fn bytes(&self) -> usize;
    fn diagnostic(&self) -> bool {
        false
    }
}

impl Size for (bool, String) {
    fn bytes(&self) -> usize {
        self.1.capacity()
    }
    fn diagnostic(&self) -> bool {
        self.0
    }
}

#[derive(Default)]
struct State {
    frames: usize,
    used: usize,
    peak: usize,
    closed: bool,
}

struct Budget {
    frames: usize,
    limit: usize,
    state: Mutex<State>,
    space: Condvar,
}

pub(crate) struct Sender<T>(mpsc::SyncSender<(usize, T)>, Arc<Budget>);
pub(crate) struct Receiver<T>(mpsc::Receiver<(usize, T)>, Arc<Budget>);

pub(crate) fn channel<T>(frames: usize, limit: usize) -> (Sender<T>, Receiver<T>) {
    let (tx, rx) = mpsc::sync_channel(frames);
    let budget = Arc::new(Budget {
        frames,
        limit,
        state: Mutex::default(),
        space: Condvar::new(),
    });
    (Sender(tx, budget.clone()), Receiver(rx, budget))
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), self.1.clone())
    }
}

impl<T: Size> Sender<T> {
    pub(crate) fn send(&self, value: T) -> Result<(), ()> {
        let bytes = value.bytes();
        // Stderr and RPC stdout have independent pipe readers. Reserve space
        // for stdout so noisy diagnostics cannot monopolize the control path.
        let (limit, frames) = if value.diagnostic() {
            (self.1.limit / 4, (self.1.frames / 4).max(1))
        } else {
            (self.1.limit, self.1.frames)
        };
        let mut state = self.1.state.lock().unwrap();
        while !state.closed
            && state.frames != 0
            && (state.frames >= frames || bytes > limit.saturating_sub(state.used))
        {
            state = self.1.space.wait(state).unwrap();
        }
        if state.closed {
            return Err(());
        }
        state.frames += 1;
        state.used += bytes;
        state.peak = state.peak.max(state.used);
        drop(state);
        self.0.send((bytes, value)).map_err(|_| ())
    }
}

impl<T> Receiver<T> {
    fn release(&self, (bytes, value): (usize, T)) -> T {
        let mut state = self.1.state.lock().unwrap();
        state.frames -= 1;
        state.used -= bytes;
        drop(state);
        self.1.space.notify_all();
        value
    }
    pub(crate) fn try_recv(&self) -> Result<T, mpsc::TryRecvError> {
        self.0.try_recv().map(|p| self.release(p))
    }
    pub(crate) fn recv(&self) -> Result<T, mpsc::RecvError> {
        self.0.recv().map(|p| self.release(p))
    }
    pub(crate) fn recv_timeout(&self, timeout: Duration) -> Result<T, mpsc::RecvTimeoutError> {
        self.0.recv_timeout(timeout).map(|p| self.release(p))
    }
    pub(crate) fn peak_bytes(&self) -> usize {
        self.1.state.lock().unwrap().peak
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.1.state.lock().unwrap().closed = true;
        self.1.space.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_pipeline_noisy_diagnostics_leave_space_for_rpc() {
        let (tx, rx) = channel(4, 1024);
        tx.send((true, "diagnostic".to_string())).unwrap();
        let noise = tx.clone();
        let worker = std::thread::spawn(move || noise.send((true, "second".into())));
        tx.send((false, "response".into())).unwrap();
        assert_eq!(rx.recv().unwrap().1, "diagnostic");
        assert_eq!(rx.recv().unwrap().1, "response");
        assert_eq!(rx.recv().unwrap().1, "second");
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn runtime_pipeline_byte_budget_allows_one_large_frame_and_releases_waiters() {
        let (tx, rx) = channel(16, 4);
        tx.send((false, "大消息".to_string())).unwrap();
        let next = tx.clone();
        let worker = std::thread::spawn(move || next.send((true, "tail".into())));
        assert_eq!(rx.recv().unwrap().1, "大消息");
        worker.join().unwrap().unwrap();
        assert_eq!(rx.peak_bytes(), 9);
        let worker = std::thread::spawn(move || tx.send((false, "more".into())));
        drop(rx);
        assert!(worker.join().unwrap().is_err());
    }
}
