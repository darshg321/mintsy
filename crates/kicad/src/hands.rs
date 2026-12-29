//! Work that the processors of a computer share.
use std::sync::atomic::{AtomicUsize, Ordering};

/// What `work` makes of each of these, in their order. Which processor does which of them changes nothing.
pub fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    /// More of them would only wait for the memory.
    const MOST: usize = 8;
    // a browser has one, and does not say so
    let hands = std::thread::available_parallelism().map_or(1, usize::from).min(MOST).min(items.len());
    let next = AtomicUsize::new(0);
    let take = || -> Vec<(usize, R)> {
        let one = || {
            let index = next.fetch_add(1, Ordering::Relaxed);
            Some((index, work(items.get(index)?)))
        };
        std::iter::from_fn(one).collect()
    };
    let mut done = host::thread::scope(|scope| {
        let others: Vec<_> = (1..hands).map(|_| scope.spawn(take)).collect();
        let mut done = take();
        for other in others {
            // what one has lost is made up for below
            done.extend(other.join().unwrap_or_default());
        }
        done
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    let mut done = done.into_iter().peekable();
    let mut own = |index| done.next_if(|(at, _)| *at == index).map(|(_, own)| own);
    items.iter().enumerate().map(|(index, item)| own(index).unwrap_or_else(|| work(item))).collect()
}

#[cfg(test)]
mod tests {
    use super::each;

    #[test]
    fn everybody_gets_his_own_answer() {
        let items: Vec<u32> = (0..5000).collect();
        assert!(each(&items, |item| item * 3).into_iter().eq((0..5000).map(|item| item * 3)));
        assert!(each(&[] as &[u32], |item| *item).is_empty());
    }
}
