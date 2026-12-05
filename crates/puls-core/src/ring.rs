//! Fixed-capacity ring buffer: pushing into a full buffer drops the oldest item.

use std::collections::VecDeque;

/// A bounded FIFO. Iteration order is oldest to newest.
#[derive(Debug, Clone)]
pub struct RingBuffer<T> {
    cap: usize,
    items: VecDeque<T>,
}

impl<T> RingBuffer<T> {
    /// Creates a buffer holding at most `cap` items (`cap` is clamped to at least 1).
    pub fn new(cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            cap,
            items: VecDeque::with_capacity(cap.min(4096)),
        }
    }

    /// Appends an item, evicting the oldest one when full.
    pub fn push(&mut self, item: T) {
        if self.items.len() == self.cap {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// Newest item, if any.
    pub fn last(&self) -> Option<&T> {
        self.items.back()
    }

    /// Iterates oldest to newest.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator {
        self.items.iter()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

impl<T: Clone> RingBuffer<T> {
    /// Copies the contents (oldest to newest) into a `Vec`.
    pub fn to_vec(&self) -> Vec<T> {
        self.items.iter().cloned().collect()
    }

    /// Copies the newest `n` items (oldest to newest).
    pub fn tail(&self, n: usize) -> Vec<T> {
        let skip = self.items.len().saturating_sub(n);
        self.items.iter().skip(skip).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_when_full() {
        let mut r = RingBuffer::new(3);
        for i in 1..=5 {
            r.push(i);
        }
        assert_eq!(r.to_vec(), vec![3, 4, 5]);
        assert_eq!(r.len(), 3);
        assert_eq!(r.last(), Some(&5));
    }

    #[test]
    fn tail_returns_newest_in_order() {
        let mut r = RingBuffer::new(10);
        for i in 0..6 {
            r.push(i);
        }
        assert_eq!(r.tail(2), vec![4, 5]);
        assert_eq!(r.tail(100).len(), 6);
    }

    #[test]
    fn zero_capacity_is_clamped() {
        let mut r = RingBuffer::new(0);
        r.push(1);
        r.push(2);
        assert_eq!(r.to_vec(), vec![2]);
        assert_eq!(r.capacity(), 1);
    }

    #[test]
    fn empty_buffer() {
        let r: RingBuffer<u8> = RingBuffer::new(4);
        assert!(r.is_empty());
        assert_eq!(r.last(), None);
        assert!(r.tail(3).is_empty());
    }
}
