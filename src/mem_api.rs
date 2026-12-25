use libc::{mprotect, PROT_READ, PROT_WRITE};
use std::{ffi::c_void, io, sync::OnceLock};

pub(crate) unsafe fn reserve(size: usize, aligment: usize) -> io::Result<*mut c_void> {
    #[cfg(unix)]
    {
        use libc::{mmap, MAP_ANONYMOUS, MAP_FAILED, MAP_PRIVATE, PROT_NONE};
        use std::ptr;
        let result_ptr = unsafe {
            mmap(
                ptr::null_mut(),
                size + aligment,
                PROT_NONE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };

        (result_ptr != MAP_FAILED)
            .then(|| {
                let aligment_result_ptr =
                    result_ptr.with_addr(result_ptr.addr().next_multiple_of(aligment));

                if aligment_result_ptr != result_ptr {
                    unsafe {
                        let aligment_start_over_size =
                            aligment_result_ptr.addr() - result_ptr.addr();
                        let aligment_end_over_size = aligment - aligment_start_over_size;
                        let res = libc::munmap(result_ptr, aligment_start_over_size);
                        if res != 0 {
                            Err(io::Error::last_os_error())?
                        }
                        let res = libc::munmap(
                            result_ptr.add(size).sub(aligment_end_over_size),
                            aligment_end_over_size,
                        );
                        if res != 0 {
                            Err(io::Error::last_os_error())?
                        }
                    }
                }
                Ok(aligment_result_ptr)
            })
            .ok_or(io::Error::last_os_error())
            .flatten()
    }
}

pub(crate) unsafe fn commit(ptr: *mut c_void, commit_size: usize) -> io::Result<()> {
    let res = unsafe { mprotect(ptr, commit_size, PROT_READ | PROT_WRITE) };

    if res == -1 {
        return Err(io::Error::last_os_error());
    }

    Ok(())
}

pub(crate) fn page_size() -> usize {
    static PAGE_SIZE: OnceLock<usize> = OnceLock::new();
    *PAGE_SIZE.get_or_init(|| unsafe {
        let size = libc::sysconf(libc::_SC_PAGESIZE);
        assert!(size > 0);
        size as usize
    })
}

pub(crate) unsafe fn decommit(ptr: *mut c_void, len: usize) -> io::Result<()> {
    let res = unsafe { libc::madvise(ptr, len, libc::MADV_DONTNEED) };

    if res != 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(())
}
