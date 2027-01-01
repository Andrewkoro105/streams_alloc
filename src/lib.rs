pub mod math;
pub mod r#box;
mod mem_api;
pub(crate) mod drop_guard;

use crate::{
    math::{
        checked_add_one::CheckedAddOne, checked_sub_one::CheckedSubOne, is_zero::IsZero,
        mul_usize::MulUsize, range_set::RangeSet, set_consts::SetConsts,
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
    end: usize,
    current: *mut u8,
    alloced: RangeSet<usize>,
}

#[derive(Debug)]
pub struct StreamLayout {
    pub layout: std::alloc::Layout,
    pub stream_id: Option<usize>,
}

#[repr(C)]
struct MetaData<RC, LEN> {
    pub rc: RC,
    pub len: LEN,
}

pub trait StreamsAllocator {
    unsafe fn alloc(&self, layout: StreamLayout) -> *mut u8;
    unsafe fn dealloc(&self, ptr: *mut u8, layout: StreamLayout);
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
    RC: CheckedAddOne + CheckedSubOne + IsZero + SetConsts + Copy,
    LEN: MulUsize + IsZero + SetConsts + TryFrom<usize> + TryInto<usize> + Debug + Copy,
    <LEN as TryFrom<usize>>::Error: Debug,
    <LEN as TryInto<usize>>::Error: Debug,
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
    RC: CheckedAddOne + CheckedSubOne + IsZero + SetConsts + Copy,
    LEN: MulUsize + IsZero + SetConsts + TryFrom<usize> + TryInto<usize> + Debug + Copy,
    <LEN as TryFrom<usize>>::Error: Debug,
    <LEN as TryInto<usize>>::Error: Debug,
{
}

impl Stream {
    const fn new() -> Self {
        Self {
            end: 0,
            current: ptr::null_mut(),
            alloced: RangeSet::new(),
        }
    }
}

impl<
        const STREAMS_COUNT: usize,
        const STREAMS_SIZE: usize,
        const BLOCK_SIZE: usize,
        const NEW_BLOCK_THRESHOLD: usize,
        RC,
        LEN,
    > StreamsAlloc<STREAMS_COUNT, STREAMS_SIZE, BLOCK_SIZE, NEW_BLOCK_THRESHOLD, RC, LEN>
where
    RC: CheckedAddOne + CheckedSubOne + IsZero + SetConsts + Copy,
    LEN: MulUsize + IsZero + SetConsts + TryFrom<usize> + TryInto<usize> + Debug + Copy,
    <LEN as TryFrom<usize>>::Error: Debug,
    <LEN as TryInto<usize>>::Error: Debug,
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
        let start_space = unsafe { reserve(STREAMS_SIZE * STREAMS_COUNT, Self::block_size()) };
        if let Ok(reserve) = start_space {
            self.streams.iter().enumerate().for_each(|(i, stream)| {
                let mut stream = stream.lock().unwrap();
                stream.end = reserve.addr() + STREAMS_SIZE * (i + 1);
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

    const fn meta_data_len() -> usize {
        mem::size_of::<MetaData<RC, LEN>>()
    }

    fn commit(&self, stream: &MutexGuard<Stream>, next_block_addr: usize, len: Option<usize>) {
        let commit_result = unsafe {
            commit(
                stream.current.with_addr(next_block_addr).cast(),
                len.unwrap_or(Self::block_size()),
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

        meta_data.rc.set_one();
        if let Some(len) = len {
            meta_data.len = (len / page_size()).try_into().unwrap();
        } else {
            meta_data.len.set_zero();
        }
    }

    fn len2usize(len: LEN) -> usize {
        len.try_into().unwrap() * page_size()
    }

    pub fn is_empty(&self) -> bool {
        self.streams.iter().all(|strem| strem.lock().unwrap().alloced.is_empty())
    }
}

fn prev_multiple_of(n: usize, rhs: usize) -> usize {
    n - (n % rhs)
}

impl<
        const STREAMS_COUNT: usize,
        const STREAMS_SIZE: usize,
        const BLOCK_SIZE: usize,
        const NEW_BLOCK_THRESHOLD: usize,
        RC,
        LEN,
    > StreamsAllocator for StreamsAlloc<STREAMS_COUNT, STREAMS_SIZE, BLOCK_SIZE, NEW_BLOCK_THRESHOLD, RC, LEN>
where
    RC: CheckedAddOne + CheckedSubOne + IsZero + SetConsts + Copy,
    LEN: MulUsize + IsZero + SetConsts + TryFrom<usize> + TryInto<usize> + Debug + Copy,
    <LEN as TryFrom<usize>>::Error: Debug,
    <LEN as TryInto<usize>>::Error: Debug,
{
    unsafe fn alloc(&self, layout: StreamLayout) -> *mut u8 {
        self.init_guard.get_or_init(|| {
            self.init();
        });

        if let Some(stream_id) = layout.stream_id {
            let mut stream = self.streams[stream_id].lock().unwrap();

            let addr = (stream.current.addr()).next_multiple_of(layout.layout.align());
            let next_block_addr = stream.current.addr().next_multiple_of(Self::block_size());
            let size = layout.layout.size();
            if size < Self::new_block_threshold() && next_block_addr - addr >= size {
                Self::add_rc(&stream, addr);
                stream.current = stream.current.with_addr(addr + size);
                stream.current.with_addr(addr)
            } else {
                let mut next_block_addr = next_block_addr;
                let (real_size, next_obj_addr) = loop {
                    let not_aligment_next_obj_addr = next_block_addr + Self::meta_data_len();
                    let next_obj_addr =
                        not_aligment_next_obj_addr.next_multiple_of(layout.layout.align());
                    let obj_aligment_over_size = next_obj_addr - not_aligment_next_obj_addr;

                    if obj_aligment_over_size > Self::block_size() - Self::meta_data_len() {
                        next_block_addr += Self::block_size();
                        continue;
                    }

                    let size = Self::meta_data_len() + obj_aligment_over_size + size;
                    let real_size = (size >= Self::new_block_threshold())
                        .then(|| (size).next_multiple_of(page_size()));

                    let is_disjoint = stream.alloced.is_disjoint(
                        &(next_block_addr
                            ..(next_block_addr + real_size.unwrap_or(Self::block_size()))),
                    );
                    if let Some(next) = is_disjoint {
                        next_block_addr = next;
                    } else {
                        if (next_block_addr + real_size.unwrap_or_else(|| Self::block_size()))
                            <= stream.end
                        {
                            break (real_size, next_obj_addr);
                        } else {
                            next_block_addr = stream.end - STREAMS_SIZE;
                            stream.current = stream.current.with_addr(next_block_addr);
                        }
                    }
                };

                self.commit(&stream, next_block_addr, real_size);

                let all_size =
                    real_size.map(|real_size| real_size.next_multiple_of(Self::block_size()));
                // println!(
                //     "alloc new bloc {stream_id}: {next_block_addr}..{} [{real_size:?}]",
                //     next_block_addr + size
                // );
                stream.alloced.add(
                    next_block_addr..(next_block_addr + all_size.unwrap_or(Self::block_size())),
                );

                stream.current = stream.current.with_addr(
                    all_size
                        .map(|size| next_block_addr + size)
                        .unwrap_or_else(|| next_obj_addr + size),
                );

                stream.current.with_addr(next_obj_addr)
            }
        } else {
            // println!("alloc fallback");
            unsafe { std::alloc::alloc(layout.layout) }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: StreamLayout) {
        if let Some(stream_id) = layout.stream_id {
            let mut stream = self.streams[stream_id].lock().unwrap();

            let (current_block_addr, rc) = Self::sub_rc(&stream, ptr.addr());
            if rc.is_zero() {
                let len = Self::get_block_len(&stream, ptr.addr());
                let size = len
                    .map(Self::len2usize)
                    .unwrap_or_else(|| Self::block_size());
                let decommit_result =
                    unsafe { decommit(stream.current.with_addr(current_block_addr).cast(), size) };

                if let Err(err) = decommit_result {
                    panic!("alloc: {err}")
                }

                // println!(
                //     "dealloc bloc {stream_id}: {current_block_addr}..{} [{len:?}]",
                //     current_block_addr + size
                // );
                stream
                    .alloced
                    .sub(current_block_addr..(current_block_addr + size.next_multiple_of(Self::block_size())));

                let cursor_in_block = (current_block_addr
                    ..(current_block_addr
                        + len
                            .map(Self::len2usize)
                            .unwrap_or_else(|| Self::block_size())))
                    .contains(&stream.current.addr());
                if cursor_in_block {
                    stream.current = stream.current.with_addr(current_block_addr);
                }
            }
        } else {
            unsafe { std::alloc::dealloc(ptr, layout.layout) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::Layout;
    use std::thread;

    #[test]
    fn test_sequential_and_alignment() {
        static ALLOC: StreamsAlloc<1> = StreamsAlloc::new();

        #[repr(align(64))]
        struct Aligned64([u8; 64]);

        let l1 = Layout::new::<u8>();
        let l2 = Layout::new::<Aligned64>();

        unsafe {
            let p1 = ALLOC.alloc(StreamLayout {
                layout: l1,
                stream_id: Some(0),
            });
            p1.write(0xAA);

            let p2 = ALLOC.alloc(StreamLayout {
                layout: l2,
                stream_id: Some(0),
            });
            assert_eq!(
                p2.addr() % 64,
                0,
                "Указатель должен быть выровнен по 64 байтам"
            );
            assert!(p2.addr() > p1.addr());
            p2.cast::<Aligned64>().write(Aligned64([0xBB; 64]));

            assert_eq!(p1.read(), 0xAA);
            assert_eq!((*p2.cast::<Aligned64>()).0[0], 0xBB);

            ALLOC.dealloc(
                p1,
                StreamLayout {
                    layout: l1,
                    stream_id: Some(0),
                },
            );
            ALLOC.dealloc(
                p2,
                StreamLayout {
                    layout: l2,
                    stream_id: Some(0),
                },
            );
        }
    }

    #[test]
    fn test_block_overflow() {
        static ALLOC: StreamsAlloc<1, STREAMS_SIZE_512GB, 4, 2> = StreamsAlloc::new();
        let page = page_size();
        let block_bytes = page * 4;

        let layout = Layout::from_size_align(1024, 8).unwrap();
        let mut ptrs = Vec::new();

        unsafe {
            for i in 0..20u8 {
                let p = ALLOC.alloc(StreamLayout {
                    layout,
                    stream_id: Some(0),
                });
                p.write_bytes(i, 1024);
                ptrs.push(p);
            }

            let first_block = ptrs[0].addr() & !(block_bytes - 1);
            let sixteenth_block = ptrs[15].addr() & !(block_bytes - 1);
            assert_eq!(sixteenth_block - first_block, block_bytes);

            for (i, &p) in ptrs.iter().enumerate() {
                assert_eq!(p.read(), i as u8);
            }

            for p in ptrs {
                ALLOC.dealloc(
                    p,
                    StreamLayout {
                        layout,
                        stream_id: Some(0),
                    },
                );
            }
        }
    }

    #[test]
    fn test_large_allocation() {
        static ALLOC: StreamsAlloc<1, STREAMS_SIZE_512GB, 4, 2> = StreamsAlloc::new();
        let page = page_size();
        let block_bytes = page * 4;

        let small_layout = Layout::new::<u64>();
        let large_layout = Layout::from_size_align(page * 3, 16).unwrap();

        unsafe {
            let p_small1 = ALLOC.alloc(StreamLayout {
                layout: small_layout,
                stream_id: Some(0),
            });
            p_small1.cast::<u64>().write(111);

            let p_large = ALLOC.alloc(StreamLayout {
                layout: large_layout,
                stream_id: Some(0),
            });
            p_large.write_bytes(0xFF, page * 3);

            let p_small2 = ALLOC.alloc(StreamLayout {
                layout: small_layout,
                stream_id: Some(0),
            });
            p_small2.cast::<u64>().write(222);

            let large_block_start = p_large.addr() & !(block_bytes - 1);
            let next_block_start = p_small2.addr() & !(block_bytes - 1);
            assert_eq!(next_block_start - large_block_start, block_bytes);

            assert_eq!(p_small1.cast::<u64>().read(), 111);
            assert_eq!(p_small2.cast::<u64>().read(), 222);

            ALLOC.dealloc(
                p_small1,
                StreamLayout {
                    layout: small_layout,
                    stream_id: Some(0),
                },
            );
            ALLOC.dealloc(
                p_large,
                StreamLayout {
                    layout: large_layout,
                    stream_id: Some(0),
                },
            );
            ALLOC.dealloc(
                p_small2,
                StreamLayout {
                    layout: small_layout,
                    stream_id: Some(0),
                },
            );
        }
    }

    #[test]
    fn test_decommit_and_reuse_active_block() {
        static ALLOC: StreamsAlloc<1> = StreamsAlloc::new();
        let layout = Layout::new::<u128>();

        unsafe {
            let p1 = ALLOC.alloc(StreamLayout {
                layout,
                stream_id: Some(0),
            });
            p1.cast::<u128>().write(0xDEADBEEF);
            ALLOC.dealloc(
                p1,
                StreamLayout {
                    layout,
                    stream_id: Some(0),
                },
            );

            let p2 = ALLOC.alloc(StreamLayout {
                layout,
                stream_id: Some(0),
            });
            p2.cast::<u128>().write(0xCAFEBABE);
            assert_eq!(p2.cast::<u128>().read(), 0xCAFEBABE);

            ALLOC.dealloc(
                p2,
                StreamLayout {
                    layout,
                    stream_id: Some(0),
                },
            );
        }
    }

    #[test]
    fn test_multiple_streams_and_multithreading() {
        const STREAMS: usize = 4;
        static ALLOC: StreamsAlloc<STREAMS> = StreamsAlloc::new();

        let handles: Vec<_> = (0..STREAMS)
            .map(|stream_id| {
                thread::spawn(move || {
                    let layout = Layout::new::<usize>();
                    let mut ptrs = Vec::with_capacity(500);

                    unsafe {
                        for i in 0..500 {
                            let p = ALLOC.alloc(StreamLayout {
                                layout,
                                stream_id: Some(stream_id),
                            });
                            p.cast::<usize>().write(stream_id * 10_000 + i);
                            ptrs.push(p);
                        }

                        for (i, &p) in ptrs.iter().enumerate() {
                            assert_eq!(p.cast::<usize>().read(), stream_id * 10_000 + i);
                            ALLOC.dealloc(
                                p,
                                StreamLayout {
                                    layout,
                                    stream_id: Some(stream_id),
                                },
                            );
                        }
                    }
                })
            })
            .collect();

        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn test_system_fallback() {
        static ALLOC: StreamsAlloc<1> = StreamsAlloc::new();
        let layout = Layout::new::<[u64; 4]>();

        unsafe {
            let p = ALLOC.alloc(StreamLayout {
                layout,
                stream_id: None,
            });
            assert!(!p.is_null());
            p.cast::<[u64; 4]>().write([1, 2, 3, 4]);
            assert_eq!(p.cast::<[u64; 4]>().read(), [1, 2, 3, 4]);
            ALLOC.dealloc(
                p,
                StreamLayout {
                    layout,
                    stream_id: None,
                },
            );
        }
    }
}
