// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Work on files that a command needs, but may not wait for as long as it takes. Hadal's window waits for a
//! command, and Hadal ends an app that gives no answer for 5 s (`Limits::answer`). A file can take longer than
//! that: on a disk that has to start, on a network, or one that has to be read through.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a command waits. The rest of Hadal's 5 s is for everything else it does.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long the result of late work is kept for the next try. After that, the file may have changed.
const KEPT: Duration = Duration::from_secs(300);

/// `None` while the work goes on.
type Jobs<T> = BTreeMap<PathBuf, Option<(Instant, Result<T, String>)>>;

/// One kind of work, by the file that it is about.
pub struct Patience<T>(Arc<(Mutex<Jobs<T>>, Condvar)>);

impl<T> Default for Patience<T> {
    fn default() -> Self {
        Patience(Arc::new((Mutex::new(Jobs::new()), Condvar::new())))
    }
}

fn lock<T>(jobs: &Mutex<Jobs<T>>) -> MutexGuard<'_, Jobs<T>> {
    let mut jobs = jobs.lock().unwrap_or_else(PoisonError::into_inner);
    jobs.retain(|_, job| job.as_ref().is_none_or(|(done, _)| done.elapsed() < KEPT));
    jobs
}

impl<T: Send + 'static> Patience<T> {
    /// The result of `work`. If it takes too long it goes on, and this is an error that says to try again: then
    /// the same work is not done twice.
    pub fn wait(&self, path: &Path, work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
        let until = Instant::now() + PATIENCE;
        let (jobs, changed) = &*self.0;
        let mut now = lock(jobs);
        if !now.contains_key(path) {
            let (all, key) = (self.0.clone(), path.to_path_buf());
            let work = move || {
                let done = catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err("bug: Moray failed while it read this file".into()));
                lock(&all.0).insert(key, Some((Instant::now(), done)));
                all.1.notify_all();
            };
            std::thread::Builder::new().name("moray-file".into()).spawn(work).map_err(|e| e.to_string())?;
            now.insert(path.into(), None);
        }
        loop {
            if let Some(Some(_)) = now.get(path) {
                return now.remove(path).flatten().expect("just seen").1;
            }
            let left = until.saturating_duration_since(Instant::now());
            // Gone: two waited for the same work, and the other has its result.
            if left.is_zero() || !now.contains_key(path) {
                return Err(format!("{} takes long to open. Moray goes on with it: try again in a moment", path.display()));
            }
            now = changed.wait_timeout(now, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Whether any work goes on, or has a result that nobody has fetched yet.
    pub fn is_busy(&self) -> bool {
        !lock(&self.0.0).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn late_work_is_done_once_and_fetched_by_the_next_try() {
        let all = Patience::default();
        let (go, wait) = channel::<()>();
        let (one, two) = (Path::new("one"), Path::new("two"));
        let began = Instant::now();
        let e = all.wait(one, move || wait.recv().map(|()| 1).map_err(|e| e.to_string())).unwrap_err();
        assert!(e.contains("one takes long") && began.elapsed() < Duration::from_secs(5), "{e}");
        // Others do not wait for it.
        assert_eq!(all.wait(two, || Ok(2)), Ok(2));
        assert!(all.is_busy());
        go.send(()).unwrap();
        assert_eq!(all.wait(one, || panic!("done twice")), Ok(1));
        assert!(!all.is_busy());
        assert!(all.wait(one, || panic!("on purpose")).unwrap_err().contains("bug"));
        assert_eq!(all.wait(one, || Ok(3)), Ok(3));
    }
}
