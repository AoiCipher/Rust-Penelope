//! Bounded worker pool for blocking work (HTTP, archives, hashing, DNS).

use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread;

use mio::Waker;

use crate::core::App;

/// Callback executed on the event loop with the job result.
pub type LoopCallback = Box<dyn FnOnce(&mut App) + Send + 'static>;

type JobFn = Box<dyn FnOnce() -> LoopCallback + Send + 'static>;

struct JobMessage {
    callback: LoopCallback,
}

/// Fixed-size worker pool with a bounded job queue.
pub struct WorkerPool {
    job_tx: SyncSender<JobFn>,
    result_rx: Receiver<JobMessage>,
    workers: Vec<thread::JoinHandle<()>>,
}

impl WorkerPool {
    /// Start the pool. `waker` is used to notify the event loop.
    pub fn new(workers: usize, waker: Arc<Waker>) -> Self {
        let (job_tx, job_rx) = sync_channel::<JobFn>(64);
        let (result_tx, result_rx) = sync_channel::<JobMessage>(64);
        let job_rx = Arc::new(std::sync::Mutex::new(job_rx));
        let mut handles = Vec::new();
        for index in 0..workers.max(1) {
            let rx = Arc::clone(&job_rx);
            let tx = result_tx.clone();
            let waker = Arc::clone(&waker);
            let handle = thread::Builder::new()
                .name(format!("penelope-worker-{index}"))
                .spawn(move || loop {
                    let job = {
                        let guard = match rx.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        guard.recv()
                    };
                    let Ok(job) = job else {
                        break;
                    };
                    let callback = job();
                    if tx.send(JobMessage { callback }).is_ok() {
                        let _ = waker.wake();
                    }
                });
            if let Ok(handle) = handle {
                handles.push(handle);
            }
        }
        WorkerPool {
            job_tx,
            result_rx,
            workers: handles,
        }
    }

    /// Submit a blocking closure; it should return a callback for the loop.
    ///
    /// Returns an error when the bounded queue is full or the pool is stopped.
    pub fn submit<F>(&self, job: F) -> bool
    where
        F: FnOnce() -> LoopCallback + Send + 'static,
    {
        self.job_tx.try_send(Box::new(job)).is_ok()
    }

    /// Drain completed callbacks (non-blocking).
    pub fn drain(&self) -> Vec<LoopCallback> {
        let mut out = Vec::new();
        while let Ok(message) = self.result_rx.try_recv() {
            out.push(message.callback);
        }
        out
    }

    /// Number of worker threads.
    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }
}
