pub struct DropGuard<F: FnOnce() + Copy>(pub F);

impl<F: FnOnce() + Copy> Drop for DropGuard<F> {
    fn drop(&mut self) {
        self.0()
    }
}
