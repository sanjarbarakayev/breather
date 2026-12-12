use std::collections::VecDeque;

pub struct Ring<T> {
    cap: usize,
    items: VecDeque<T>,
}

impl<T: Clone> Ring<T> {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            items: VecDeque::with_capacity(cap),
        }
    }

    pub fn push(&mut self, item: T) {
        if self.cap == 0 {
            return;
        }
        if self.items.len() == self.cap {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub fn last(&self) -> Option<&T> {
        self.items.back()
    }

    /// Newest item matching `pred`.
    pub fn rfind(&self, pred: impl Fn(&T) -> bool) -> Option<&T> {
        self.items.iter().rev().find(|i| pred(i))
    }

    /// Clones of the items matching `pred`, oldest first.
    pub fn since(&self, pred: impl Fn(&T) -> bool) -> Vec<T> {
        self.items.iter().filter(|i| pred(i)).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_newest_within_capacity() {
        let mut r = Ring::new(3);
        for i in 1..=5 {
            r.push(i);
        }
        assert_eq!(r.since(|_| true), vec![3, 4, 5]);
    }

    #[test]
    fn last_and_rfind_read_newest_first() {
        let mut r = Ring::new(5);
        assert_eq!(r.last(), None);
        for i in 1..=5 {
            r.push(i);
        }
        assert_eq!(r.last(), Some(&5));
        assert_eq!(r.rfind(|i| i % 2 == 0), Some(&4));
        assert_eq!(r.rfind(|i| *i > 9), None);
    }

    #[test]
    fn since_filters_in_insertion_order() {
        let mut r = Ring::new(10);
        for i in 1..=6 {
            r.push(i);
        }
        assert_eq!(r.since(|i| i % 2 == 0), vec![2, 4, 6]);
    }
}
