pub trait CheckedSubOne: Sized {
    fn checked_sub_one(self) -> Option<Self>;
}

macro_rules! impl_checked_add_one {
    ($($t:ty),*) => {
        $(
            impl CheckedSubOne for $t {
                fn checked_sub_one(self) -> Option<Self> {
                    self.checked_sub(1)
                }
            }
        )*
    };
}

impl_checked_add_one!(u8, u16, u32, u64, u128, usize);