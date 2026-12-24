pub mod math;
mod mem_api;

use crate::{
    math::{
        checked_add_one::CheckedAddOne, checked_sub_one::CheckedSubOne, is_zero::IsZero,
        mul_usize::MulUsize,
    },
    mem_api::{commit, decommit, page_size, reserve},
};
use std::{
    fmt::Debug,
    marker::PhantomData,
    mem, ptr,
    sync::{Mutex, MutexGuard, OnceLock},
};

pub struct Stream {
    current: *mut u8,
}

pub struct StreamLayout {
    pub layout: std::alloc::Layout,
    pub stream_id: Option<usize>,
}

struct MetaData<RC, LEN> {
    pub rc: RC,
    pub len: LEN,
}

pub const STREAMS_SIZE_512GB: usize = 549755813888;

pub struct StreamsAlloc<
    const STREAMS_COUNT: usize,
    const STREAMS_SIZE: usize = STREAMS_SIZE_512GB,
    const BLOCK_SIZE: usize = 4,
    const NEW_BLOCK_THRESHOLD: usize = 2,
    RC = u32,
    LEN = u16,
> where
    RC: CheckedAddOne + CheckedSubOne + IsZero + Copy,
    LEN: MulUsize + IsZero + TryFrom<usize> + Copy,
    LEN::Error: Debug,
{
    streams: [Mutex<Stream>; STREAMS_COUNT],
    init_guard: OnceLock<()>,
    _phantom: PhantomData<(RC, LEN)>,
}

unsafe impl<
    const STREAMS_COUNT: usize,
    const STREAMS_SIZE: usize,
    const BLOCK_SIZE: usize,
    const NEW_BLOCK_THRESHOLD: usize,
    RC,
    LEN,
> Sync for StreamsAlloc<STREAMS_COUNT, STREAMS_SIZE, BLOCK_SIZE, NEW_BLOCK_THRESHOLD, RC, LEN>
where
    RC: CheckedAddOne + CheckedSubOne + IsZero + Copy,
    LEN: MulUsize + IsZero + TryFrom<usize> + Copy,
    LEN::Error: Debug,
{
}

impl Stream {
    const fn new() -> Self {
        Self {
            current: ptr::null_mut(),
        }
    }
}

/// Алоцирует данные максимально подряд в рамках указанного потока.
/// Обычно данные выделяются блоками указанного размера, но если аллокация превышает пороговую величену для данных выделяется отдельный блок.
/// Следующий же блок всёравно начнётся с адреса кратнгого длине обычного блока.
/// Каждый блок начинается с метаданных: Числа объектов в блоке и его длины.
/// Если длина ровна 0 то это блок стандартного размера.
/// Если блок не стандартного размера на нём может находится только 1 объект.
impl<
    const STREAMS_COUNT: usize,
    const STREAMS_SIZE: usize,
    const BLOCK_SIZE: usize,
    const NEW_BLOCK_THRESHOLD: usize,
    RC,
    LEN,
> StreamsAlloc<STREAMS_COUNT, STREAMS_SIZE, BLOCK_SIZE, NEW_BLOCK_THRESHOLD, RC, LEN>
where
    RC: CheckedAddOne + CheckedSubOne + IsZero + Copy,
    LEN: MulUsize + IsZero + TryFrom<usize> + Copy,
    LEN::Error: Debug,
{
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        const {
            assert!(
                STREAMS_SIZE.is_power_of_two(),
                "STREAMS_SIZE must be a power of two"
            );
            assert!(
                BLOCK_SIZE.is_power_of_two(),
                "BLOCK_SIZE must be a power of two"
            );
            assert!(
                BLOCK_SIZE > NEW_BLOCK_THRESHOLD,
                "BLOCK_SIZE must be strictly greater than NEW_BLOCK_THRESHOLD"
            );
            assert!(STREAMS_COUNT > 0, "STREAMS_COUNT must be > 0");
        }

        Self {
            streams: [const { Mutex::new(Stream::new()) }; STREAMS_COUNT],
            init_guard: OnceLock::new(),
            _phantom: PhantomData,
        }
    }

    fn init(&self) {
        let start_space = unsafe { reserve(STREAMS_SIZE * STREAMS_COUNT) };
        if let Ok(reserve) = start_space {
            self.streams.iter().enumerate().for_each(|(i, stream)| {
                let mut stream = stream.lock().unwrap();
                stream.current = unsafe { reserve.cast::<u8>().add(STREAMS_SIZE * i) };
            });
        } else {
            panic!("It is impossible to request that much memory for initializing the allocator.")
        }
    }

    fn block_size() -> usize {
        page_size() * BLOCK_SIZE
    }

    fn new_block_threshold() -> usize {
        page_size() * NEW_BLOCK_THRESHOLD
    }

    fn add_rc(stream: &MutexGuard<Stream>, addr: usize) -> (usize, RC) {
        let current_block_addr = prev_multiple_of(addr, Self::block_size());
        let rc = unsafe {
            &mut (*stream
                .current
                .with_addr(current_block_addr)
                .cast::<MetaData<RC, LEN>>())
            .rc
        };

        *rc = rc.checked_add_one().unwrap();
        (current_block_addr, *rc)
    }

    fn sub_rc(stream: &MutexGuard<Stream>, addr: usize) -> (usize, RC) {
        let current_block_addr = prev_multiple_of(addr, Self::block_size());
        let rc = unsafe {
            &mut (*stream
                .current
                .with_addr(current_block_addr)
                .cast::<MetaData<RC, LEN>>())
            .rc
        };

        *rc = rc.checked_sub_one().unwrap();
        (current_block_addr, *rc)
    }

    fn get_block_len(stream: &MutexGuard<Stream>, addr: usize) -> Option<LEN> {
        let current_block_addr = prev_multiple_of(addr, Self::block_size());
        let len = unsafe {
            (*stream
                .current
                .with_addr(current_block_addr)
                .cast::<MetaData<RC, LEN>>())
            .len
        };
        (!len.is_zero()).then_some(len)
    }

    fn meta_data_len() -> usize {
        mem::size_of::<MetaData<RC, LEN>>()
    }

    pub unsafe fn alloc(&self, layout: StreamLayout) -> *mut u8 {
        self.init_guard.get_or_init(|| {
            self.init();
        });

        if let Some(stream_id) = layout.stream_id {
            let mut stream = self.streams[stream_id].lock().unwrap();

            let addr = (stream.current.addr()).next_multiple_of(layout.layout.align());
            let next_block_addr = addr.next_multiple_of(Self::block_size());
            let size = layout.layout.size();
            if size < Self::new_block_threshold() && next_block_addr - addr >= size {
                Self::add_rc(&stream, addr);
                stream.current = stream.current.with_addr(addr + size);
                stream.current.with_addr(addr)
            } else {
                if size < Self::new_block_threshold() {
                    let commit_result = unsafe {
                        commit(
                            stream.current.with_addr(next_block_addr).cast(),
                            Self::block_size(),
                        )
                    };

                    if let Err(err) = commit_result {
                        panic!("alloc: {err}")
                    }

                    let meta_data = unsafe {
                        &mut *stream
                            .current
                            .with_addr(next_block_addr)
                            .cast::<MetaData<RC, LEN>>()
                    };

                    meta_data.rc = meta_data.rc.checked_add_one().unwrap();
                    meta_data.len = 0usize.try_into().unwrap();

                    stream.current = stream
                        .current
                        .with_addr(next_block_addr + Self::meta_data_len() + size);
                } else {
                    let real_size = (Self::meta_data_len() + size).next_multiple_of(page_size());
                    let commit_result = unsafe {
                        commit(stream.current.with_addr(next_block_addr).cast(), real_size)
                    };

                    if let Err(err) = commit_result {
                        panic!("alloc: {err}")
                    }

                    let meta_data = unsafe {
                        &mut *stream
                            .current
                            .with_addr(next_block_addr)
                            .cast::<MetaData<RC, LEN>>()
                    };

                    meta_data.rc = meta_data.rc.checked_add_one().unwrap();
                    meta_data.len = (real_size / page_size()).try_into().unwrap();

                    stream.current = stream.current.with_addr(
                        next_block_addr + real_size.next_multiple_of(Self::block_size()),
                    );
                }
                stream
                    .current
                    .with_addr(next_block_addr + Self::meta_data_len())
            }
        } else {
            unsafe { std::alloc::alloc(layout.layout) }
        }
    }

    pub unsafe fn dealloc(&self, ptr: *mut u8, layout: StreamLayout) {
        if let Some(stream_id) = layout.stream_id {
            let stream = self.streams[stream_id].lock().unwrap();

            let (current_block_addr, rc) = Self::sub_rc(&stream, ptr.addr());
            if rc.is_zero() {
                let len = Self::get_block_len(&stream, ptr.addr());
                let decommit_result = if let Some(len) = len {
                    unsafe {
                        decommit(
                            stream.current.with_addr(current_block_addr).cast(),
                            len.mul_usize(page_size()),
                        )
                    }
                } else {
                    unsafe {
                        decommit(
                            stream.current.with_addr(current_block_addr).cast(),
                            Self::block_size(),
                        )
                    }
                };

                if let Err(err) = decommit_result {
                    panic!("alloc: {err}")
                }
            }
        } else {
            unsafe { std::alloc::dealloc(ptr, layout.layout) }
        }
    }
}

fn prev_multiple_of(n: usize, rhs: usize) -> usize {
    n - (n % rhs)
}

#[cfg(test)]
mod test {
    use std::alloc::Layout;

    use crate::{StreamLayout, StreamsAlloc};

    #[test]
    fn one_stream_test() {
        static alloc: StreamsAlloc<1> = StreamsAlloc::new();

        struct A {
            pub a: u8,
            pub b: u64,
            pub c: u128,
            pub s: String,
        }
        struct B {
            pub v: Vec<A>,
            pub a: isize,
        }

        let a = A {
            a: 1,
            b: 1000,
            c: 1000000000,
            s: "test".to_owned(),
        };

        let a2 = A {
            a: 2,
            b: 2000,
            c: 2000000000,
            s: "test2".to_owned(),
        };

        let b = B {
            a: -300,
            v: vec![
                A {
                    a: 3,
                    b: 3000,
                    c: 3000000000,
                    s: "test3".to_owned(),
                },
                A {
                    a: 4,
                    b: 4000,
                    c: 4000000000,
                    s: "test4".to_owned(),
                },
                A {
                    a: 5,
                    b: 5000,
                    c: 5000000000,
                    s: "test5".to_owned(),
                },
            ],
        };
        let a_ptr = unsafe {
            alloc.alloc(StreamLayout {
                stream_id: Some(0),
                layout: Layout::for_value(&a),
            })
        };
        let a2_ptr = unsafe {
            alloc.alloc(StreamLayout {
                stream_id: Some(0),
                layout: Layout::for_value(&a2),
            })
        };
        let b_ptr = unsafe {
            alloc.alloc(StreamLayout {
                stream_id: Some(0),
                layout: Layout::for_value(&b),
            })
        };

        println!(
            "a_ptr: {} (0), a2_ptr: {} ({}), b_ptr: {} ({})",
            a_ptr.addr(),
            a2_ptr.addr(),
            a2_ptr.addr() - a_ptr.addr(),
            b_ptr.addr(),
            b_ptr.addr() - a2_ptr.addr(),
        );


        unsafe {
            alloc.dealloc(a_ptr, StreamLayout {
                stream_id: Some(0),
                layout: Layout::for_value(&a),
            })
        };
        unsafe {
            alloc.dealloc(a2_ptr, StreamLayout {
                stream_id: Some(0),
                layout: Layout::for_value(&a2),
            })
        };
        unsafe {
            alloc.dealloc(b_ptr, StreamLayout {
                stream_id: Some(0),
                layout: Layout::for_value(&b),
            })
        };
    }
}
