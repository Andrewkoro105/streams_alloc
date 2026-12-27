use std::{fmt::Debug, ops::Range};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangeSet<T> {
    ranges: Vec<Range<T>>,
}

impl<T: Ord + Copy + Debug> RangeSet<T> {
    pub const fn new() -> Self {
        Self { ranges: Vec::new() }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            ranges: Vec::with_capacity(capacity),
        }
    }

    pub fn as_slice(&self) -> &[Range<T>] {
        &self.ranges
    }

    pub fn is_disjoint(&self, query: &Range<T>) -> Option<T> {
        let last = self.ranges.last()?;
        if last.end <= query.start {
            return None;
        }

        let idx = self.ranges.partition_point(|r| r.end <= query.start);
        (self.ranges[idx].start >= query.end).then_some(self.ranges[idx].end)
    }

    pub fn add(&mut self, new: Range<T>) {
        if new.is_empty() {
            return;
        }

        if let Some(last) = self.ranges.last_mut() {
            if new.start == last.end {
                last.end = new.end;
                return;
            } else if new.start > last.end {
                self.ranges.push(new);
                return;
            }
        } else {
            self.ranges.push(new);
            return;
        }

        //TODO: add warn

        let idx = self.ranges.partition_point(|r| r.end < new.start);

        let touch_left = idx > 0 && self.ranges[idx - 1].end == new.start;
        let touch_right = idx < self.ranges.len() && self.ranges[idx].start == new.end;

        match (touch_left, touch_right) {
            (true, true) => {
                self.ranges[idx - 1].end = self.ranges[idx].end;
                self.ranges.remove(idx);
            }
            (true, false) => {
                self.ranges[idx - 1].end = new.end;
            }
            (false, true) => {
                self.ranges[idx].start = new.start;
            }
            (false, false) => {
                self.ranges.insert(idx, new);
            }
        }
    }

    pub fn sub(&mut self, rem: Range<T>) {
        if rem.is_empty() {
            return;
        }

        let idx = self.ranges.partition_point(|r| r.end <= rem.start);
        debug_assert!(
            idx < self.ranges.len()
                && self.ranges[idx].start <= rem.start
                && self.ranges[idx].end >= rem.end,
            "Вычитаемый диапазон {rem:?} выходит за пределы существующего {self:?}"
        );

        let r = self.ranges[idx].clone();

        match (r.start == rem.start, r.end == rem.end) {
            (true, true) => {
                self.ranges.remove(idx);
            }
            (true, false) => {
                self.ranges[idx].start = rem.end;
            }
            (false, true) => {
                self.ranges[idx].end = rem.start;
            }
            (false, false) => {
                self.ranges[idx].end = rem.start;
                self.ranges.insert(idx + 1, rem.end..r.end);
            }
        }
    }

    pub fn contains(&self, value: T) -> bool {
        let idx = self.ranges.partition_point(|r| r.end <= value);
        idx < self.ranges.len() && self.ranges[idx].start <= value
    }

    pub fn contains_start(&self, value: T) -> bool {
        self.ranges.iter().any(|r| r.start == value)
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }
}
