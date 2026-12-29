//! Work for several processors.
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Does the pieces of a work on several processors if there are any.
pub(crate) fn shared(count: usize, work: &(dyn Fn(usize) + Sync)) {
    const MOST_THREADS: usize = 8;
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS).min(count);
    let next = AtomicUsize::new(0);
    let run = || {
        while let Some(index) = Some(next.fetch_add(1, Ordering::Relaxed)).filter(|index| *index < count) {
            work(index);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            // where there are no threads, as in a browser, everything is done here
            let _ = std::thread::Builder::new().spawn_scoped(scope, run);
        }
        run();
    });
}

/// What `work` makes of each item, in their order.
pub fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::default()).collect();
    shared(items.len(), &|index| {
        let result = work(&items[index]);
        if let Ok(mut place) = results[index].lock() {
            *place = Some(result);
        }
    });
    results.into_iter().filter_map(|place| place.into_inner().ok().flatten()).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_stand_in_the_order_of_the_items() {
        let items: Vec<u64> = (0..1000).collect();
        assert!(super::each(&items, |item| item * item).into_iter().eq(items.iter().map(|item| item * item)));
        assert!(super::each(&[], |item: &u64| *item).is_empty());
    }
}
