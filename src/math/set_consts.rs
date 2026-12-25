pub trait SetConsts {
    fn set_zero(&mut self);
    fn set_one(&mut self);
}

macro_rules! impl_checked_add_one {
    ($($t:ty),*) => {
        $(
            impl SetConsts for $t {
                fn set_zero(&mut self) {
                    *self = 0;
                }
                fn set_one(&mut self) {
                    *self = 1;
                }
            }
        )*
    };
}

impl_checked_add_one!(u8, u16, u32, u64, u128, usize);