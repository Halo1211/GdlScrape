use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use gdl_store::FeatureStore;

type Work = Box<dyn FnOnce(&FeatureStore) + Send>;

/// Serializes run writes and preparation off the GUI thread.
#[derive(Clone)]
pub(crate) struct PersistenceWorker {
    sender: mpsc::Sender<Work>,
    pending: Arc<AtomicUsize>,
}

impl PersistenceWorker {
    pub(crate) fn new(store: Arc<FeatureStore>) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<Work>();
        let pending = Arc::new(AtomicUsize::new(0));
        let outstanding = Arc::clone(&pending);
        std::thread::Builder::new()
            .name("gdlscrape-persistence".to_owned())
            .spawn(move || {
                while let Ok(work) = receiver.recv() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&store)));
                    outstanding.fetch_sub(1, Ordering::Release);
                }
            })?;
        Ok(Self { sender, pending })
    }

    pub(crate) fn submit(
        &self,
        work: impl FnOnce(&FeatureStore) + Send + 'static,
    ) -> Result<(), String> {
        self.pending.fetch_add(1, Ordering::Relaxed);
        self.sender.send(Box::new(work)).map_err(|_| {
            self.pending.fetch_sub(1, Ordering::Release);
            "Background database worker is unavailable.".to_owned()
        })
    }

    pub(crate) fn request<T: Send + 'static>(
        &self,
        work: impl FnOnce(&FeatureStore) -> T + Send + 'static,
    ) -> Result<mpsc::Receiver<T>, String> {
        let (sender, receiver) = mpsc::channel();
        self.submit(move |store| {
            let _ = sender.send(work(store));
        })?;
        Ok(receiver)
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending.load(Ordering::Acquire) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_blocked_database_task_preserves_order_without_blocking_submission() {
        let dir = std::env::temp_dir().join(format!("gdlscrape-db-worker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directory");
        let store = Arc::new(FeatureStore::new(dir.join("library.sqlite3")).expect("store"));
        let blocker = rusqlite::Connection::open(store.path()).expect("second connection");
        blocker
            .execute_batch("BEGIN IMMEDIATE")
            .expect("hold SQLite write lock");
        let worker = PersistenceWorker::new(store).expect("database worker");
        let (entered, running) = mpsc::channel();
        let write = worker
            .request(move |store| {
                entered.send(()).expect("entered");
                store.set_meta("first", "written")
            })
            .expect("first task");
        running
            .recv_timeout(Duration::from_secs(5))
            .expect("task started");
        let subsequent = worker
            .request(|store| store.meta("first"))
            .expect("submit while busy");
        assert!(worker.is_busy());
        assert!(matches!(
            subsequent.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(matches!(write.try_recv(), Err(mpsc::TryRecvError::Empty)));
        blocker
            .execute_batch("ROLLBACK")
            .expect("release SQLite write lock");
        drop(blocker);
        write
            .recv_timeout(Duration::from_secs(5))
            .expect("write reply")
            .expect("write");
        assert_eq!(
            subsequent
                .recv_timeout(Duration::from_secs(5))
                .expect("reply")
                .expect("read"),
            Some("written".into())
        );
        drop(worker);
        let _ = std::fs::remove_dir_all(dir);
    }
}
