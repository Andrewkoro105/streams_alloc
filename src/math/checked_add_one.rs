pub trait CheckedAddOne: Sized {
    fn checked_add_one(self) -> Option<Self>;
}

macro_rules! impl_checked_add_one {
    ($($t:ty),*) => {
        $(
            impl CheckedAddOne for $t {
                fn checked_add_one(self) -> Option<Self> {
                    self.checked_add(1)
                }
            }
        )*
    };
}

impl_checked_add_one!(u8, u16, u32, u64, u128, usize);