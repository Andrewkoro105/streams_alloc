use std::{
    alloc::Layout, ops::{Deref, DerefMut}, ptr::{NonNull, drop_in_place},
};

use crate::{drop_guard::DropGuard, StreamLayout, StreamsAllocator};

pub struct StreamsBox<'alloc, T> {
    stream_id: Option<usize>,
    iner_ptr: NonNull<T>,
    allocator: &'alloc dyn StreamsAllocator,
}

impl<'alloc, T> StreamsBox<'alloc, T> {
    pub fn new(
        stream_id: Option<usize>,
        value: T,
        allocator: &'alloc dyn StreamsAllocator,
    ) -> Self {
        let layout = Layout::new::<T>();
        let iner_ptr = if layout.size() == 0 {
            std::mem::forget(value);
            NonNull::<T>::dangling()
        } else {
            let Some(iner_ptr) = NonNull::new(unsafe {
                allocator
                    .alloc(StreamLayout {
                        stream_id,
                        layout: Layout::new::<T>(),
                    })
                    .cast()
            }) else {
                panic!("It’s impossible to single out the memory.")
            };

            unsafe {
                iner_ptr.write(value);
            }
            iner_ptr
        };
        Self {
            stream_id,
            iner_ptr,
            allocator,
        }
    }
}

impl<'alloc, T> Drop for StreamsBox<'alloc, T> {
    fn drop(&mut self) {
        let _drop_guard = DropGuard(|| {
            let layout = Layout::new::<T>();
            if layout.size() != 0 {
                unsafe {
                    self.allocator.dealloc(
                        self.iner_ptr.as_ptr().cast(),
                        StreamLayout {
                            layout,
                            stream_id: self.stream_id,
                        },
                    )
                };
            }
        });
        unsafe { drop_in_place(self.iner_ptr.as_ptr()) };
    }
}

impl<'alloc, T> AsRef<T> for StreamsBox<'alloc, T> {
    fn as_ref(&self) -> &T {
        unsafe { self.iner_ptr.as_ref() }
    }
}

impl<'alloc, T> AsMut<T> for StreamsBox<'alloc, T> {
    fn as_mut(&mut self) -> &mut T {
        unsafe { self.iner_ptr.as_mut() }
    }
}

impl<'alloc, T> Deref for StreamsBox<'alloc, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        unsafe { self.iner_ptr.as_ref() }
    }
}

impl<'alloc, T> DerefMut for StreamsBox<'alloc, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { self.iner_ptr.as_mut() }
    }
}

unsafe impl<'alloc, T: Send> Send for StreamsBox<'alloc, T> {}
unsafe impl<'alloc, T: Sync> Sync for StreamsBox<'alloc, T> {}

