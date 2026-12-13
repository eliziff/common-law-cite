//! Persistent workers keep the grammar search caches warm across documents.
//! Nested reads run inline so workers never wait for the same pool.
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, LazyLock, Mutex};

type Job = Box<dyn FnOnce() + Send>;
thread_local!(static READER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

static JOBS: LazyLock<mpsc::Sender<Job>> = LazyLock::new(|| {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(4);
    let (jobs, waiting) = mpsc::channel::<Job>();
    let waiting = Arc::new(Mutex::new(waiting));
    for _ in 0..threads {
        let waiting = Arc::clone(&waiting);
        std::thread::spawn(move || loop {
            READER.set(true);
            let job = waiting.lock().expect("reading jobs").recv();
            let Ok(job) = job else { break };
            job();
        });
    }
    jobs
});

/// Schedule an independent document read. Call the returned function to
/// collect its result. Keep only a bounded number of outstanding reads.
pub fn submit_read<R: Send + 'static>(
    read: impl FnOnce() -> R + Send + 'static,
) -> impl FnOnce() -> R + Send {
    let (send, receive) = mpsc::sync_channel(1);
    let job = move || {
        let _ = send.send(catch_unwind(AssertUnwindSafe(read)));
    };
    if READER.get() || cfg!(target_arch = "wasm32") {
        job();
    } else {
        JOBS.send(Box::new(job)).expect("reading threads");
    }
    move || {
        receive
            .recv()
            .expect("read result")
            .unwrap_or_else(|panic| resume_unwind(panic))
    }
}

/// Read independent regions in input order.
pub(crate) fn read_each<T: Send + 'static, R: Send + 'static>(
    items: Vec<T>,
    read: impl Fn(T) -> R + Send + Sync + 'static,
) -> Vec<R> {
    if items.len() < 2 || READER.get() || cfg!(target_arch = "wasm32") {
        return items.into_iter().map(read).collect();
    }
    let read = Arc::new(read);
    let pending: Vec<_> = items
        .into_iter()
        .map(|item| {
            let read = Arc::clone(&read);
            submit_read(move || read(item))
        })
        .collect();
    pending.into_iter().map(|finish| finish()).collect()
}
