//! A stack that takes no memory while it is short, as most queries' are.

/// How many need no memory.
const FEW: usize = 4;

pub(crate) struct Stack<T> {
    few: [Option<T>; FEW],
    len: usize,
    rest: Vec<T>,
}

impl<T> Default for Stack<T> {
    fn default() -> Self {
        Self {
            few: std::array::from_fn(|_| None),
            len: 0,
            rest: vec![],
        }
    }
}

impl<T> Stack<T> {
    #[inline]
    pub fn push(&mut self, one: T) {
        if let Some(place) = self.few.get_mut(self.len) {
            *place = Some(one);
            self.len += 1;
        } else {
            // Seldom, so not among the code of those who push.
            self.keep(one);
        }
    }

    #[cold]
    fn keep(&mut self, one: T) {
        self.rest.push(one);
    }

    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        if !self.rest.is_empty() {
            return self.rest.pop();
        }
        self.len = self.len.checked_sub(1)?;
        self.few[self.len].take()
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
