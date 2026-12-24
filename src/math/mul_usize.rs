pub trait MulUsize {
    fn mul_usize(self, a: usize) -> usize;
}

macro_rules! impl_checked_add_one {
    ($($t:ty),*) => {
        $(
            impl MulUsize for $t {
                fn mul_usize(self, a: usize) -> usize {
                    a * (self as usize)
                }
            }
        )*
    };
}

impl_checked_add_one!(u8, u16, u32, u64, u128, usize);