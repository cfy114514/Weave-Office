//! One disk operation per tab. A superseded job exits between files. Keep
//! its receiver until then, so fast typing never builds a queue of scans.
use super::{Folder, Notes, SearchResults};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

pub(super) enum Output {
    Folder(Folder),
    Search(SearchResults),
    Notes(Notes),
}

#[derive(Default)]
pub(super) struct Worker {
    active: Option<Active>,
    pub failed: bool,
}

struct Active {
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<Option<Output>>,
    scanning: bool,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Worker {
    pub fn ready(&self) -> bool {
        !self.failed && self.active.is_none()
    }

    pub fn cancel(&mut self, include_folder: bool) {
        if let Some(active) = &self.active
            && (include_folder || !active.scanning)
        {
            active.cancelled.store(true, Ordering::Relaxed);
        }
        self.failed = false;
    }

    pub fn start(
        &mut self,
        ctx: &egui::Context,
        scanning: bool,
        work: impl FnOnce(&AtomicBool) -> Option<Output> + Send + 'static,
    ) {
        if !self.ready() {
            return;
        }
        let (tx, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let ctx = ctx.clone();
        let task = std::thread::Builder::new()
            .name("weave-folder".into())
            .spawn(move || {
                let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&flag)))
                    .ok()
                    .flatten();
                let _ = tx.send(value);
                ctx.request_repaint();
            });
        if task.is_ok() {
            self.active = Some(Active {
                cancelled,
                result,
                scanning,
            });
        } else {
            self.failed = true;
        }
    }

    pub fn poll(&mut self) -> Option<Output> {
        let active = self.active.as_ref()?;
        let value = match active.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            result => result.ok().flatten(),
        };
        self.finish(value)
    }

    fn finish(&mut self, value: Option<Output>) -> Option<Output> {
        let active = self.active.take()?;
        let cancelled = active.cancelled.load(Ordering::Relaxed);
        if cancelled {
            return None;
        }
        self.failed = value.is_none();
        value
    }

    #[cfg(test)]
    pub fn wait(&mut self) -> Option<Output> {
        let value = self
            .active
            .as_ref()
            .unwrap()
            .result
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        self.finish(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_discards_late_output_and_does_not_queue_more_jobs() {
        let ctx = egui::Context::default();
        let mut worker = Worker::default();
        let (release, blocked) = mpsc::channel();
        worker.start(&ctx, false, move |cancelled| {
            blocked.recv().unwrap();
            assert!(cancelled.load(Ordering::Relaxed));
            Some(Output::Search(Default::default()))
        });
        worker.cancel(false);
        assert!(!worker.ready());
        worker.start(&ctx, false, |_| Some(Output::Notes(Default::default())));
        release.send(()).unwrap();
        assert!(worker.wait().is_none());
        assert!(worker.ready());
        worker.start(&ctx, false, |_| Some(Output::Notes(Default::default())));
        assert!(matches!(worker.wait(), Some(Output::Notes(_))));
    }

    #[test]
    fn failed_job_stops_retries_until_reset() {
        let ctx = egui::Context::default();
        let mut worker = Worker::default();
        worker.start(&ctx, true, |_| panic!("reader failed"));
        assert!(worker.wait().is_none());
        assert!(worker.failed);
        assert!(!worker.ready());
        worker.cancel(true);
        assert!(worker.ready());
    }
}
