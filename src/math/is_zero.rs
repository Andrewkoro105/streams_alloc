pub trait IsZero {
    fn is_zero(&self) -> bool;
}

macro_rules! impl_checked_add_one {
    ($($t:ty),*) => {
        $(
            impl IsZero for $t {
                fn is_zero(&self) -> bool {
                    *self == 0
                }
            }
        )*
    };
}

impl_checked_add_one!(u8, u16, u32, u64, u128, usize);