//! The same work on many files, on several threads.

use std::panic::resume_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// The least items a thread is started for.
const LEAST_EACH: usize = 4;
/// The most threads at work: more wait for the disk, and leave the computer less for other apps.
const MOST_THREADS: usize = 8;

/// How many threads [`map`] uses for many items: half of what the computer runs at once.
pub(crate) fn threads() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, MOST_THREADS)
}

/// `call` for each of `items`, in their order; `None` once `stop` says to give up.
pub(crate) fn map<T: Sync, R: Send>(items: &[T], stop: &(dyn Fn() -> bool + Sync), call: impl Fn(&T) -> R + Sync) -> Option<Vec<R>> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while !stop() {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else { break };
            done.push((at, call(item)));
        }
        done
    };
    // This thread works too, so one that can't start is not missed.
    let others = threads().min(items.len().div_ceil(LEAST_EACH)).saturating_sub(1);
    let mut done = thread::scope(|scope| {
        let started: Vec<_> = (0..others).filter_map(|_| thread::Builder::new().name("font-reader".into()).spawn_scoped(scope, work).ok()).collect();
        let mut done = work();
        for thread in started {
            done.extend(thread.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        done
    });
    if done.len() < items.len() {
        return None;
    }
    done.sort_unstable_by_key(|(at, _)| *at);
    Some(done.into_iter().map(|(_, result)| result).collect())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::map;

    #[test]
    fn results_keep_the_order_of_the_items_and_a_stop_gives_none() {
        for count in [0, 1, 3, 500] {
            let items: Vec<usize> = (0..count).collect();
            assert_eq!(map(&items, &|| false, |item| item * 2), Some(items.iter().map(|item| item * 2).collect()), "{count} items");
        }
        let calls = AtomicUsize::new(0);
        let items = vec![(); 10_000];
        let stopped = map(&items, &|| calls.load(Ordering::Relaxed) >= 20, |()| calls.fetch_add(1, Ordering::Relaxed));
        assert_eq!(stopped, None);
        assert!(calls.load(Ordering::Relaxed) < items.len(), "the rest is left");
    }
}
